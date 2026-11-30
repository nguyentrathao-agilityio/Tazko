mod common;

use axum::http::{Method, StatusCode};
use common::hooks::{C, post_raw, req, world, world_with};
use serde_json::{Value, json};

#[tokio::test]
async fn preset_webhooks_turn_tool_payloads_into_cards() {
    let w = world().await;
    let base = format!("{C}/boards/{}/inbound", w.board);
    let (s, _) = req(
        &w.app,
        &w.owner,
        Method::POST,
        &base,
        Some(json!({ "name": "Unknown", "list_id": w.list, "mapping": { "preset": "nope" } })),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (_, listed) = req(&w.app, &w.owner, Method::GET, &base, None).await;
    assert_eq!(listed["presets"][1]["id"], "sentry");

    let (s, hook) = req(
        &w.app,
        &w.owner,
        Method::POST,
        &base,
        Some(json!({ "name": "Errors", "list_id": w.list, "mapping": { "preset": "sentry", "title": "/ignored" } })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{hook}");
    let url = hook["url"].as_str().unwrap().to_string();
    let alert = json!({
        "action": "triggered",
        "data": { "event": { "title": "TypeError", "issue_id": "77", "level": "error",
                             "web_url": "https://acme.sentry.io/issues/77/" } },
    });
    let (s, made) = post_raw(&w.app, &url, alert.to_string()).await;
    assert_eq!(s, StatusCode::CREATED, "{made}");
    assert_eq!(made["note"], "labels not on the board: error");
    let (s, again) = post_raw(&w.app, &url, alert.to_string()).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        again["card"], made["card"],
        "the same issue updates one card"
    );
    let (_, card) = req(
        &w.app,
        &w.member,
        Method::GET,
        &format!("{C}/boards/{}/cards/{}", w.board, made["card"]),
        None,
    )
    .await;
    assert_eq!(card["title"], "TypeError");
    assert!(
        card["description"]
            .as_str()
            .unwrap()
            .contains("https://acme.sentry.io/issues/77/")
    );
    let (s, skipped) = post_raw(
        &w.app,
        &url,
        json!({ "action": "resolved", "data": { "issue": { "id": "77", "title": "TypeError" } } })
            .to_string(),
    )
    .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{skipped}");
    assert_eq!(skipped["card"], Value::Null);
    let (s, _) = post_raw(&w.app, &url, json!({ "title": "plain" }).to_string()).await;
    assert_eq!(
        s,
        StatusCode::UNPROCESSABLE_ENTITY,
        "a preset expects its own payload"
    );

    let (_, notes) = req(
        &w.app,
        &w.owner,
        Method::POST,
        &base,
        Some(json!({ "name": "Meetings", "list_id": w.list, "mapping": { "preset": "read_ai" } })),
    )
    .await;
    let (s, made) = post_raw(
        &w.app,
        notes["url"].as_str().unwrap(),
        json!({ "session_id": "S1", "title": "Weekly sync", "summary": "Launch on Monday.", "action_items": [{ "text": "Send the plan" }] }).to_string(),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{made}");
}

#[tokio::test]
async fn owners_connect_git_servers_and_members_get_link_previews() {
    let w = world().await;
    let base = format!("{C}/integrations/git");
    let (s, _) = req(&w.app, &w.member, Method::GET, &base, None).await;
    assert_eq!(
        s,
        StatusCode::FORBIDDEN,
        "only company owners manage connections"
    );
    let boss = &w.boss;
    let (s, listed) = req(&w.app, boss, Method::GET, &base, None).await;
    assert_eq!(s, StatusCode::OK, "{listed}");
    assert_eq!(listed["hosts"][0]["host"], "github.com");
    assert_eq!(listed["connections"], json!([]));

    let (s, v) = req(
        &w.app,
        boss,
        Method::POST,
        &base,
        Some(json!({ "host": "git.evil.example", "token": "abc" })),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"].as_str().unwrap().contains("TAZKO_GIT_HOSTS"));

    let (_, made) = req(
        &w.app,
        &w.owner,
        Method::POST,
        &format!("{C}/boards/{}/cards", w.board),
        Some(json!({ "list_id": w.list, "title": "Ship it" })),
    )
    .await;
    let card = made["cards"][0]["id"].as_i64().unwrap();
    req(
        &w.app,
        &w.owner,
        Method::PATCH,
        &format!("{C}/boards/{}/cards/{card}", w.board),
        Some(json!({ "description_markdown": "Fix in https://github.com/acme/shop/pull/42 and https://example.com/a/pull/1" })),
    )
    .await;
    let changes = format!("{C}/boards/{}/cards/{card}/changes", w.board);
    let (s, v) = req(&w.app, &w.member, Method::GET, &changes, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        v["changes"],
        json!([{ "connected": false, "provider": "github", "repo": "acme/shop", "number": 42, "url": "https://github.com/acme/shop/pull/42" }])
    );

    let org: i64 = w
        .app
        .sql(|c| {
            c.query_row("SELECT id FROM orgs WHERE slug = 'company-a'", [], |r| {
                r.get(0)
            })
        })
        .await;
    let sealed = tazko::integrations::git::seal(
        w.app.state.secret.expose(),
        org + 1,
        "github.com",
        "ghp_test",
    );
    w.app
        .state
        .dbs
        .tenant("company-a")
        .unwrap()
        .write(move |c| {
            Ok(c.execute(
                "INSERT INTO git_connections (provider, host, account, token) VALUES ('github', 'github.com', 'acme-bot', ?1)",
                [sealed],
            )?)
        })
        .await
        .unwrap();
    let (_, v) = req(&w.app, &w.member, Method::GET, &changes, None).await;
    assert_eq!(
        v["changes"][0]["error"], "disconnect and connect this server again",
        "a token sealed for another company or server is never used"
    );
    let (s, v) = req(
        &w.app,
        boss,
        Method::POST,
        &base,
        Some(json!({ "host": "github.com", "token": "ghp_other" })),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"].as_str().unwrap().contains("already connected"));

    let board = w.board;
    w.app
        .state
        .dbs
        .tenant("company-a")
        .unwrap()
        .write(move |c| Ok(c.execute("UPDATE boards SET restricted = 1 WHERE id = ?1", [board])?))
        .await
        .unwrap();
    let (s, _) = req(&w.app, &w.member, Method::GET, &changes, None).await;
    assert!(
        s == StatusCode::NOT_FOUND || s == StatusCode::FORBIDDEN,
        "no previews from a board the person cannot see: {s}"
    );

    let (s, listed) = req(&w.app, boss, Method::GET, &base, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(listed["connections"][0]["account"], "acme-bot");
    assert!(
        !listed.to_string().contains("ghp_test"),
        "the token is never sent back"
    );
    let id = listed["connections"][0]["id"].as_i64().unwrap();
    let (s, _) = req(&w.app, boss, Method::DELETE, &format!("{base}/{id}"), None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let audit: Vec<String> = w
        .app
        .sql(|c| {
            let mut s = c.prepare("SELECT action FROM audit_log WHERE action LIKE 'git_%'")?;
            s.query_map([], |r| r.get(0))?.collect()
        })
        .await;
    assert_eq!(audit, vec!["git_connection_removed"]);
}

#[tokio::test]
async fn signed_git_events_link_cards_by_number_and_move_merged_ones() {
    use hmac::{Hmac, KeyInit, Mac};

    let w = world().await;
    let boss_id = w.boss.id;
    w.app
        .state
        .dbs
        .tenant("company-a")
        .unwrap()
        .write(move |c| {
            c.execute("INSERT OR IGNORE INTO people (id, name) VALUES (?1, 'Boss')", [boss_id])?;
            c.execute(
                "INSERT OR IGNORE INTO project_members (project_id, user_id, role) SELECT id, ?1, 'member' FROM projects",
                [boss_id],
            )?;
            Ok(c.execute(
                "INSERT INTO git_connections (provider, host, account, token, created_by) VALUES ('github', 'github.com', 'bot', 'x', ?1)",
                [boss_id],
            )?)
        })
        .await
        .unwrap();
    let base = format!("{C}/integrations/git/1/events");
    let (s, _) = req(&w.app, &w.member, Method::POST, &base, None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, made) = req(&w.app, &w.boss, Method::POST, &base, None).await;
    assert_eq!(s, StatusCode::OK, "{made}");
    let url = made["url"].as_str().unwrap().to_string();
    let secret = made["secret"].as_str().unwrap().to_string();
    assert!(url.ends_with("/api/v1/in/git/company-a/1"), "{url}");

    let (_, card) = req(
        &w.app,
        &w.owner,
        Method::POST,
        &format!("{C}/boards/{}/cards", w.board),
        Some(json!({ "list_id": w.list, "title": "Login" })),
    )
    .await;
    let card = &card["cards"][0];
    let id = card["id"].as_i64().unwrap();
    let number: i64 = w
        .app
        .state
        .dbs
        .tenant("company-a")
        .unwrap()
        .read(move |c| {
            Ok(c.query_row("SELECT number FROM cards WHERE id = ?1", [id], |r| r.get(0))?)
        })
        .await
        .unwrap();
    let (_, board) = req(
        &w.app,
        &w.owner,
        Method::GET,
        &format!("{C}/boards/{}", w.board),
        None,
    )
    .await;
    let done = board["lists"].as_array().unwrap().last().unwrap()["id"]
        .as_i64()
        .unwrap();
    let rule = format!("{C}/boards/{}/code-rule", w.board);
    let (s, _) = req(
        &w.app,
        &w.member,
        Method::PUT,
        &rule,
        Some(json!({ "merged_list_id": done })),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "only project owners set the rule");
    let (s, _) = req(
        &w.app,
        &w.owner,
        Method::PUT,
        &rule,
        Some(json!({ "merged_list_id": done })),
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT);

    let send = |body: Value, secret: &str| {
        let raw = body.to_string();
        let mut mac = <Hmac<sha2::Sha256> as KeyInit>::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(raw.as_bytes());
        let sig = format!(
            "sha256={}",
            tazko::session::hex(&mac.finalize().into_bytes())
        );
        let path = url
            .split_once("/api/")
            .map(|(_, r)| format!("/api/{r}"))
            .unwrap();
        let app = &w.app;
        async move {
            let res = app
                .send(
                    axum::http::Request::builder()
                        .method(Method::POST)
                        .uri(path)
                        .header("content-type", "application/json")
                        .header("x-github-event", "pull_request")
                        .header("x-hub-signature-256", sig)
                        .body(axum::body::Body::from(raw))
                        .unwrap(),
                )
                .await;
            let status = res.status();
            (
                status,
                serde_json::from_str::<Value>(&common::body_text(res).await).unwrap_or(Value::Null),
            )
        }
    };
    let opened = json!({
        "action": "opened",
        "pull_request": { "title": format!("Login page TZ-{number}"), "state": "open", "merged": false,
                          "html_url": "https://github.com/acme/shop/pull/5", "head": { "ref": "login" } },
    });
    let (s, _) = send(opened.clone(), "wrong").await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, v) = send(opened, &secret).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v, json!({ "received": true }));

    let merged = json!({
        "action": "closed",
        "pull_request": { "title": format!("Login page TZ-{number}"), "state": "closed", "merged": true,
                          "html_url": "https://github.com/acme/shop/pull/5", "head": { "ref": "login" } },
    });
    let (_, v) = send(merged, &secret).await;
    assert_eq!(v, json!({ "received": true }));
    let (_, c) = req(
        &w.app,
        &w.member,
        Method::GET,
        &format!("{C}/boards/{}/cards/{id}", w.board),
        None,
    )
    .await;
    assert_eq!(c["list"]["id"], done);
    let (_, changes) = req(
        &w.app,
        &w.member,
        Method::GET,
        &format!("{C}/boards/{}/cards/{id}/changes", w.board),
        None,
    )
    .await;
    assert_eq!(changes["linked"][0]["state"], "merged");
    assert_eq!(
        changes["linked"][0]["url"],
        "https://github.com/acme/shop/pull/5"
    );

    let elsewhere = json!({
        "action": "opened",
        "pull_request": { "title": format!("Phish TZ-{number}"), "state": "open",
                          "html_url": "https://evil.example/pull/1", "head": { "ref": "x" } },
    });
    send(elsewhere, &secret).await;
    let (_, changes) = req(
        &w.app,
        &w.member,
        Method::GET,
        &format!("{C}/boards/{}/cards/{id}/changes", w.board),
        None,
    )
    .await;
    assert_eq!(
        changes["linked"].as_array().unwrap().len(),
        1,
        "links must point at the connected server"
    );

    let (board, owner_id) = (w.board, w.owner.id);
    w.app
        .state
        .dbs
        .tenant("company-a")
        .unwrap()
        .write(move |c| {
            c.execute("UPDATE boards SET restricted = 1 WHERE id = ?1", [board])?;
            Ok(c.execute(
                "INSERT INTO board_access (board_id, user_id) VALUES (?1, ?2)",
                [board, owner_id],
            )?)
        })
        .await
        .unwrap();
    let hidden = json!({
        "action": "opened",
        "pull_request": { "title": format!("More TZ-{number}"), "state": "open",
                          "html_url": "https://github.com/acme/shop/pull/6", "head": { "ref": "y" } },
    });
    send(hidden, &secret).await;
    let (_, changes) = req(
        &w.app,
        &w.owner,
        Method::GET,
        &format!("{C}/boards/{}/cards/{id}/changes", w.board),
        None,
    )
    .await;
    assert_eq!(
        changes["linked"].as_array().unwrap().len(),
        1,
        "no links on a board the connecting owner cannot see"
    );
}

#[tokio::test]
async fn chat_channel_webhooks_get_short_messages() {
    use std::sync::{Arc, Mutex};

    let w = world_with("TAZKO_WEBHOOKS_ALLOW_LOCAL=1\n").await;
    let got: Arc<Mutex<Vec<String>>> = Arc::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://127.0.0.1:{}/hook",
        listener.local_addr().unwrap().port()
    );
    let sink = got.clone();
    let app = axum::Router::new().route(
        "/hook",
        axum::routing::post(move |body: String| {
            let sink = sink.clone();
            async move {
                sink.lock().unwrap().push(body);
                "ok"
            }
        }),
    );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let w2 = world().await;
    let (s, v) = req(
        &w2.app,
        &w2.boss,
        Method::POST,
        &format!("{C}/webhooks"),
        Some(json!({ "url": "https://example.com/in", "events": ["card.created"], "format": "slack" })),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"].as_str().unwrap().contains("hooks.slack.com"));

    let (s, made) = req(
        &w.app,
        &w.boss,
        Method::POST,
        &format!("{C}/webhooks"),
        Some(json!({ "url": url, "events": ["card.created"], "format": "slack" })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{made}");
    assert_eq!(made["format"], "slack");
    let boss = w.boss.id;
    w.app
        .state
        .dbs
        .tenant("company-a")
        .unwrap()
        .write(move |c| {
            Ok(c.execute(
                "INSERT OR IGNORE INTO project_members (project_id, user_id, role) SELECT id, ?1, 'member' FROM projects",
                [boss],
            )?)
        })
        .await
        .unwrap();
    req(
        &w.app,
        &w.owner,
        Method::POST,
        &format!("{C}/boards/{}/cards", w.board),
        Some(json!({ "list_id": w.list, "title": "Ship <it>" })),
    )
    .await;
    let db = w.app.state.dbs.tenant("company-a").unwrap();
    tazko::webhooks::worker::enqueue(&w.app.state, "company-a", &db)
        .await
        .unwrap();
    tazko::webhooks::worker::deliver_due(&w.app.state, "company-a", &db, tazko::session::now())
        .await
        .unwrap();
    let bodies = got.lock().unwrap().clone();
    assert_eq!(bodies.len(), 1, "{bodies:?}");
    let msg: Value = serde_json::from_str(&bodies[0]).unwrap();
    let text = msg["text"].as_str().unwrap();
    assert!(text.contains("added <"), "{text}");
    assert!(text.contains("|Ship &lt;it&gt;>"), "{text}");
    assert_eq!(msg["unfurl_links"], false);
}
