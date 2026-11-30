use std::collections::HashMap;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use hmac::{Hmac, KeyInit, Mac};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Sha256;
use subtle::ConstantTimeEq;

use super::git::{Provider, open, seal};
use crate::api::COMPANY_PREFIX;
use crate::boards::Board;
use crate::cards::{end_of_list, open_list};
use crate::company::CompanyOwner;
use crate::db::{DbError, valid_slug};
use crate::error::{ApiError, bad};
use crate::events::{self, At};
use crate::inbound::{refused, slow_down};
use crate::projects::{Act, path_id};
use crate::session::{hex, now, random_token};
use crate::state::AppState;

const MAX_BODY: usize = 1024 * 1024;
const PER_MINUTE: u32 = 120;
const ADDRESS_PER_MINUTE: u32 = 600;
const MAX_MENTIONS: usize = 50;
const MAX_NUMBERS: usize = 20;
const PURPOSE: &str = "events";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            &format!("{COMPANY_PREFIX}/integrations/git/{{connection}}/events"),
            post(set_secret),
        )
        .route(
            &format!("{COMPANY_PREFIX}/boards/{{board}}/code-rule"),
            get(rule).put(set_rule),
        )
        .route(
            "/api/v1/in/git/{company}/{connection}",
            post(receive).layer(DefaultBodyLimit::max(MAX_BODY)),
        )
}

fn place(host: &str) -> String {
    format!("{host}|{PURPOSE}")
}

async fn set_secret(
    State(state): State<AppState>,
    owner: CompanyOwner,
    headers: HeaderMap,
    Path(params): Path<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let by = owner.writing(&headers)?;
    let co = owner.0;
    crate::device::session_only(&co.user)?;
    let id = path_id(&params, "connection")?;
    let secret = random_token();
    let (key, org, plain) = (state.secret.expose().to_string(), co.org_id, secret.clone());
    let host = co
        .db
        .write(move |c| {
            let host: Option<String> = c
                .query_row(
                    "SELECT host FROM git_connections WHERE id = ?1",
                    [id],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(host) = &host {
                c.execute(
                    "UPDATE git_connections SET events_secret = ?2 WHERE id = ?1",
                    params![id, seal(&key, org, &place(host), &plain)],
                )?;
            }
            Ok(host)
        })
        .await?
        .ok_or(ApiError::NotFound)?;
    crate::admin::audit::record_later(
        &state,
        by,
        org,
        "git_connection_events_secret",
        host.clone(),
        json!({ "host": host }),
    )
    .await;
    Ok(Json(json!({
        "url": format!("{}/api/v1/in/git/{}/{id}", state.settings.public_url, co.slug),
        "secret": secret,
    })))
}

async fn rule(board: Board) -> Result<Json<Value>, ApiError> {
    let id = board.id;
    let list: Option<i64> = board
        .project
        .db()
        .read(move |c| {
            Ok(c.query_row(
                "SELECT merged_list_id FROM board_code_rules WHERE board_id = ?1",
                [id],
                |r| r.get(0),
            )
            .optional()?
            .flatten())
        })
        .await?;
    Ok(Json(json!({ "merged_list_id": list })))
}

#[derive(Deserialize)]
struct Rule {
    merged_list_id: Option<i64>,
}

async fn set_rule(
    board: Board,
    headers: HeaderMap,
    Json(body): Json<Rule>,
) -> Result<StatusCode, ApiError> {
    let by = board.writing(&headers, Act::Manage)?;
    let (id, pid) = (board.id, board.project.id);
    board
        .project
        .db()
        .write(move |c| {
            if let Some(list) = body.merged_list_id
                && !open_list(c, id, list)?
            {
                return Ok(Err(bad("that list is not on this board")));
            }

            let tx = c.transaction()?;
            tx.execute(
                "INSERT INTO board_code_rules (board_id, merged_list_id) VALUES (?1, ?2)
                 ON CONFLICT (board_id) DO UPDATE SET merged_list_id = excluded.merged_list_id",
                params![id, body.merged_list_id],
            )?;
            events::record(
                &tx,
                by,
                "code_rule_set",
                At::board(pid, id),
                json!({ "merged_list": body.merged_list_id }),
            )?;
            tx.commit()?;
            Ok(Ok(()))
        })
        .await??;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, PartialEq, Eq)]
pub struct Mention {
    pub kind: &'static str,
    pub url: String,
    pub title: String,
    pub state: String,
    pub numbers: Vec<i64>,
    pub merged: bool,
}

pub fn refs(text: &str) -> Vec<i64> {
    let mut out = vec![];
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    for (i, _) in lower.match_indices("tz-") {
        if i > 0 && bytes[i - 1].is_ascii_alphanumeric() {
            continue;
        }

        let digits: String = lower[i + 3..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        let next = lower[i + 3 + digits.len()..].chars().next();
        if (1..=9).contains(&digits.len())
            && !next.is_some_and(|c| c.is_alphanumeric())
            && let Ok(n) = digits.parse()
            && !out.contains(&n)
        {
            out.push(n);
        }
    }
    out
}

fn first_line(s: &str) -> String {
    s.lines()
        .next()
        .unwrap_or("")
        .trim()
        .chars()
        .take(300)
        .collect()
}

fn text<'a>(v: &'a Value, pointer: &str) -> &'a str {
    v.pointer(pointer).and_then(Value::as_str).unwrap_or("")
}

pub fn mentions(provider: Provider, event: &str, v: &Value) -> Vec<Mention> {
    let mut out = vec![];
    let change = |title: &str, branch: &str, url: &str, state: &str, merged: bool| {
        let numbers = refs(&format!("{title} {branch}"));
        Mention {
            kind: "change",
            url: url.to_string(),
            title: title.chars().take(300).collect(),
            state: state.to_string(),
            numbers,
            merged,
        }
    };
    match (provider, event) {
        (Provider::GitHub, "pull_request") => {
            let merged = v.pointer("/pull_request/merged").and_then(Value::as_bool) == Some(true);
            let state = if merged {
                "merged"
            } else if text(v, "/pull_request/state") == "closed" {
                "closed"
            } else {
                "open"
            };
            out.push(change(
                text(v, "/pull_request/title"),
                text(v, "/pull_request/head/ref"),
                text(v, "/pull_request/html_url"),
                state,
                merged && text(v, "/action") == "closed",
            ));
        }
        (Provider::GitLab, "Merge Request Hook") => {
            let state = match text(v, "/object_attributes/state") {
                "merged" => "merged",
                "closed" => "closed",
                _ => "open",
            };
            out.push(change(
                text(v, "/object_attributes/title"),
                text(v, "/object_attributes/source_branch"),
                text(v, "/object_attributes/url"),
                state,
                text(v, "/object_attributes/action") == "merge",
            ));
        }
        (Provider::GitHub, "push") | (Provider::GitLab, "Push Hook") => {
            let deleted = v["deleted"].as_bool() == Some(true)
                || text(v, "/after").chars().all(|c| c == '0') && !text(v, "/after").is_empty();
            let branch = text(v, "/ref").strip_prefix("refs/heads/").unwrap_or("");
            let home = match provider {
                Provider::GitHub => text(v, "/repository/html_url"),
                Provider::GitLab => text(v, "/project/web_url"),
            };
            let found = refs(branch);
            if !found.is_empty() && !home.is_empty() && !branch.is_empty() && !deleted {
                let tree = match provider {
                    Provider::GitHub => format!("{home}/tree/{}", encode(branch)),
                    Provider::GitLab => format!("{home}/-/tree/{}", encode(branch)),
                };
                out.push(Mention {
                    kind: "branch",
                    url: tree,
                    title: branch.chars().take(300).collect(),
                    state: String::new(),
                    numbers: found,
                    merged: false,
                });
            }

            for commit in v["commits"]
                .as_array()
                .into_iter()
                .flatten()
                .take(MAX_MENTIONS)
            {
                let message = commit["message"].as_str().unwrap_or("");
                let found = refs(message);
                if !found.is_empty() {
                    out.push(Mention {
                        kind: "commit",
                        url: commit["url"].as_str().unwrap_or("").to_string(),
                        title: first_line(message),
                        state: String::new(),
                        numbers: found,
                        merged: false,
                    });
                }
            }
        }
        _ => {}
    }
    out
}

fn encode(branch: &str) -> String {
    branch
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_./".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

fn on_host(url: &str, host: &str) -> bool {
    url.strip_prefix("https://")
        .and_then(|rest| rest.split_once('/'))
        .is_some_and(|(h, _)| h.eq_ignore_ascii_case(host))
        && !url
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '<' || c == '>' || c == '"')
}

pub fn signed(provider: Provider, headers: &HeaderMap, body: &[u8], secret: &str) -> bool {
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
    };
    match provider {
        Provider::GitHub => {
            let Some(given) = header("x-hub-signature-256").strip_prefix("sha256=") else {
                return false;
            };
            let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(secret.as_bytes())
                .expect("any key length");
            mac.update(body);
            bool::from(
                hex(&mac.finalize().into_bytes())
                    .as_bytes()
                    .ct_eq(given.as_bytes()),
            )
        }
        Provider::GitLab => {
            bool::from(header("x-gitlab-token").as_bytes().ct_eq(secret.as_bytes()))
        }
    }
}

async fn receive(
    State(state): State<AppState>,
    Path((company, connection)): Path<(String, i64)>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let missing = || refused(StatusCode::NOT_FOUND, "not found");
    if !valid_slug(&company) {
        return Ok(missing());
    }

    let slug = company.clone();
    let org: Option<i64> = state
        .dbs
        .control()
        .read(move |c| {
            Ok(c.query_row(
                "SELECT id FROM orgs WHERE slug = ?1 AND status = 'active'",
                [slug],
                |r| r.get(0),
            )
            .optional()?)
        })
        .await?;
    let Some(org) = org else {
        return Ok(missing());
    };
    let from = crate::device::client_address(&headers, &state.settings.client_ip_header);
    if let Err(wait) = state.rate.hit_up_to(
        &format!("git-events:{company}:from:{from}"),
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
    let row = db
        .read(move |c| {
            Ok(c.query_row(
                "SELECT provider, host, events_secret, created_by FROM git_connections WHERE id = ?1",
                [connection],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<i64>>(3)?,
                    ))
                },
            )
            .optional()?)
        })
        .await?;
    let Some((provider, host, sealed, actor)) = row else {
        return Ok(missing());
    };
    let Some(provider) = Provider::parse(&provider) else {
        return Ok(missing());
    };
    let Some(secret) = sealed.and_then(|s| open(state.secret.expose(), org, &place(&host), &s))
    else {
        return Ok(missing());
    };
    if !signed(provider, &headers, &body, &secret) {
        return Ok(refused(
            StatusCode::UNAUTHORIZED,
            "the signature does not match",
        ));
    }

    if let Err(wait) = state.rate.hit_up_to(
        &format!("git-events:{company}:{connection}"),
        now(),
        PER_MINUTE,
    ) {
        return Ok(slow_down(wait));
    }

    let owners = crate::webhooks::worker::owners(&state, &company).await?;
    let Some(actor) = actor.filter(|a| owners.contains(a)) else {
        return Ok(missing());
    };
    let event_header = match provider {
        Provider::GitHub => "x-github-event",
        Provider::GitLab => "x-gitlab-event",
    };
    let event = headers
        .get(event_header)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let Ok(payload) = serde_json::from_slice::<Value>(&body) else {
        return Ok(refused(StatusCode::BAD_REQUEST, "the body is not JSON"));
    };
    let list: Vec<Mention> = mentions(provider, &event, &payload)
        .into_iter()
        .filter(|m| on_host(&m.url, &host))
        .collect();
    db.write(move |c| {
        let tx = c.transaction()?;
        apply(&tx, connection, actor, &list)?;
        tx.execute(
            "UPDATE git_connections SET last_event_at = ?2 WHERE id = ?1",
            params![connection, now()],
        )?;
        tx.commit()?;
        Ok(())
    })
    .await?;
    Ok(Json(json!({ "received": true })).into_response())
}

pub fn apply(
    c: &Connection,
    connection: i64,
    actor: i64,
    mentions: &[Mention],
) -> rusqlite::Result<(usize, usize)> {
    let (mut linked, mut moved) = (0, 0);
    let mut seen = 0;
    for m in mentions {
        for &number in &m.numbers {
            seen += 1;
            if seen > MAX_NUMBERS {
                return Ok((linked, moved));
            }

            let card: Option<(i64, i64, i64, i64)> = c
                .query_row(
                    "SELECT k.id, k.board_id, b.project_id, k.list_id FROM cards k
                     JOIN lists l ON l.id = k.list_id
                     JOIN boards b ON b.id = k.board_id JOIN projects p ON p.id = b.project_id
                     WHERE k.number = ?1 AND k.is_template = 0 AND k.archived_at IS NULL AND l.archived_at IS NULL
                       AND b.closed_at IS NULL AND p.deleted_at IS NULL AND p.archived_at IS NULL
                       AND EXISTS (SELECT 1 FROM project_members m WHERE m.project_id = p.id AND m.user_id = ?2)
                       AND (b.restricted = 0 OR EXISTS (SELECT 1 FROM board_access a WHERE a.board_id = b.id AND a.user_id = ?2))",
                    params![number, actor],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;
            let Some((card, board, project, list)) = card else {
                continue;
            };
            let at = At::card(project, board, card);
            let added = c.execute(
                "INSERT INTO card_code_links (card_id, connection_id, kind, url, title, state) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (card_id, url) DO NOTHING",
                params![card, connection, m.kind, m.url, m.title, m.state],
            )?;
            if added > 0 {
                linked += 1;
                events::record(
                    c,
                    actor,
                    "code_linked",
                    at,
                    json!({ "kind": m.kind, "title": m.title, "url": m.url }),
                )?;
            } else {
                c.execute(
                    "UPDATE card_code_links SET title = ?3, state = ?4, updated_at = ?5 WHERE card_id = ?1 AND url = ?2",
                    params![card, m.url, m.title, m.state, now()],
                )?;
            }

            if !m.merged {
                continue;
            }

            let target: Option<i64> = c
                .query_row(
                    "SELECT merged_list_id FROM board_code_rules WHERE board_id = ?1",
                    [board],
                    |r| r.get(0),
                )
                .optional()?
                .flatten();
            let Some(target) = target.filter(|t| *t != list) else {
                continue;
            };
            if !open_list(c, board, target)? {
                continue;
            }

            let pos = end_of_list(c, target)?;
            c.execute(
                "UPDATE cards SET list_id = ?2, position = ?3, updated_at = ?4 WHERE id = ?1",
                params![card, target, pos, now()],
            )?;
            events::record(
                c,
                actor,
                "card_moved",
                at,
                json!({ "from_list": list, "to_list": target, "via": "code" }),
            )?;
            moved += 1;
        }
    }
    Ok((linked, moved))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_references_need_the_tz_prefix() {
        assert_eq!(
            refs("Fix TZ-12 and tz-7, not xtz-3, TZ-4x, #5 or Merge pull request #57"),
            vec![12, 7]
        );
        assert_eq!(refs("feature/tz-123-login"), vec![123]);
        assert_eq!(refs("release/2026"), Vec::<i64>::new());
    }

    #[test]
    fn events_become_mentions() {
        let pr = json!({
            "action": "closed",
            "pull_request": { "title": "Login TZ-12", "state": "closed", "merged": true,
                              "html_url": "https://github.com/a/b/pull/5", "head": { "ref": "feature/tz-34-login" } },
        });
        let m = mentions(Provider::GitHub, "pull_request", &pr);
        assert_eq!(m[0].numbers, vec![12, 34]);
        assert!(m[0].merged);
        assert_eq!(m[0].state, "merged");

        let push = json!({
            "ref": "refs/heads/tz-56-api",
            "project": { "web_url": "https://git.example.com/t/p" },
            "commits": [
                { "message": "Add tests for TZ-9\n\nlong body", "url": "https://git.example.com/t/p/-/commit/abc" },
                { "message": "no number", "url": "https://git.example.com/t/p/-/commit/def" },
            ],
        });
        let m = mentions(Provider::GitLab, "Push Hook", &push);
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].kind, "branch");
        assert_eq!(m[0].url, "https://git.example.com/t/p/-/tree/tz-56-api");
        assert_eq!(m[1].title, "Add tests for TZ-9");
        let tag = json!({ "ref": "refs/tags/tz-1", "project": { "web_url": "https://git.example.com/t/p" }, "commits": [] });
        assert!(mentions(Provider::GitLab, "Push Hook", &tag).is_empty());
        let gone = json!({ "ref": "refs/heads/tz-1", "deleted": true, "repository": { "html_url": "https://github.com/a/b" }, "commits": [] });
        assert!(mentions(Provider::GitHub, "push", &gone).is_empty());
        assert!(on_host(&m[1].url, "git.example.com"));
        assert!(!on_host("https://evil.example/x", "git.example.com"));
        assert!(!on_host(
            "https://git.example.com.evil.example/x",
            "git.example.com"
        ));
    }

    #[test]
    fn signatures_are_checked_per_provider() {
        let mut h = HeaderMap::new();
        let body = br#"{"a":1}"#;
        let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(b"s3cret").unwrap();
        mac.update(body);
        let sig = format!("sha256={}", hex(&mac.finalize().into_bytes()));
        h.insert("x-hub-signature-256", sig.parse().unwrap());
        assert!(signed(Provider::GitHub, &h, body, "s3cret"));
        assert!(!signed(Provider::GitHub, &h, body, "other"));
        assert!(!signed(Provider::GitHub, &h, b"{}", "s3cret"));
        h.insert("x-gitlab-token", "s3cret".parse().unwrap());
        assert!(signed(Provider::GitLab, &h, body, "s3cret"));
        assert!(!signed(Provider::GitLab, &HeaderMap::new(), body, "s3cret"));
    }
}
