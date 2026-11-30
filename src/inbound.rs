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
use crate::cards::{end_of_list, open_list};
use crate::db::{DbError, valid_slug};
use crate::error::{ApiError, bad};
use crate::events::{self, At};
use crate::projects::{Act, path_id};
use crate::sanitize;
use crate::session::{hash_token, now, random_token};
use crate::state::AppState;

pub const MAX_BODY: usize = 64 * 1024;
pub const PER_MINUTE: u32 = 60;
pub const COMPANY_PER_MINUTE: u32 = 600;
const KEEP_DELIVERIES: i64 = 200;
const MAX_HOOKS: i64 = 20;
const MAX_LABELS: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mapping {
    pub title: String,
    pub description: String,
    pub labels: String,
    pub due: String,
    pub external_id: String,
}

impl Default for Mapping {
    fn default() -> Self {
        Self {
            title: "/title".into(),
            description: "/description".into(),
            labels: "/labels".into(),
            due: "/due".into(),
            external_id: "/id".into(),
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

async fn audit(
    state: &AppState,
    by: i64,
    org: i64,
    action: &'static str,
    name: String,
    hook: i64,
) -> Result<(), ApiError> {
    let user = state
        .dbs
        .control()
        .read(move |c| {
            Ok(
                c.query_row("SELECT id FROM users WHERE id = ?1", [by], |r| {
                    r.get::<_, i64>(0)
                })
                .optional()?,
            )
        })
        .await?;
    state
        .dbs
        .control()
        .write(move |c| {
            crate::admin::audit::record(
                c,
                user,
                action,
                Some(org),
                &name,
                json!({ "hook": hook }),
            )?;
            Ok(())
        })
        .await?;
    Ok(())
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
                        (SELECT max(received_at) FROM inbound_deliveries d WHERE d.hook_id = h.id),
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
        json!({ "hooks": hooks, "defaults": Mapping::default() }),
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

    let mapping = body.mapping.unwrap_or_default();
    if !mapping.valid() {
        return Err(bad(
            "each field must be a JSON pointer such as /title, and the title is required",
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
    .await?;
    let url = address(&state, &board.project.company.slug, &token);
    Ok((StatusCode::CREATED, Json(json!({ "id": hook, "url": url }))))
}

async fn rotate(
    State(state): State<AppState>,
    board: Board,
    headers: HeaderMap,
    Path(params): Path<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let by = board.writing(&headers, Act::Manage)?;
    let hook = path_id(&params, "hook")?;
    let token = random_token();
    let hash = hash_token(&token);
    let id = board.id;
    let name = board
        .project
        .db()
        .write(move |c| {
            let name: Option<String> = c
                .query_row(
                    "SELECT name FROM inbound_hooks WHERE id = ?1 AND board_id = ?2 AND revoked_at IS NULL",
                    params![hook, id],
                    |r| r.get(0),
                )
                .optional()?;
            if name.is_some() {
                c.execute("UPDATE inbound_hooks SET token_hash = ?2 WHERE id = ?1", params![hook, hash])?;
            }
            Ok(name)
        })
        .await?
        .ok_or(ApiError::NotFound)?;
    audit(
        &state,
        by,
        board.project.company.org_id,
        "inbound_hook_rotated",
        name,
        hook,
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
    let by = board.writing(&headers, Act::Manage)?;
    let hook = path_id(&params, "hook")?;
    let id = board.id;
    let name = board
        .project
        .db()
        .write(move |c| {
            let name: Option<String> = c
                .query_row(
                    "SELECT name FROM inbound_hooks WHERE id = ?1 AND board_id = ?2 AND revoked_at IS NULL",
                    params![hook, id],
                    |r| r.get(0),
                )
                .optional()?;
            if name.is_some() {
                c.execute(
                    "UPDATE inbound_hooks SET revoked_at = ?2, token_hash = 'revoked:' || id WHERE id = ?1",
                    params![hook, now()],
                )?;
            }
            Ok(name)
        })
        .await?
        .ok_or(ApiError::NotFound)?;
    audit(
        &state,
        by,
        board.project.company.org_id,
        "inbound_hook_revoked",
        name,
        hook,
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
    pub description: Option<String>,
    pub labels: Vec<String>,
    pub due: Option<i64>,
    pub external_id: Option<String>,
}

fn text_at(v: &Value, pointer: &str) -> Option<String> {
    if pointer.is_empty() {
        return None;
    }

    match v.pointer(pointer)? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn civil(date: &str) -> Option<i64> {
    let b = date.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }

    let y: i64 = date[..4].parse().ok()?;
    let m: i64 = date[5..7].parse().ok()?;
    let d: i64 = date[8..].parse().ok()?;
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let days = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    ((1970..=9999).contains(&y) && (1..=12).contains(&m) && d >= 1 && d <= days[(m - 1) as usize])
        .then(|| days_from_civil(y, m, d))
}

fn clock(time: &str) -> Option<i64> {
    let parts: Vec<&str> = time.split(':').collect();
    let [h, m, rest @ ..] = parts.as_slice() else {
        return None;
    };
    let sec = match rest {
        [] => 0,
        [s] => s.split('.').next()?.parse().ok()?,
        _ => return None,
    };
    let (h, m): (i64, i64) = (h.parse().ok()?, m.parse().ok()?);
    ((0..24).contains(&h) && (0..60).contains(&m) && (0..61).contains(&sec))
        .then_some(h * 3600 + m * 60 + sec.min(59))
}

fn instant(s: &str) -> Option<i64> {
    if s.len() == 10 {
        return civil(s).map(|d| d * 86_400 + 12 * 3600);
    }

    let (date, rest) = s.split_once(['T', 't', ' '])?;
    let day = civil(date)?;
    let (time, offset) = if let Some(t) = rest.strip_suffix(['Z', 'z']) {
        (t, 0)
    } else {
        let at = rest.rfind(['+', '-'])?;
        let (time, zone) = rest.split_at(at);
        let sign = if zone.starts_with('-') { -1 } else { 1 };
        (time, sign * clock(&zone[1..])?)
    };
    Some(day * 86_400 + clock(time)? - offset)
}

fn due_at(v: &Value, pointer: &str) -> Result<Option<i64>, String> {
    let Some(raw) = (!pointer.is_empty()).then(|| v.pointer(pointer)).flatten() else {
        return Ok(None);
    };
    let unix = match raw {
        Value::Null => return Ok(None),
        Value::Number(n) => n.as_i64(),
        Value::String(s) => {
            let s = s.trim();
            instant(s).or_else(|| s.parse().ok())
        }
        _ => None,
    };
    unix.filter(|t| crate::cards::detail::valid_time(*t))
        .map(Some)
        .ok_or_else(|| {
            "the due date is not a unix time, a YYYY-MM-DD date or an ISO date and time".into()
        })
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub fn read(body: &Value, m: &Mapping) -> Result<Incoming, String> {
    let title = text_at(body, &m.title)
        .map(|t| {
            t.chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect::<String>()
                .trim()
                .to_string()
        })
        .filter(|t| !t.is_empty())
        .ok_or_else(|| format!("no title at {}", m.title))?;
    let external_id = text_at(body, &m.external_id).filter(|e| !e.is_empty());
    if external_id
        .as_ref()
        .is_some_and(|e| e.chars().count() > 200)
    {
        return Err("the external id can be up to 200 characters".into());
    }

    let labels = if m.labels.is_empty() {
        vec![]
    } else {
        match body.pointer(&m.labels) {
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(|i| i.as_str().or_else(|| i.get("name")?.as_str()))
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .collect(),
            Some(Value::String(s)) => s
                .split(',')
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .collect(),
            _ => vec![],
        }
    };
    Ok(Incoming {
        title,
        description: text_at(body, &m.description),
        labels: labels.into_iter().take(MAX_LABELS).collect(),
        due: due_at(body, &m.due)?,
        external_id,
    })
}

fn log(
    c: &Connection,
    hook: i64,
    status: u16,
    card: Option<i64>,
    external: Option<&str>,
    note: &str,
) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO inbound_deliveries (hook_id, status, card_id, external_id, note) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![hook, status, card, external, note],
    )?;
    c.execute(
        "DELETE FROM inbound_deliveries WHERE hook_id = ?1 AND id NOT IN
         (SELECT id FROM inbound_deliveries WHERE hook_id = ?1 ORDER BY id DESC LIMIT ?2)",
        params![hook, KEEP_DELIVERIES],
    )?;
    Ok(())
}

fn refused(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

fn limited(state: &AppState, key: &str, most: u32) -> Option<Response> {
    let wait = state.rate.hit_up_to(key, now(), most).err()?;
    let mut res = refused(
        StatusCode::TOO_MANY_REQUESTS,
        "too many requests for this webhook; slow down",
    );
    if let Ok(v) = wait.to_string().parse() {
        res.headers_mut().insert(axum::http::header::RETRY_AFTER, v);
    }
    Some(res)
}

async fn receive(
    State(state): State<AppState>,
    Path((company, token)): Path<(String, String)>,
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

    if let Some(res) = limited(&state, &format!("inbound:{company}"), COMPANY_PER_MINUTE) {
        return Ok(res);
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
                "SELECT h.id, h.board_id, b.project_id, h.list_id, h.mapping, coalesce(h.created_by, 0)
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
    if let Some(res) = limited(
        &state,
        &format!("inbound:{company}:{}", hook.id),
        PER_MINUTE,
    ) {
        return Ok(res);
    }

    let parsed = serde_json::from_slice::<Value>(&body)
        .map_err(|_| (StatusCode::BAD_REQUEST, "the body is not JSON".to_string()))
        .and_then(|v| read(&v, &hook.mapping).map_err(|e| (StatusCode::UNPROCESSABLE_ENTITY, e)));
    let result = db
        .write(move |c| {
            let tx = c.transaction()?;
            let incoming = match parsed {
                Ok(i) => i,
                Err((status, note)) => {
                    log(&tx, hook.id, status.as_u16(), None, None, &note)?;
                    tx.commit()?;
                    return Ok(Err((status, note)));
                }
            };
            let outcome = apply(&tx, &hook, &incoming)?;
            match &outcome {
                Ok((card, created, note)) => log(
                    &tx,
                    hook.id,
                    if *created { 201 } else { 200 },
                    Some(*card),
                    incoming.external_id.as_deref(),
                    note,
                )?,
                Err((status, note)) => log(
                    &tx,
                    hook.id,
                    status.as_u16(),
                    None,
                    incoming.external_id.as_deref(),
                    note,
                )?,
            }
            tx.commit()?;
            Ok(outcome)
        })
        .await?;
    Ok(match result {
        Ok((card, created, note)) => (
            if created {
                StatusCode::CREATED
            } else {
                StatusCode::OK
            },
            Json(json!({ "card": card, "created": created, "note": note })),
        )
            .into_response(),
        Err((status, note)) => refused(status, &note),
    })
}

type Applied = Result<(i64, bool, String), (StatusCode, String)>;

fn apply(tx: &Connection, hook: &Hook, incoming: &Incoming) -> rusqlite::Result<Applied> {
    let closed: bool = tx.query_row(
        "SELECT closed_at IS NOT NULL FROM boards WHERE id = ?1",
        [hook.board],
        |r| r.get(0),
    )?;
    if closed {
        return Ok(Err((StatusCode::CONFLICT, "the board is closed".into())));
    }

    let title = match crate::cards::title(&incoming.title) {
        Ok(t) => t,
        Err(_) => {
            return Ok(Err((
                StatusCode::UNPROCESSABLE_ENTITY,
                "the title is too long".into(),
            )));
        }
    };
    let description = incoming.description.as_deref().map(|d| {
        let html =
            sanitize::markdown_to_html(&d.chars().take(sanitize::MAX_INPUT).collect::<String>());
        (sanitize::plain_text(&html), html)
    });
    let mut unknown = vec![];
    let mut labels = vec![];
    for name in &incoming.labels {
        let found: Option<i64> = tx
            .query_row(
                "SELECT id FROM labels WHERE board_id = ?1 AND lower(name) = lower(?2) ORDER BY position LIMIT 1",
                params![hook.board, name],
                |r| r.get(0),
            )
            .optional()?;
        match found {
            Some(id) => labels.push(id),
            None => unknown.push(name.clone()),
        }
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
    let (card, created) = match existing {
        Some(card) => {
            tx.execute(
                "UPDATE cards SET title = ?2, updated_at = ?3 WHERE id = ?1",
                params![card, title, now()],
            )?;
            (card, false)
        }
        None => {
            let list = if open_list(tx, hook.board, hook.list)? {
                hook.list
            } else {
                let first: Option<i64> = tx
                    .query_row(
                        "SELECT id FROM lists WHERE board_id = ?1 AND archived_at IS NULL ORDER BY position LIMIT 1",
                        [hook.board],
                        |r| r.get(0),
                    )
                    .optional()?;
                match first {
                    Some(l) => l,
                    None => {
                        return Ok(Err((
                            StatusCode::CONFLICT,
                            "the board has no open list".into(),
                        )));
                    }
                }
            };
            let pos = end_of_list(tx, list)?;
            tx.execute(
                "INSERT INTO cards (board_id, list_id, title, position, created_by) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![hook.board, list, title, pos, (hook.actor != 0).then_some(hook.actor)],
            )?;
            let card = tx.last_insert_rowid();
            if let Some(e) = &incoming.external_id {
                tx.execute(
                    "INSERT OR REPLACE INTO inbound_cards (hook_id, external_id, card_id) VALUES (?1, ?2, ?3)",
                    params![hook.id, e, card],
                )?;
            }
            crate::notifications::card_added(tx, hook.board, card, hook.actor)?;
            (card, true)
        }
    };
    if let Some((text, html)) = &description {
        tx.execute(
            "UPDATE cards SET description = ?2, description_text = ?3 WHERE id = ?1",
            params![card, html, text],
        )?;
    }
    if let Some(due) = incoming.due {
        tx.execute(
            "UPDATE cards SET due_at = ?2 WHERE id = ?1",
            params![card, due],
        )?;
    }
    for label in &labels {
        tx.execute(
            "INSERT INTO card_labels (card_id, label_id) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
            params![card, label],
        )?;
    }
    let at = At::card(hook.project, hook.board, card);
    let kind = if created {
        "card_created"
    } else {
        "card_updated"
    };
    events::record(
        tx,
        hook.actor,
        kind,
        at,
        json!({ "title": title, "via": "inbound", "hook": hook.id }),
    )?;
    let note = if unknown.is_empty() {
        String::new()
    } else {
        format!("labels not on the board: {}", unknown.join(", "))
    };
    Ok(Ok((card, created, note)))
}
