mod common;

use axum::http::{Method, StatusCode};
use common::hooks::{C, post_raw, req, world};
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
