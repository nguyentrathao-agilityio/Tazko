use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Json;
use axum::routing::{delete, get};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use hmac::{Hmac, Mac};
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Sha256;

use crate::api::COMPANY_PREFIX;
use crate::boards::Board;
use crate::company::CompanyOwner;
use crate::error::{ApiError, bad};
use crate::projects::path_id;
use crate::session::now;
use crate::state::AppState;

const PREVIEW_PER_MINUTE: u32 = 60;
const CACHE_SECONDS: i64 = 300;
const CACHE_SIZE: usize = 1000;
const MAX_CONNECTIONS: i64 = 10;
const ERROR_SECONDS: i64 = 60;
const MAX_LINKS: usize = 5;
const ALREADY: &str = "that server is already connected; disconnect it first to change the token";
const TOO_MANY: &str = "a company can connect up to 10 servers";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    GitHub,
    GitLab,
}

impl Provider {
    pub fn name(self) -> &'static str {
        match self {
            Provider::GitHub => "github",
            Provider::GitLab => "gitlab",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [Provider::GitHub, Provider::GitLab]
            .into_iter()
            .find(|p| p.name() == s)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Link {
    pub provider: Provider,
    pub host: String,
    pub repo: String,
    pub number: u64,
}

pub fn routes() -> Router<AppState> {
    let p = |s: &str| format!("{COMPANY_PREFIX}/integrations/git{s}");
    Router::new()
        .route(&p(""), get(list).post(create))
        .route(&p("/{connection}"), delete(remove))
        .route(
            &format!("{COMPANY_PREFIX}/boards/{{board}}/cards/{{card}}/changes"),
            get(changes),
        )
}

pub fn allowed_hosts(extra: &[String]) -> Vec<(Provider, String)> {
    let mut hosts = vec![
        (Provider::GitHub, "github.com".to_string()),
        (Provider::GitLab, "gitlab.com".to_string()),
    ];
    for h in extra {
        if !hosts.iter().any(|(_, known)| known == h) {
            hosts.push((Provider::GitLab, h.clone()));
        }
    }
    hosts
}

pub fn parse_link(url: &str, extra: &[String]) -> Option<Link> {
    let rest = url.strip_prefix("https://")?;
    let (host, path) = rest.split_once('/')?;
    let host = host.to_ascii_lowercase();
    let path = path.split(['?', '#']).next()?.trim_end_matches('/');
    let provider = allowed_hosts(extra)
        .into_iter()
        .find(|(_, h)| *h == host)?
        .0;
    let segment_ok = |s: &str| {
        !s.is_empty()
            && s != "."
            && s != ".."
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    };
    let (repo, number) = match provider {
        Provider::GitHub => {
            let parts: Vec<&str> = path.split('/').collect();
            match parts.as_slice() {
                [owner, name, "pull", n, ..] if segment_ok(owner) && segment_ok(name) => {
                    (format!("{owner}/{name}"), n.parse().ok()?)
                }
                _ => return None,
            }
        }
        Provider::GitLab => {
            let (repo, tail) = path.split_once("/-/merge_requests/")?;
            if repo.split('/').count() < 2 || !repo.split('/').all(segment_ok) {
                return None;
            }
            (repo.to_string(), tail.split('/').next()?.parse().ok()?)
        }
    };
    (number > 0).then_some(Link {
        provider,
        host,
        repo,
        number,
    })
}

fn bound(org: i64, host: &str) -> String {
    format!("{org}|{host}")
}

fn cipher(secret: &str) -> ChaCha20Poly1305 {
    let mut mac = <Hmac<Sha256> as hmac::digest::KeyInit>::new_from_slice(secret.as_bytes())
        .expect("any key length");
    mac.update(b"tazko-git-token");
    ChaCha20Poly1305::new_from_slice(&mac.finalize().into_bytes()).expect("a 32-byte key")
}

pub fn seal(secret: &str, org: i64, host: &str, plain: &str) -> String {
    let mut nonce = [0u8; 12];
    getrandom::fill(&mut nonce).expect("system random source");
    let sealed = cipher(secret)
        .encrypt(
            &Nonce::from(nonce),
            Payload {
                msg: plain.as_bytes(),
                aad: bound(org, host).as_bytes(),
            },
        )
        .expect("encryption does not fail");
    STANDARD.encode([nonce.as_slice(), &sealed].concat())
}

pub fn open(secret: &str, org: i64, host: &str, stored: &str) -> Option<String> {
    let bytes = STANDARD.decode(stored).ok()?;
    if bytes.len() < 12 {
        return None;
    }

    let (nonce, sealed) = bytes.split_at(12);
    let nonce: [u8; 12] = nonce.try_into().ok()?;
    let plain = cipher(secret)
        .decrypt(
            &Nonce::from(nonce),
            Payload {
                msg: sealed,
                aad: bound(org, host).as_bytes(),
            },
        )
        .ok()?;
    String::from_utf8(plain).ok()
}

fn api_base(provider: Provider, host: &str) -> String {
    match provider {
        Provider::GitHub => "https://api.github.com".into(),
        Provider::GitLab => format!("https://{host}/api/v4"),
    }
}

fn call(
    provider: Provider,
    host: &str,
    token: &str,
    path: &str,
    allow_local: bool,
) -> Result<Value, String> {
    let url = format!("{}{path}", api_base(provider, host));
    crate::webhooks::guard::check_scheme(&url, allow_local)?;
    let request = crate::webhooks::worker::agent(allow_local).get(&url);
    let request = match provider {
        Provider::GitHub => request
            .header("Authorization", format!("Bearer {token}"))
            .header("Accept", "application/vnd.github+json"),
        Provider::GitLab => request.header("PRIVATE-TOKEN", token),
    };
    let mut res = request.call().map_err(|e| match e {
        ureq::Error::Timeout(_) => "the server did not answer in time".to_string(),
        _ => "the server could not be reached".to_string(),
    })?;
    match res.status().as_u16() {
        200 => res
            .body_mut()
            .with_config()
            .limit(1024 * 1024)
            .read_json()
            .map_err(|_| "the server sent an answer that is not JSON".to_string()),
        401 | 403 => Err("the token was refused".into()),
        429 => Err("the server asked to slow down; try again later".into()),
        404 => Err("not found, or the token cannot see it".into()),
        code => Err(format!("the server answered {code}")),
    }
}

fn account(provider: Provider, me: &Value) -> Option<String> {
    let field = match provider {
        Provider::GitHub => "login",
        Provider::GitLab => "username",
    };
    me[field].as_str().map(str::to_string)
}

fn web_url(link: &Link) -> String {
    match link.provider {
        Provider::GitHub => format!("https://github.com/{}/pull/{}", link.repo, link.number),
        Provider::GitLab => format!(
            "https://{}/{}/-/merge_requests/{}",
            link.host, link.repo, link.number
        ),
    }
}

fn change(link: &Link, v: &Value) -> Value {
    let (state, author) = match link.provider {
        Provider::GitHub => {
            let merged = v["merged"].as_bool().unwrap_or(false) || v["merged_at"].is_string();
            let state = if merged {
                "merged"
            } else {
                v["state"].as_str().unwrap_or("open")
            };
            (state, v["user"]["login"].as_str())
        }
        Provider::GitLab => {
            let state = match v["state"].as_str().unwrap_or("") {
                "merged" => "merged",
                "closed" => "closed",
                _ => "open",
            };
            (state, v["author"]["username"].as_str())
        }
    };
    json!({
        "connected": true,
        "provider": link.provider.name(),
        "repo": link.repo,
        "number": link.number,
        "title": v["title"].as_str().unwrap_or("").chars().take(300).collect::<String>(),
        "state": if state == "closed" || state == "merged" { state } else { "open" },
        "draft": v["draft"].as_bool().unwrap_or(false),
        "author": author.map(|a| a.chars().take(100).collect::<String>()),
        "url": web_url(link),
    })
}

async fn list(
    State(state): State<AppState>,
    CompanyOwner(co): CompanyOwner,
) -> Result<Json<Value>, ApiError> {
    crate::device::session_only(&co.user)?;
    let rows = co
        .db
        .read(|c| {
            let mut stmt = c.prepare(
                "SELECT g.id, g.provider, g.host, g.account, g.created_at, coalesce(nullif(p.name, ''), p.email),
                        g.events_secret IS NOT NULL, g.last_event_at
                 FROM git_connections g LEFT JOIN people p ON p.id = g.created_by ORDER BY g.id",
            )?;
            let rows = stmt
                .query_map([], |r| {
                    Ok(json!({
                        "id": r.get::<_, i64>(0)?,
                        "provider": r.get::<_, String>(1)?,
                        "host": r.get::<_, String>(2)?,
                        "account": r.get::<_, String>(3)?,
                        "created_at": r.get::<_, i64>(4)?,
                        "by": r.get::<_, Option<String>>(5)?,
                        "events": r.get::<_, bool>(6)?,
                        "last_event_at": r.get::<_, Option<i64>>(7)?,
                    }))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .await?;
    let hosts: Vec<Value> = allowed_hosts(&state.settings.git_hosts)
        .into_iter()
        .map(|(p, h)| json!({ "provider": p.name(), "host": h }))
        .collect();
    Ok(Json(json!({ "connections": rows, "hosts": hosts })))
}

#[derive(Deserialize)]
struct NewConnection {
    host: String,
    token: String,
}

async fn create(
    State(state): State<AppState>,
    owner: CompanyOwner,
    headers: HeaderMap,
    Json(body): Json<NewConnection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let by = owner.writing(&headers)?;
    let co = owner.0;
    crate::device::session_only(&co.user)?;
    let host = body.host.trim().to_ascii_lowercase();
    let Some((provider, host)) = allowed_hosts(&state.settings.git_hosts)
        .into_iter()
        .find(|(_, h)| *h == host)
    else {
        return Err(bad(
            "that server is not allowed; a server admin can add it to TAZKO_GIT_HOSTS",
        ));
    };
    let token = body.token.trim().to_string();
    if token.is_empty()
        || token.len() > 500
        || token.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(bad("paste an access token"));
    }

    let probe = host.clone();
    let blocked = co
        .db
        .read(move |c| {
            let (count, taken): (i64, bool) = c.query_row(
                "SELECT count(*), coalesce(sum(host = ?1), 0) > 0 FROM git_connections",
                [probe],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            Ok(if taken {
                Some(ALREADY)
            } else if count >= MAX_CONNECTIONS {
                Some(TOO_MANY)
            } else {
                None
            })
        })
        .await?;
    if let Some(message) = blocked {
        return Err(bad(message));
    }

    state
        .rate
        .hit_up_to(&format!("git-connect:{}", co.org_id), now(), 10)
        .map_err(ApiError::TooMany)?;
    let allow_local = state.settings.webhooks_allow_local;
    let (check_host, check_token) = (host.clone(), token.clone());
    let me = tokio::task::spawn_blocking(move || {
        call(provider, &check_host, &check_token, "/user", allow_local)
    })
    .await
    .map_err(|_| bad("the token could not be checked"))?
    .map_err(|e| bad(&format!("the token could not be checked: {e}")))?;
    let account =
        account(provider, &me).ok_or_else(|| bad("the server did not say whose token this is"))?;
    let sealed = seal(state.secret.expose(), co.org_id, &host, &token);
    let (name, email) = (co.user.0.name.clone(), co.user.0.email.clone());
    let stored_host = host.clone();
    let stored_account = account.clone();
    let id = co
        .db
        .write(move |c| {
            let tx = c.transaction()?;
            let count: i64 = tx.query_row("SELECT count(*) FROM git_connections", [], |r| r.get(0))?;
            if count >= MAX_CONNECTIONS {
                return Ok(Err(bad(TOO_MANY)));
            }

            crate::projects::upsert_person(&tx, by, &name, &email)?;
            let added = tx.execute(
                "INSERT INTO git_connections (provider, host, account, token, created_by) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (host) DO NOTHING",
                params![provider.name(), stored_host, stored_account, sealed, by],
            )?;
            if added == 0 {
                return Ok(Err(bad(ALREADY)));
            }

            let id = tx.last_insert_rowid();
            tx.commit()?;
            Ok(Ok(id))
        })
        .await??;
    audit(&state, by, co.org_id, "git_connection_added", &host).await;
    forget(co.org_id);
    Ok((
        StatusCode::CREATED,
        Json(json!({ "id": id, "provider": provider.name(), "host": host, "account": account })),
    ))
}

async fn remove(
    State(state): State<AppState>,
    owner: CompanyOwner,
    headers: HeaderMap,
    Path(params): Path<HashMap<String, String>>,
) -> Result<StatusCode, ApiError> {
    let by = owner.writing(&headers)?;
    let co = owner.0;
    crate::device::session_only(&co.user)?;
    let id = path_id(&params, "connection")?;
    let host = co
        .db
        .write(move |c| {
            Ok(c.query_row(
                "DELETE FROM git_connections WHERE id = ?1 RETURNING host",
                [id],
                |r| r.get::<_, String>(0),
            )
            .optional()?)
        })
        .await?
        .ok_or(ApiError::NotFound)?;
    audit(&state, by, co.org_id, "git_connection_removed", &host).await;
    forget(co.org_id);
    Ok(StatusCode::NO_CONTENT)
}

async fn audit(state: &AppState, by: i64, org: i64, action: &'static str, host: &str) {
    crate::admin::audit::record_later(
        state,
        by,
        org,
        action,
        host.to_string(),
        json!({ "host": host }),
    )
    .await;
}

#[derive(Default)]
struct Cache {
    entries: HashMap<(i64, String), (i64, Value)>,
    generation: HashMap<i64, u64>,
}

fn cache() -> &'static Mutex<Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

fn forget(org: i64) {
    let mut cache = cache().lock().unwrap();
    cache.entries.retain(|(o, _), _| *o != org);
    *cache.generation.entry(org).or_default() += 1;
}

fn remember(org: i64, generation: u64, key: String, value: &Value, at: i64) {
    let mut cache = cache().lock().unwrap();
    if cache.generation.get(&org).copied().unwrap_or_default() != generation {
        return;
    }

    if cache.entries.len() >= CACHE_SIZE {
        cache.entries.retain(|_, (until, _)| *until > at);
    }

    if cache.entries.len() >= CACHE_SIZE {
        cache.entries.retain(|(o, _), _| *o != org);
    }

    let ttl = if value.get("error").is_some() {
        ERROR_SECONDS
    } else {
        CACHE_SECONDS
    };
    cache.entries.insert((org, key), (at + ttl, value.clone()));
}

pub fn links_in(html: &str, extra: &[String]) -> Vec<Link> {
    let mut found: Vec<Link> = vec![];
    for (at, _) in html.match_indices("https://") {
        let raw: String = html[at..]
            .chars()
            .take_while(|c| !c.is_whitespace() && !"\"'<>".contains(*c))
            .collect();
        if let Some(link) = parse_link(&raw, extra)
            && !found.contains(&link)
        {
            found.push(link);
            if found.len() == MAX_LINKS {
                break;
            }
        }
    }
    found
}

fn gate() -> &'static tokio::sync::Semaphore {
    static GATE: OnceLock<tokio::sync::Semaphore> = OnceLock::new();
    GATE.get_or_init(|| tokio::sync::Semaphore::new(8))
}

fn api_path(link: &Link) -> String {
    match link.provider {
        Provider::GitHub => format!("/repos/{}/pulls/{}", link.repo, link.number),
        Provider::GitLab => format!(
            "/projects/{}/merge_requests/{}",
            link.repo.replace('/', "%2F"),
            link.number
        ),
    }
}

fn failed(link: &Link, error: &str) -> Value {
    json!({ "connected": true, "provider": link.provider.name(), "repo": link.repo, "number": link.number, "url": web_url(link), "error": error })
}

async fn changes(
    State(state): State<AppState>,
    board: Board,
    Path(params): Path<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let card = path_id(&params, "card")?;
    let id = board.id;
    let co = &board.project.company;
    let (description, connections, linked) = co
        .db
        .read(move |c| {
            let description: Option<String> = c
                .query_row(
                    "SELECT description FROM cards WHERE id = ?1 AND board_id = ?2",
                    params![card, id],
                    |r| r.get(0),
                )
                .optional()?;
            let mut stmt = c.prepare("SELECT host, token FROM git_connections")?;
            let connections = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
                .collect::<Result<HashMap<_, _>, _>>()?;
            let mut stmt = c.prepare(
                "SELECT kind, url, title, state, updated_at FROM card_code_links WHERE card_id = ?1 ORDER BY updated_at DESC, id DESC LIMIT 20",
            )?;
            let linked = stmt
                .query_map([card], |r| {
                    Ok(json!({
                        "kind": r.get::<_, String>(0)?,
                        "url": r.get::<_, String>(1)?,
                        "title": r.get::<_, String>(2)?,
                        "state": r.get::<_, String>(3)?,
                        "updated_at": r.get::<_, i64>(4)?,
                    }))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok((description, connections, linked))
        })
        .await?;
    let description = description.ok_or(ApiError::NotFound)?;
    let org = co.org_id;
    let mut out = vec![];
    let mut fetch = vec![];
    for link in links_in(&description, &state.settings.git_hosts) {
        let key = format!("{}/{}/{}", link.host, link.repo, link.number);
        let hit = cache()
            .lock()
            .unwrap()
            .entries
            .get(&(org, key.clone()))
            .filter(|(until, _)| *until > now())
            .map(|(_, v)| v.clone());
        match (hit, connections.get(&link.host)) {
            (Some(v), _) => out.push(v),
            (None, None) => out.push(json!({ "connected": false, "provider": link.provider.name(), "repo": link.repo, "number": link.number, "url": web_url(&link) })),
            (None, Some(sealed)) => fetch.push((key, link, sealed.clone())),
        }
    }

    if !fetch.is_empty()
        && state
            .rate
            .hit_up_to(
                &format!("git-preview:{org}:{}", co.user.0.user_id),
                now(),
                PREVIEW_PER_MINUTE,
            )
            .is_err()
    {
        for (_, link, _) in fetch.drain(..) {
            out.push(failed(&link, "too many previews; try again in a minute"));
        }
    }

    let generation = cache()
        .lock()
        .unwrap()
        .generation
        .get(&org)
        .copied()
        .unwrap_or_default();
    let allow_local = state.settings.webhooks_allow_local;
    let mut jobs = tokio::task::JoinSet::new();
    for (key, link, sealed) in fetch {
        let Some(token) = open(state.secret.expose(), org, &link.host, &sealed) else {
            out.push(failed(&link, "disconnect and connect this server again"));
            continue;
        };
        jobs.spawn(async move {
            let _permit = gate().acquire().await.ok();
            let answer = tokio::task::spawn_blocking(move || {
                match call(
                    link.provider,
                    &link.host,
                    &token,
                    &api_path(&link),
                    allow_local,
                ) {
                    Ok(v) => change(&link, &v),
                    Err(e) => failed(&link, &e),
                }
            })
            .await
            .unwrap_or_else(
                |_| json!({ "connected": true, "error": "the preview could not be fetched" }),
            );
            (key, answer)
        });
    }

    while let Some(done) = jobs.join_next().await {
        if let Ok((key, value)) = done {
            remember(org, generation, key, &value, now());
            out.push(value);
        }
    }

    Ok(Json(json!({ "changes": out, "linked": linked })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_found_in_a_description_once_each() {
        let html = "<p><a href=\"https://github.com/acme/shop/pull/42/files\">x</a> https://github.com/acme/shop/pull/42 https://gitlab.com/a/b/-/merge_requests/3 https://evil.example/a/b/pull/1</p>";
        let links = links_in(html, &[]);
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].number, 42);
        assert_eq!(links[1].repo, "a/b");
    }

    #[test]
    fn links_are_read_only_from_allowed_servers() {
        let extra = vec!["git.example.com".to_string()];
        assert_eq!(
            parse_link("https://github.com/acme/shop/pull/42", &extra),
            Some(Link {
                provider: Provider::GitHub,
                host: "github.com".into(),
                repo: "acme/shop".into(),
                number: 42
            })
        );
        assert_eq!(
            parse_link(
                "https://git.example.com/team/sub/shop/-/merge_requests/7/diffs?x=1",
                &extra
            ),
            Some(Link {
                provider: Provider::GitLab,
                host: "git.example.com".into(),
                repo: "team/sub/shop".into(),
                number: 7
            })
        );
        for bad in [
            "http://github.com/acme/shop/pull/42",
            "https://github.com/acme/shop/issues/42",
            "https://github.com/acme/../pull/42",
            "https://evil.example/team/shop/-/merge_requests/7",
            "https://gitlab.com/shop/-/merge_requests/7",
            "https://gitlab.com/team/shop/-/merge_requests/0",
            "https://github.com.evil.example/acme/shop/pull/1",
        ] {
            assert_eq!(parse_link(bad, &extra), None, "{bad}");
        }
    }

    #[test]
    fn tokens_are_sealed_with_the_server_secret_and_bound_to_their_place() {
        let k = "server-secret-of-some-length";
        let sealed = seal(k, 1, "gitlab.com", "glpat-abc");
        assert!(!sealed.contains("glpat"));
        assert_eq!(
            open(k, 1, "gitlab.com", &sealed).as_deref(),
            Some("glpat-abc")
        );
        assert_eq!(
            open("another-secret-of-some-length", 1, "gitlab.com", &sealed),
            None
        );
        assert_eq!(open(k, 2, "gitlab.com", &sealed), None);
        assert_eq!(open(k, 1, "github.com", &sealed), None);
        assert_ne!(sealed, seal(k, 1, "gitlab.com", "glpat-abc"));
    }

    #[test]
    fn answers_become_one_shape() {
        let gh = Link {
            provider: Provider::GitHub,
            host: "github.com".into(),
            repo: "a/b".into(),
            number: 1,
        };
        let v = change(
            &gh,
            &json!({ "title": "Fix", "state": "closed", "merged": true, "user": { "login": "mai" }, "html_url": "https://github.com/a/b/pull/1" }),
        );
        assert_eq!(v["state"], "merged");
        assert_eq!(v["author"], "mai");
        let gl = Link {
            provider: Provider::GitLab,
            host: "gitlab.com".into(),
            repo: "a/b".into(),
            number: 1,
        };
        let v = change(
            &gl,
            &json!({ "title": "Fix", "state": "opened", "author": { "username": "an" }, "web_url": "https://gitlab.com/a/b/-/merge_requests/1" }),
        );
        assert_eq!(v["state"], "open");
        assert_eq!(v["provider"], "gitlab");
    }
}
