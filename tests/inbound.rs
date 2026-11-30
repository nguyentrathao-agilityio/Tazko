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
async fn an_incoming_webhook_creates_then_updates_a_card_by_its_external_id() {
    let w = world().await;
    let base = format!("{C}/boards/{}/inbound", w.board);
    let (s, _) = req(
        &w.app,
        &w.member,
        Method::POST,
        &base,
        Some(json!({ "name": "Alerts", "list_id": w.list })),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "only project owners add webhooks");
    let (s, _) = req(&w.app, &w.member, Method::GET, &base, None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);

    let (s, hook) = req(
        &w.app,
        &w.owner,
        Method::POST,
        &base,
        Some(json!({ "name": "Alerts", "list_id": w.list })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{hook}");
    let url = hook["url"].as_str().unwrap().to_string();
    let id = hook["id"].as_i64().unwrap();
    assert!(url.contains("/api/v1/in/company-a/"), "{url}");

    let event = json!({ "id": "E-1", "title": "Checkout fails", "description": "**Steps**\nopen cart", "labels": ["bug", "nope"], "due": "2030-01-02" });
    let (s, made) = post_raw(&w.app, &url, event.to_string()).await;
    assert_eq!(s, StatusCode::CREATED, "{made}");
    assert_eq!(made["note"], "labels not on the board: nope");
    let card = made["card"].as_i64().unwrap();
    let (_, c) = req(
        &w.app,
        &w.member,
        Method::GET,
        &format!("{C}/boards/{}/cards/{card}", w.board),
        None,
    )
    .await;
    assert_eq!(c["title"], "Checkout fails");
    assert!(
        c["description"]
            .as_str()
            .unwrap()
            .contains("<strong>Steps</strong>"),
        "{c}"
    );
    assert_eq!(c["labels"].as_array().unwrap().len(), 1);
    assert_eq!(c["due_at"], 1_893_585_600);

    let (s, again) = post_raw(
        &w.app,
        &url,
        json!({ "id": "E-1", "title": "Checkout fails again" }).to_string(),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{again}");
    assert_eq!(
        again["card"], card,
        "the same external id updates the same card"
    );
    let kinds: Vec<String> = w
        .app
        .state
        .dbs
        .tenant("company-a")
        .unwrap()
        .read(move |c| {
            let mut s = c.prepare("SELECT type FROM events WHERE card_id = ?1 ORDER BY id")?;
            Ok(s.query_map([card], |r| r.get(0))?
                .collect::<Result<_, _>>()?)
        })
        .await
        .unwrap();
    assert_eq!(kinds, vec!["card_created", "label_added", "card_renamed"]);

    let (s, _) = post_raw(&w.app, &url, "not json").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, v) = post_raw(&w.app, &url, json!({ "summary": "no title" }).to_string()).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    let (s, _) = post_raw(&w.app, &url, vec![b' '; 70 * 1024]).await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE);
    let (s, v) = post_raw(
        &w.app,
        &url,
        json!({ "title": "x", "id": "e".repeat(201) }).to_string(),
    )
    .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{v}");

    let (_, log) = req(
        &w.app,
        &w.owner,
        Method::GET,
        &format!("{base}/{id}/deliveries"),
        None,
    )
    .await;
    let statuses: Vec<i64> = log["deliveries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["status"].as_i64().unwrap())
        .collect();
    assert_eq!(statuses, vec![422, 422, 400, 200, 201]);

    let (s, rotated) = req(
        &w.app,
        &w.owner,
        Method::POST,
        &format!("{base}/{id}/secret"),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = post_raw(&w.app, &url, json!({ "title": "old address" }).to_string()).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "the old address stops working");
    let fresh = rotated["url"].as_str().unwrap().to_string();
    let (s, _) = post_raw(
        &w.app,
        &fresh,
        json!({ "title": "new address" }).to_string(),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);

    let (s, _) = req(
        &w.app,
        &w.owner,
        Method::DELETE,
        &format!("{base}/{id}"),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = post_raw(
        &w.app,
        &fresh,
        json!({ "title": "after revoke" }).to_string(),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    let audit: Vec<String> = w
        .app
        .sql(|c| {
            let mut s = c.prepare(
                "SELECT action FROM audit_log WHERE action LIKE 'inbound_hook_%' ORDER BY id",
            )?;
            s.query_map([], |r| r.get(0))?.collect()
        })
        .await;
    assert_eq!(
        audit,
        vec![
            "inbound_hook_created",
            "inbound_hook_rotated",
            "inbound_hook_revoked"
        ]
    );
}

#[tokio::test]
async fn incoming_webhooks_follow_their_mapping_and_are_rate_limited() {
    let w = world().await;
    let base = format!("{C}/boards/{}/inbound", w.board);
    let (s, v) = req(
        &w.app,
        &w.owner,
        Method::POST,
        &base,
        Some(json!({ "name": "Bad", "list_id": w.list, "mapping": { "title": "title" } })),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (_, hook) = req(
        &w.app,
        &w.owner,
        Method::POST,
        &base,
        Some(json!({ "name": "Mapped", "list_id": w.list, "mapping": { "title": "/event/summary", "external_id": "/event/key", "labels": "/tags" } })),
    )
    .await;
    let url = hook["url"].as_str().unwrap().to_string();
    let (s, made) = post_raw(
        &w.app,
        &url,
        json!({ "event": { "summary": "Disk full", "key": 7 }, "tags": "Bug, other" }).to_string(),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{made}");

    let mut limited = false;
    for i in 0..tazko::inbound::PER_MINUTE + 1 {
        let (s, _) = post_raw(
            &w.app,
            &url,
            json!({ "event": { "summary": format!("n{i}") } }).to_string(),
        )
        .await;
        if s == StatusCode::TOO_MANY_REQUESTS {
            limited = true;
            break;
        }
    }
    assert!(limited, "a webhook is limited per minute");
    let owner = w.owner.id;
    let board = w.board;
    w.app
        .state
        .dbs
        .tenant("company-a")
        .unwrap()
        .write(move |c| Ok(c.execute("UPDATE boards SET restricted = 1 WHERE id = ?1", [board])?))
        .await
        .unwrap();
    let (s, _) = post_raw(&w.app, &url, json!({ "title": "x" }).to_string()).await;
    assert_eq!(
        s,
        StatusCode::NOT_FOUND,
        "a webhook stops when its maker cannot see the restricted board"
    );
    w.app
        .state
        .dbs
        .tenant("company-a")
        .unwrap()
        .write(move |c| {
            Ok(c.execute(
                "UPDATE project_members SET role = 'member' WHERE user_id = ?1",
                [owner],
            )?)
        })
        .await
        .unwrap();
    let (s, _) = post_raw(&w.app, &url, json!({ "title": "x" }).to_string()).await;
    assert_eq!(
        s,
        StatusCode::NOT_FOUND,
        "a webhook stops when its maker no longer owns the project"
    );
    let wrong = url[..url.len() - 1].to_string() + "0";
    let (s, _) = post_raw(&w.app, &wrong, json!({ "title": "x" }).to_string()).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[test]
fn due_dates_accept_dates_and_iso_times() {
    let m = tazko::inbound::Mapping::default();
    let due =
        |d: Value| tazko::inbound::read(&json!({ "title": "t", "due": d }), &m).map(|i| i.due);
    assert_eq!(due(json!("2030-01-02")), Ok(Some(1_893_585_600)));
    assert_eq!(due(json!("2030-01-02T12:00:00Z")), Ok(Some(1_893_585_600)));
    assert_eq!(
        due(json!("2030-01-02T19:00:00+07:00")),
        Ok(Some(1_893_585_600))
    );
    assert_eq!(
        due(json!("2030-01-02T12:00:00.250Z")),
        Ok(Some(1_893_585_600))
    );
    assert!(due(json!("2030-02-31")).is_err());
    assert_eq!(due(json!("2028-02-29")).map(|d| d.is_some()), Ok(true));
    assert!(due(json!("2030-01-02T25:00:00Z")).is_err());
    assert_eq!(due(json!("2030-01-02T12:00Z")), Ok(Some(1_893_585_600)));
    assert_eq!(
        due(json!("2030-01-02T19:00+07:00")),
        Ok(Some(1_893_585_600))
    );
    assert_eq!(due(json!("1980112012")), Ok(Some(1_980_112_012)));
    assert_eq!(due(json!("")), Ok(None));
}
