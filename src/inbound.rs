use std::collections::HashMap;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::api::COMPANY_PREFIX;
use crate::boards::Board;
use crate::cards::repeat::{days_from_civil, days_in_month};
use crate::cards::{end_of_list, open_list, open_list_or_first};
use crate::db::{DbError, valid_slug};
use crate::error::{ApiError, bad};
use crate::events::{self, At};
use crate::integrations::presets;
use crate::projects::{Act, path_id};
use crate::sanitize;
use crate::session::{hash_token, now, random_token};
use crate::state::AppState;
use crate::undo;

pub const MAX_BODY: usize = 1024 * 1024;
pub const PER_MINUTE: u32 = 60;
pub const ADDRESS_PER_MINUTE: u32 = 600;
const KEEP_DELIVERIES: i64 = 200;
const MAX_HOOKS: i64 = 20;
const MAX_LABELS: usize = 20;
const NOTE_LIMIT: usize = 300;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mapping {
    pub title: String,
    pub description: String,
    pub labels: String,
    pub due: String,
    pub external_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub preset: String,
}

impl Default for Mapping {
    fn default() -> Self {
        Self {
            title: "/title".into(),
            description: "/description".into(),
            labels: "/labels".into(),
            due: "/due".into(),
            external_id: "/id".into(),
            preset: String::new(),
        }
    }
}

impl Mapping {
    fn valid(&self) -> bool {
        [
            &self.title,
            &self.description,
            &self.labels,
            &self.due,
            &self.external_id,
        ]
        .iter()
        .all(|p| p.is_empty() || (p.starts_with('/') && p.len() <= 200))
            && !self.title.is_empty()
            && (self.preset.is_empty() || presets::known(&self.preset))
    }

    fn for_preset(self) -> Self {
        if self.preset.is_empty() {
            self
        } else {
            Self {
                preset: self.preset,
                ..Self::default()
            }
        }
    }

    pub fn incoming(&self, body: Value) -> Result<Result<Incoming, String>, String> {
        if self.preset.is_empty() {
            return read(&body, self).map(Ok);
        }

        match presets::apply(&self.preset, &body)? {
            presets::Outcome::Card(card) => read(&card, self).map(Ok),
            presets::Outcome::Skip(note) => Ok(Err(note)),
        }
    }
}

pub fn routes() -> Router<AppState> {
    let p = |s: &str| format!("{COMPANY_PREFIX}/boards/{{board}}{s}");
    Router::new()
        .route(&p("/inbound"), get(list).post(create))
        .route(&p("/inbound/{hook}"), axum::routing::delete(revoke))
        .route(&p("/inbound/{hook}/secret"), post(rotate))
        .route(&p("/inbound/{hook}/deliveries"), get(deliveries))
        .route(
            "/api/v1/in/{company}/{token}",
            post(receive).layer(DefaultBodyLimit::max(MAX_BODY)),
        )
}

fn address(state: &AppState, slug: &str, token: &str) -> String {
    format!("{}/api/v1/in/{slug}/{token}", state.settings.public_url)
}

fn managing(board: &Board) -> Result<(), ApiError> {
    if board.can(Act::Manage) {
        Ok(())
    } else {
        Err(ApiError::Forbidden)
    }
}

async fn audit(state: &AppState, by: i64, org: i64, action: &'static str, name: String, hook: i64) {
    let wrote = state
        .dbs
        .control()
        .write(move |c| {
            crate::admin::audit::record(
                c,
                Some(by),
                action,
                Some(org),
                &name,
                json!({ "hook": hook }),
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = wrote {
        eprintln!("tazko: cannot write the audit entry {action} for hook {hook}: {e}");
    }
}

async fn list(board: Board) -> Result<Json<Value>, ApiError> {
    managing(&board)?;
    let id = board.id;
    let hooks = board
        .project
        .db()
        .read(move |c| {
            let mut stmt = c.prepare(
                "SELECT h.id, h.name, h.list_id, h.mapping, h.created_at,
                        (SELECT received_at FROM inbound_deliveries d WHERE d.hook_id = h.id ORDER BY d.id DESC LIMIT 1),
                        (SELECT count(*) FROM inbound_deliveries d WHERE d.hook_id = h.id AND d.status >= 400)
                 FROM inbound_hooks h WHERE h.board_id = ?1 AND h.revoked_at IS NULL ORDER BY h.id",
            )?;
            let rows = stmt
                .query_map([id], |r| {
                    Ok(json!({
                        "id": r.get::<_, i64>(0)?,
                        "name": r.get::<_, String>(1)?,
                        "list_id": r.get::<_, i64>(2)?,
                        "mapping": serde_json::from_str::<Value>(&r.get::<_, String>(3)?).unwrap_or(json!({})),
                        "created_at": r.get::<_, i64>(4)?,
                        "last_received": r.get::<_, Option<i64>>(5)?,
                        "failures": r.get::<_, i64>(6)?,
                    }))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .await?;
    Ok(Json(
        json!({ "hooks": hooks, "defaults": Mapping::default(), "presets": presets::listed() }),
    ))
}

#[derive(Deserialize)]
struct NewHook {
    name: String,
    list_id: i64,
    #[serde(default)]
    mapping: Option<Mapping>,
}

async fn create(
    State(state): State<AppState>,
    board: Board,
    headers: HeaderMap,
    Json(body): Json<NewHook>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let by = board.writing(&headers, Act::Manage)?;
    let name = body.name.trim().to_string();
    if name.is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control) {
        return Err(bad("give the webhook a name of up to 80 characters"));
    }

    let mapping = body.mapping.unwrap_or_default().for_preset();
    if !mapping.valid() {
        return Err(bad(
            "each field must be a JSON pointer such as /title, the title is required, and the preset must be one of the listed ones",
        ));
    }

    let token = random_token();
    let hash = hash_token(&token);
    let (id, list) = (board.id, body.list_id);
    let stored = serde_json::to_string(&mapping).unwrap_or_default();
    let stored_name = name.clone();
    let hook = board
        .project
        .db()
        .write(move |c| {
            let tx = c.transaction()?;
            if !open_list(&tx, id, list)? {
                return Ok(Err(bad("that list is not on this board")));
            }

            let count: i64 = tx.query_row(
                "SELECT count(*) FROM inbound_hooks WHERE board_id = ?1 AND revoked_at IS NULL",
                [id],
                |r| r.get(0),
            )?;
            if count >= MAX_HOOKS {
                return Ok(Err(bad("a board can have up to 20 incoming webhooks")));
            }

            tx.execute(
                "INSERT INTO inbound_hooks (board_id, list_id, name, token_hash, mapping, created_by) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![id, list, stored_name, hash, stored, by],
            )?;
            let hook = tx.last_insert_rowid();
            tx.commit()?;
            Ok(Ok(hook))
        })
        .await??;
    audit(
        &state,
        by,
        board.project.company.org_id,
        "inbound_hook_created",
        name,
        hook,
    )
    .await;
    let url = address(&state, &board.project.company.slug, &token);
    Ok((StatusCode::CREATED, Json(json!({ "id": hook, "url": url }))))
}

async fn retire(
    state: &AppState,
    board: &Board,
    headers: &HeaderMap,
    params: &HashMap<String, String>,
    action: &'static str,
    set: &'static str,
    value: rusqlite::types::Value,
) -> Result<(), ApiError> {
    let by = board.writing(headers, Act::Manage)?;
    let hook = path_id(params, "hook")?;
    let id = board.id;
    let name = board
        .project
        .db()
        .write(move |c| {
            Ok(c
                .query_row(
                    &format!("UPDATE inbound_hooks SET {set} WHERE id = ?1 AND board_id = ?2 AND revoked_at IS NULL RETURNING name"),
                    params![hook, id, value],
                    |r| r.get::<_, String>(0),
                )
                .optional()?)
        })
        .await?
        .ok_or(ApiError::NotFound)?;
    audit(state, by, board.project.company.org_id, action, name, hook).await;
    Ok(())
}

async fn rotate(
    State(state): State<AppState>,
    board: Board,
    headers: HeaderMap,
    Path(params): Path<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let token = random_token();
    retire(
        &state,
        &board,
        &headers,
        &params,
        "inbound_hook_rotated",
        "token_hash = ?3",
        hash_token(&token).into(),
    )
    .await?;
    Ok(Json(
        json!({ "url": address(&state, &board.project.company.slug, &token) }),
    ))
}

async fn revoke(
    State(state): State<AppState>,
    board: Board,
    headers: HeaderMap,
    Path(params): Path<HashMap<String, String>>,
) -> Result<StatusCode, ApiError> {
    retire(
        &state,
        &board,
        &headers,
        &params,
        "inbound_hook_revoked",
        "revoked_at = ?3, token_hash = 'revoked:' || id",
        now().into(),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn deliveries(
    board: Board,
    Path(params): Path<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    managing(&board)?;
    let hook = path_id(&params, "hook")?;
    let id = board.id;
    let rows = board
        .project
        .db()
        .read(move |c| {
            let known: bool = c.query_row(
                "SELECT EXISTS (SELECT 1 FROM inbound_hooks WHERE id = ?1 AND board_id = ?2)",
                params![hook, id],
                |r| r.get(0),
            )?;
            if !known {
                return Ok(None);
            }

            let mut stmt = c.prepare(
                "SELECT id, received_at, status, card_id, external_id, note FROM inbound_deliveries
                 WHERE hook_id = ?1 ORDER BY id DESC LIMIT 50",
            )?;
            let rows = stmt
                .query_map([hook], |r| {
                    Ok(json!({
                        "id": r.get::<_, i64>(0)?,
                        "received_at": r.get::<_, i64>(1)?,
                        "status": r.get::<_, i64>(2)?,
                        "card_id": r.get::<_, Option<i64>>(3)?,
                        "external_id": r.get::<_, Option<String>>(4)?,
                        "note": r.get::<_, String>(5)?,
                    }))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Some(rows))
        })
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(json!({ "deliveries": rows })))
}

struct Hook {
    id: i64,
    board: i64,
    project: i64,
    list: i64,
    mapping: Mapping,
    actor: i64,
}

pub struct Incoming {
    pub title: String,
    pub description: Option<(String, String)>,
    pub labels: Vec<String>,
    pub due: Option<i64>,
    pub external_id: Option<String>,
}

fn at<'a>(v: &'a Value, pointer: &str) -> Option<&'a Value> {
    (!pointer.is_empty()).then(|| v.pointer(pointer)).flatten()
}

pub(crate) fn text_at(v: &Value, pointer: &str) -> Option<String> {
    match at(v, pointer)? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn clock(time: &str) -> Option<i64> {
    let mut parts = time.split(':');
    let num = |p: Option<&str>| p.filter(|p| p.len() == 2)?.parse::<i64>().ok();
    let h = num(parts.next())?;
    let m = num(parts.next())?;
    let s = match parts.next() {
        None => 0,
        Some(s) => num(Some(s.split_once('.').map_or(s, |(whole, _)| whole)))?,
    };
    (parts.next().is_none() && h < 24 && m < 60 && s < 61).then_some(h * 3600 + m * 60 + s.min(59))
}

fn instant(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }

    let num = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    if !(1970..=9999).contains(&y) || !(1..=12).contains(&m) || d < 1 || d > days_in_month(y, m) {
        return None;
    }

    let day = days_from_civil(y, m, d) * 86_400;
    let Some(rest) = s.get(10..).filter(|r| !r.is_empty()) else {
        return Some(day + 12 * 3600);
    };
    let rest = rest.strip_prefix(['T', 't', ' '])?;
    let (time, offset) = match rest.strip_suffix(['Z', 'z']) {
        Some(time) => (time, 0),
        None => match rest.rfind(['+', '-']) {
            Some(at) => {
                let sign = if rest[at..].starts_with('-') { -1 } else { 1 };
                (&rest[..at], sign * clock(&rest[at + 1..])?)
            }
            None => (rest, 0),
        },
    };
    Some(day + clock(time)? - offset)
}

fn due_at(v: &Value, pointer: &str) -> Result<Option<i64>, String> {
    let unix = match at(v, pointer) {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Number(n)) => n.as_i64(),
        Some(Value::String(s)) => {
            let s = s.trim();
            if s.is_empty() {
                return Ok(None);
            }

            instant(s).or_else(|| s.parse().ok())
        }
        Some(_) => None,
    };
    unix.filter(|t| crate::cards::detail::valid_time(*t))
        .map(Some)
        .ok_or_else(|| {
            "the due date is not a unix time, a YYYY-MM-DD date or an ISO date and time".into()
        })
}

pub fn read(body: &Value, m: &Mapping) -> Result<Incoming, String> {
    let title = text_at(body, &m.title)
        .map(|t| t.replace(|c: char| c.is_control(), " "))
        .ok_or_else(|| format!("no title at {}", m.title))?;
    let title = crate::cards::title(&title).map_err(|_| {
        if title.trim().is_empty() {
            format!("no title at {}", m.title)
        } else {
            "the title is too long".to_string()
        }
    })?;
    let external_id = text_at(body, &m.external_id).filter(|e| !e.is_empty());
    if external_id
        .as_ref()
        .is_some_and(|e| e.chars().count() > 200)
    {
        return Err("the external id can be up to 200 characters".into());
    }

    let names: Vec<&str> = match at(body, &m.labels) {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|i| i.as_str().or_else(|| i.get("name")?.as_str()))
            .collect(),
        Some(Value::String(s)) => s.split(',').collect(),
        _ => vec![],
    };
    let description = text_at(body, &m.description).map(|d| {
        let html = sanitize::markdown_to_html(&d);
        let text = sanitize::plain_text(&html);
        if text.is_empty() {
            (String::new(), String::new())
        } else {
            (html, text)
        }
    });
    Ok(Incoming {
        title,
        description,
        labels: names
            .into_iter()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .take(MAX_LABELS)
            .map(str::to_string)
            .collect(),
        due: due_at(body, &m.due)?,
        external_id,
    })
}

fn log(
    c: &Connection,
    hook: i64,
    status: StatusCode,
    card: Option<i64>,
    external: Option<&str>,
    note: &str,
) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO inbound_deliveries (hook_id, status, card_id, external_id, note) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            hook,
            status.as_u16(),
            card,
            external,
            note.chars().take(NOTE_LIMIT).collect::<String>()
        ],
    )?;
    c.execute(
        "DELETE FROM inbound_deliveries WHERE hook_id = ?1 AND id <=
         (SELECT id FROM inbound_deliveries WHERE hook_id = ?1 ORDER BY id DESC LIMIT 1 OFFSET ?2)",
        params![hook, KEEP_DELIVERIES],
    )?;
    Ok(())
}

fn refused(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

fn slow_down(wait: i64) -> Response {
    let mut res = refused(
        StatusCode::TOO_MANY_REQUESTS,
        "too many requests for this webhook; wait a minute and try again",
    );
    if let Ok(v) = wait.to_string().parse() {
        res.headers_mut().insert(axum::http::header::RETRY_AFTER, v);
    }
    res
}

async fn receive(
    State(state): State<AppState>,
    Path((company, token)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let missing = || refused(StatusCode::NOT_FOUND, "not found");
    if !valid_slug(&company) || token.len() != 64 {
        return Ok(missing());
    }

    let slug = company.clone();
    let active: bool = state
        .dbs
        .control()
        .read(move |c| {
            Ok(c.query_row(
                "SELECT EXISTS (SELECT 1 FROM orgs WHERE slug = ?1 AND status = 'active')",
                [slug],
                |r| r.get(0),
            )?)
        })
        .await?;
    if !active {
        return Ok(missing());
    }

    let from = crate::device::client_address(&headers, &state.settings.client_ip_header);
    if let Err(wait) = state.rate.hit_up_to(
        &format!("inbound:{company}:from:{from}"),
        now(),
        ADDRESS_PER_MINUTE,
    ) {
        return Ok(slow_down(wait));
    }

    let db = match state.dbs.tenant(&company) {
        Ok(db) => db,
        Err(DbError::Missing(_)) | Err(DbError::BadSlug(_)) => return Ok(missing()),
        Err(e) => return Err(e.into()),
    };
    let hash = hash_token(&token);
    let hook = db
        .read(move |c| {
            Ok(c.query_row(
                "SELECT h.id, h.board_id, b.project_id, h.list_id, h.mapping, h.created_by
                 FROM inbound_hooks h JOIN boards b ON b.id = h.board_id JOIN projects p ON p.id = b.project_id
                 WHERE h.token_hash = ?1 AND h.revoked_at IS NULL AND p.deleted_at IS NULL AND p.archived_at IS NULL
                   AND EXISTS (SELECT 1 FROM project_members m WHERE m.project_id = p.id AND m.user_id = h.created_by AND m.role = 'owner')
                   AND (b.restricted = 0 OR EXISTS (SELECT 1 FROM board_access a WHERE a.board_id = b.id AND a.user_id = h.created_by))",
                [hash],
                |r| {
                    Ok(Hook {
                        id: r.get(0)?,
                        board: r.get(1)?,
                        project: r.get(2)?,
                        list: r.get(3)?,
                        mapping: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default(),
                        actor: r.get(5)?,
                    })
                },
            )
            .optional()?)
        })
        .await?;
    let Some(hook) = hook else {
        return Ok(missing());
    };
    if let Err(wait) =
        state
            .rate
            .hit_up_to(&format!("inbound:{company}:{}", hook.id), now(), PER_MINUTE)
    {
        return Ok(slow_down(wait));
    }

    let parsed = serde_json::from_slice::<Value>(&body)
        .map_err(|_| (StatusCode::BAD_REQUEST, "the body is not JSON".to_string()))
        .and_then(|v| {
            hook.mapping
                .incoming(v)
                .map_err(|e| (StatusCode::UNPROCESSABLE_ENTITY, e))
        });
    let result = db
        .write(move |c| {
            let tx = c.transaction()?;
            let external = parsed
                .as_ref()
                .ok()
                .and_then(|i| i.as_ref().ok())
                .and_then(|i| i.external_id.clone());
            let outcome = match &parsed {
                Ok(Ok(incoming)) => apply(&tx, &hook, incoming)?,
                Ok(Err(note)) => Ok(Done {
                    card: None,
                    status: StatusCode::ACCEPTED,
                    note: note.clone(),
                }),
                Err(e) => Err(e.clone()),
            };
            match &outcome {
                Ok(done) => log(
                    &tx,
                    hook.id,
                    done.status,
                    done.card,
                    external.as_deref(),
                    &done.note,
                )?,
                Err((status, note)) => log(&tx, hook.id, *status, None, external.as_deref(), note)?,
            }
            tx.commit()?;
            Ok(outcome)
        })
        .await?;
    Ok(match result {
        Ok(done) => (
            done.status,
            Json(json!({ "card": done.card, "created": done.status == StatusCode::CREATED, "note": done.note })),
        )
            .into_response(),
        Err((status, note)) => refused(status, &note),
    })
}

struct Done {
    card: Option<i64>,
    status: StatusCode,
    note: String,
}

fn board_labels(
    tx: &Connection,
    board: i64,
    names: &[String],
) -> rusqlite::Result<(Vec<i64>, Vec<String>)> {
    let mut stmt =
        tx.prepare("SELECT id, name FROM labels WHERE board_id = ?1 ORDER BY position")?;
    let all = stmt
        .query_map([board], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?.to_lowercase()))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let (mut found, mut unknown) = (vec![], vec![]);
    for name in names {
        let lower = name.to_lowercase();
        match all.iter().find(|(_, n)| *n == lower) {
            Some((id, _)) => found.push(*id),
            None => unknown.push(name.clone()),
        }
    }

    Ok((found, unknown))
}

const COLUMNS: &[&str] = &["title", "description", "description_text", "due_at"];

fn apply(
    tx: &Connection,
    hook: &Hook,
    incoming: &Incoming,
) -> rusqlite::Result<Result<Done, (StatusCode, String)>> {
    let closed: bool = tx.query_row(
        "SELECT closed_at IS NOT NULL FROM boards WHERE id = ?1",
        [hook.board],
        |r| r.get(0),
    )?;
    if closed {
        return Ok(Err((StatusCode::CONFLICT, "the board is closed".into())));
    }

    let existing: Option<i64> = match &incoming.external_id {
        Some(e) => tx
            .query_row(
                "SELECT i.card_id FROM inbound_cards i JOIN cards k ON k.id = i.card_id
                 JOIN lists l ON l.id = k.list_id
                 WHERE i.hook_id = ?1 AND i.external_id = ?2 AND k.board_id = ?3
                   AND k.archived_at IS NULL AND k.is_template = 0 AND l.archived_at IS NULL",
                params![hook.id, e, hook.board],
                |r| r.get(0),
            )
            .optional()?,
        None => None,
    };
    let (html, text) = incoming
        .description
        .clone()
        .map_or((None, None), |(h, t)| (Some(h), Some(t)));
    let (card, status, mut changed) = match existing {
        Some(card) => {
            let before = undo::column_values(tx, card, COLUMNS)?;
            tx.execute(
                "UPDATE cards SET title = ?2, description = coalesce(?3, description),
                        description_text = coalesce(?4, description_text), due_at = coalesce(?5, due_at), updated_at = ?6
                 WHERE id = ?1 AND (title IS NOT ?2 OR (?3 IS NOT NULL AND description IS NOT ?3)
                                    OR (?5 IS NOT NULL AND due_at IS NOT ?5))",
                params![card, incoming.title, html, text, incoming.due, now()],
            )?;
            let after = undo::column_values(tx, card, COLUMNS)?;
            let mut changed = serde_json::Map::new();
            for col in ["title", "description", "due_at"] {
                if before[col] != after[col] {
                    let shown = if col == "description" {
                        json!(true)
                    } else {
                        after[col].clone()
                    };
                    changed.insert(col.into(), shown);
                }
            }
            (card, StatusCode::OK, changed)
        }
        None => {
            let Some(list) = open_list_or_first(tx, hook.board, hook.list)? else {
                return Ok(Err((
                    StatusCode::CONFLICT,
                    "the board has no open list".into(),
                )));
            };
            let pos = end_of_list(tx, list)?;
            tx.execute(
                "INSERT INTO cards (board_id, list_id, title, position, created_by, description, description_text, due_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, coalesce(?6, ''), coalesce(?7, ''), ?8)",
                params![hook.board, list, incoming.title, pos, hook.actor, html, text, incoming.due],
            )?;
            let card = tx.last_insert_rowid();
            if let Some(e) = &incoming.external_id {
                tx.execute(
                    "INSERT OR REPLACE INTO inbound_cards (hook_id, external_id, card_id) VALUES (?1, ?2, ?3)",
                    params![hook.id, e, card],
                )?;
            }
            crate::notifications::card_added(tx, hook.board, card, hook.actor)?;
            events::record(
                tx,
                hook.actor,
                "card_created",
                At::card(hook.project, hook.board, card),
                json!({ "list": list, "title": incoming.title, "via": "inbound", "hook": hook.id }),
            )?;
            (card, StatusCode::CREATED, serde_json::Map::new())
        }
    };
    let at = At::card(hook.project, hook.board, card);
    if !changed.is_empty() {
        let kind = if changed.len() == 1 && changed.contains_key("title") {
            "card_renamed"
        } else {
            "card_updated"
        };
        changed.insert("via".into(), json!("inbound"));
        events::record(tx, hook.actor, kind, at, Value::Object(changed))?;
    }

    let (labels, unknown) = board_labels(tx, hook.board, &incoming.labels)?;
    for label in labels {
        let added = tx.execute(
            "INSERT INTO card_labels (card_id, label_id) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
            params![card, label],
        )?;
        if added > 0 {
            events::record(tx, hook.actor, "label_added", at, json!({ "label": label }))?;
        }
    }

    let note = if unknown.is_empty() {
        String::new()
    } else {
        format!("labels not on the board: {}", unknown.join(", "))
    };
    Ok(Ok(Done {
        card: Some(card),
        status,
        note,
    }))
}
