use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use serde_json::{Value, json};

use super::{TestApp, Who, body_text, call, person};

pub const C: &str = "/api/v1/c/company-a";

pub async fn req(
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

pub struct World {
    pub app: TestApp,
    pub boss: Who,
    pub owner: Who,
    pub member: Who,
    pub board: i64,
    pub list: i64,
}

pub async fn world() -> World {
    world_with("").await
}

pub async fn world_with(env: &str) -> World {
    let app = TestApp::with_env(env);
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
        boss,
        owner,
        member,
        board,
        list,
    }
}

pub async fn post_raw(app: &TestApp, url: &str, body: impl Into<Body>) -> (StatusCode, Value) {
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
