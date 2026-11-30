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
