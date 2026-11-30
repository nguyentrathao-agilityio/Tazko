mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use common::{TestApp, Who, body_text, call, person};
use serde_json::{Value, json};

const C: &str = "/api/v1/c/company-a";

async fn req(
    app: &TestApp,
    who: &Who,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let res = call(app, who, method, path, body).await;
    let status = res.status();
    (
        status,
        serde_json::from_str(&body_text(res).await).unwrap_or(Value::Null),
    )
}

struct World {
    app: TestApp,
    owner: Who,
    member: Who,
    board: i64,
    list: i64,
}

async fn world() -> World {
    let app = TestApp::new();
    let org = app.company("company-a", "active").await;
    let boss = person(&app, "boss@a.example").await;
    let owner = person(&app, "lead@a.example").await;
    let member = person(&app, "dev@a.example").await;
    app.member(org, boss.id, "owner").await;
    app.member(org, owner.id, "member").await;
    app.member(org, member.id, "member").await;
    let (_, p) = req(
        &app,
        &boss,
        Method::POST,
        &format!("{C}/projects"),
        Some(json!({ "name": "P", "owner_id": owner.id })),
    )
    .await;
    let project = p["id"].as_i64().unwrap();
    req(
        &app,
        &owner,
        Method::POST,
        &format!("{C}/projects/{project}/invites"),
        Some(json!({ "email": "dev@a.example", "role": "member" })),
    )
    .await;
    req(
        &app,
        &member,
        Method::GET,
        &format!("{C}/projects/{project}"),
        None,
    )
    .await;
    let (_, b) = req(
        &app,
        &owner,
        Method::POST,
        &format!("{C}/projects/{project}/boards"),
        Some(json!({ "name": "B" })),
    )
    .await;
    let board = b["id"].as_i64().unwrap();
    let (_, v) = req(
        &app,
        &owner,
        Method::GET,
        &format!("{C}/boards/{board}"),
        None,
    )
    .await;
    let list = v["lists"][0]["id"].as_i64().unwrap();
    req(
        &app,
        &owner,
        Method::POST,
        &format!("{C}/boards/{board}/labels"),
        Some(json!({ "name": "Bug", "color": 1 })),
    )
    .await;
    World {
        app,
        owner,
        member,
        board,
        list,
    }
}

async fn post_raw(app: &TestApp, url: &str, body: impl Into<Body>) -> (StatusCode, Value) {
    let path = url
        .split_once("/api/")
        .map(|(_, rest)| format!("/api/{rest}"))
        .unwrap();
    let res = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri(path)
                .header(header::CONTENT_TYPE, "application/json")
                .body(body.into())
                .unwrap(),
        )
        .await;
    let status = res.status();
    (
        status,
        serde_json::from_str(&body_text(res).await).unwrap_or(Value::Null),
    )
}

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
