use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Json;
use axum::routing::{delete, get};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use hmac::{Hmac, Mac};
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Sha256;

use crate::api::COMPANY_PREFIX;
use crate::company::CompanyOwner;
use crate::error::{ApiError, bad};
use crate::projects::path_id;
use crate::session::now;
use crate::state::AppState;
use crate::tenant::Company;

const PREVIEW_PER_MINUTE: u32 = 60;
const CACHE_SECONDS: i64 = 300;
const CACHE_SIZE: usize = 1000;
const MAX_CONNECTIONS: i64 = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    GitHub,
    GitLab,
}

impl Provider {
    fn name(self) -> &'static str {
        match self {
            Provider::GitHub => "github",
            Provider::GitLab => "gitlab",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "github" => Some(Provider::GitHub),
            "gitlab" => Some(Provider::GitLab),
            _ => None,
        }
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
        .route(&p("/preview"), get(preview))
}

pub fn allowed_hosts(extra: &[String]) -> Vec<(Provider, String)> {
    let mut hosts = vec![
        (Provider::GitHub, "github.com".to_string()),
        (Provider::GitLab, "gitlab.com".to_string()),
    ];
    hosts.extend(extra.iter().map(|h| (Provider::GitLab, h.clone())));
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
                [owner, name, "pull", n] if segment_ok(owner) && segment_ok(name) => {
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

fn cipher(secret: &str) -> ChaCha20Poly1305 {
    let mut mac = <Hmac<Sha256> as hmac::digest::KeyInit>::new_from_slice(secret.as_bytes())
        .expect("any key length");
    mac.update(b"tazko-git-token");
    ChaCha20Poly1305::new_from_slice(&mac.finalize().into_bytes()).expect("a 32-byte key")
}

pub fn seal(secret: &str, plain: &str) -> String {
    let mut nonce = [0u8; 12];
    getrandom::fill(&mut nonce).expect("system random source");
    let sealed = cipher(secret)
        .encrypt(&Nonce::from(nonce), plain.as_bytes())
        .expect("encryption does not fail");
    STANDARD.encode([nonce.as_slice(), &sealed].concat())
}

pub fn open(secret: &str, stored: &str) -> Option<String> {
    let bytes = STANDARD.decode(stored).ok()?;
    if bytes.len() < 12 {
        return None;
    }

    let (nonce, sealed) = bytes.split_at(12);
    let nonce: [u8; 12] = nonce.try_into().ok()?;
    let plain = cipher(secret).decrypt(&Nonce::from(nonce), sealed).ok()?;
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
        ureq::Error::HostNotFound => "the server could not be reached".to_string(),
        e => e.to_string().chars().take(200).collect(),
    })?;
    match res.status().as_u16() {
        200 => res
            .body_mut()
            .with_config()
            .limit(1024 * 1024)
            .read_json()
            .map_err(|_| "the server sent an answer that is not JSON".to_string()),
        401 | 403 => Err("the token was refused".into()),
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

fn change(link: &Link, v: &Value) -> Value {
    let (state, author, url) = match link.provider {
        Provider::GitHub => {
            let merged = v["merged"].as_bool().unwrap_or(false) || v["merged_at"].is_string();
            let state = if merged {
                "merged"
            } else {
                v["state"].as_str().unwrap_or("open")
            };
            (
                state.to_string(),
                v["user"]["login"].clone(),
                v["html_url"].clone(),
            )
        }
        Provider::GitLab => {
            let state = match v["state"].as_str().unwrap_or("") {
                "opened" => "open",
                "merged" => "merged",
                "locked" | "closed" => "closed",
                other => other,
            };
            (
                state.to_string(),
                v["author"]["username"].clone(),
                v["web_url"].clone(),
            )
        }
    };
    json!({
        "provider": link.provider.name(),
        "repo": link.repo,
        "number": link.number,
        "title": v["title"].as_str().unwrap_or("").chars().take(300).collect::<String>(),
        "state": state,
        "draft": v["draft"].as_bool().unwrap_or(false),
        "author": author,
        "url": url,
    })
}

fn no_tokens(co: &Company) -> Result<(), ApiError> {
    if co.user.0.token.is_some() {
        Err(ApiError::Forbidden)
    } else {
        Ok(())
    }
}

async fn list(
    State(state): State<AppState>,
    CompanyOwner(co): CompanyOwner,
) -> Result<Json<Value>, ApiError> {
    no_tokens(&co)?;
    let rows = co
        .db
        .read(|c| {
            let mut stmt = c.prepare(
                "SELECT g.id, g.provider, g.host, g.account, g.created_at, coalesce(nullif(p.name, ''), p.email)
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
    no_tokens(&co)?;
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
    let sealed = seal(state.secret.expose(), &token);
    let (name, email) = (co.user.0.name.clone(), co.user.0.email.clone());
    let stored_host = host.clone();
    let stored_account = account.clone();
    let id = co
        .db
        .write(move |c| {
            let tx = c.transaction()?;
            let count: i64 = tx.query_row("SELECT count(*) FROM git_connections", [], |r| r.get(0))?;
            let taken: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM git_connections WHERE host = ?1)",
                [&stored_host],
                |r| r.get(0),
            )?;
            if taken {
                return Ok(Err(bad("that server is already connected; remove it first to change the token")));
            }

            if count >= MAX_CONNECTIONS {
                return Ok(Err(bad("a company can connect up to 10 servers")));
            }

            crate::projects::upsert_person(&tx, by, &name, &email)?;
            tx.execute(
                "INSERT INTO git_connections (provider, host, account, token, created_by) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![provider.name(), stored_host, stored_account, sealed, by],
            )?;
            let id = tx.last_insert_rowid();
            tx.commit()?;
            Ok(Ok(id))
        })
        .await??;
    audit(&state, by, co.org_id, "git_connection_added", &host).await;
    forget(&co.slug);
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
    no_tokens(&co)?;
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
    forget(&co.slug);
    Ok(StatusCode::NO_CONTENT)
}

async fn audit(state: &AppState, by: i64, org: i64, action: &'static str, host: &str) {
    let host = host.to_string();
    let wrote = state
        .dbs
        .control()
        .write(move |c| {
            crate::admin::audit::record(
                c,
                Some(by),
                action,
                Some(org),
                &host,
                json!({ "host": host }),
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = wrote {
        eprintln!("tazko: cannot write the audit entry {action}: {e}");
    }
}

type Cache = Mutex<HashMap<String, (i64, Value)>>;

fn cache() -> &'static Cache {
    static CACHE: OnceLock<Cache> = OnceLock::new();
    CACHE.get_or_init(Cache::default)
}

fn forget(slug: &str) {
    let prefix = format!("{slug} ");
    cache()
        .lock()
        .unwrap()
        .retain(|k, _| !k.starts_with(&prefix));
}

#[derive(Deserialize)]
struct PreviewQuery {
    url: String,
}

async fn preview(
    State(state): State<AppState>,
    co: Company,
    Query(q): Query<PreviewQuery>,
) -> Result<Json<Value>, ApiError> {
    let Some(link) = parse_link(q.url.trim(), &state.settings.git_hosts) else {
        return Err(bad("that is not a merge request or pull request address"));
    };
    let key = format!("{} {}/{}/{}", co.slug, link.host, link.repo, link.number);
    if let Some((at, v)) = cache().lock().unwrap().get(&key)
        && now() - at < CACHE_SECONDS
    {
        return Ok(Json(v.clone()));
    }

    state
        .rate
        .hit_up_to(
            &format!("git-preview:{}:{}", co.slug, co.user.0.user_id),
            now(),
            PREVIEW_PER_MINUTE,
        )
        .map_err(ApiError::TooMany)?;
    let host = link.host.clone();
    let stored = co
        .db
        .read(move |c| {
            Ok(c.query_row(
                "SELECT provider, token FROM git_connections WHERE host = ?1",
                [host],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?)
        })
        .await?;
    let Some((provider, sealed)) = stored else {
        return Ok(Json(
            json!({ "connected": false, "provider": link.provider.name(), "repo": link.repo, "number": link.number }),
        ));
    };
    let token = open(state.secret.expose(), &sealed)
        .ok_or_else(|| ApiError::Internal("a stored token cannot be read".into()))?;
    if Provider::parse(&provider) != Some(link.provider) {
        return Err(ApiError::NotFound);
    }

    let path = match link.provider {
        Provider::GitHub => format!("/repos/{}/pulls/{}", link.repo, link.number),
        Provider::GitLab => format!(
            "/projects/{}/merge_requests/{}",
            link.repo.replace('/', "%2F"),
            link.number
        ),
    };
    let allow_local = state.settings.webhooks_allow_local;
    let host = link.host.clone();
    let answer = tokio::task::spawn_blocking(move || {
        call(link.provider, &host, &token, &path, allow_local).map(|v| change(&link, &v))
    })
    .await
    .map_err(|_| ApiError::Internal("the preview could not be fetched".into()))?;
    let mut value = match answer {
        Ok(v) => v,
        Err(e) => return Ok(Json(json!({ "connected": true, "error": e }))),
    };
    value["connected"] = json!(true);
    let mut cache = cache().lock().unwrap();
    if cache.len() >= CACHE_SIZE {
        cache.clear();
    }
    cache.insert(key, (now(), value.clone()));
    Ok(Json(value))
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn tokens_are_sealed_with_the_server_secret() {
        let sealed = seal("server-secret-of-some-length", "glpat-abc");
        assert!(!sealed.contains("glpat"));
        assert_eq!(
            open("server-secret-of-some-length", &sealed).as_deref(),
            Some("glpat-abc")
        );
        assert_eq!(open("another-secret-of-some-length", &sealed), None);
        assert_ne!(sealed, seal("server-secret-of-some-length", "glpat-abc"));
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
