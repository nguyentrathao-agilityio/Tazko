use axum::Router;
use axum::http::HeaderMap;
use axum::response::Json;
use axum::routing::post;
use rusqlite::types::Value as Sql;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::api::COMPANY_PREFIX;
use crate::boards::Board;
use crate::cards::{card_in_board, end_of_list, open_list};
use crate::error::{ApiError, bad};
use crate::events::{self, At};
use crate::projects::Act;
use crate::session::now;
use crate::tenant::Company;

pub const KEEP: i64 = 50;
pub const WINDOW_SECS: i64 = 24 * 3600;

pub const FIELDS: &[&str] = &[
    "title",
    "description",
    "description_text",
    "start_at",
    "due_at",
    "done",
    "recurrence",
    "cover",
    "cover_attachment",
];

const CHANGED: &str = "the card changed since, so nothing was undone";

pub fn routes() -> axum::Router<crate::state::AppState> {
    Router::new().route(&format!("{COMPANY_PREFIX}/undo"), post(undo))
}

fn reverses(kind: &str, earlier: &Value, now_after: &Value) -> bool {
    match kind {
        "move" => earlier["list"] == now_after["list"],
        "archive" => earlier["archived"] == now_after["archived"],
        _ => earlier == now_after,
    }
}

pub fn remember(
    c: &Connection,
    user: i64,
    board: i64,
    card: i64,
    kind: &str,
    before: Value,
    after: Value,
) -> rusqlite::Result<()> {
    let last: Option<(i64, String, String)> = c
        .query_row(
            "SELECT id, before, after FROM undo_steps
             WHERE user_id = ?1 AND card_id = ?2 AND kind = ?3 AND undone_at IS NULL
               AND id = (SELECT max(id) FROM undo_steps WHERE user_id = ?1 AND undone_at IS NULL)",
            params![user, card, kind],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    if let Some((id, earlier_before, earlier_after)) = last {
        let earlier_before: Value = serde_json::from_str(&earlier_before).unwrap_or(Value::Null);
        let earlier_after: Value = serde_json::from_str(&earlier_after).unwrap_or(Value::Null);
        if reverses(kind, &earlier_before, &after) && reverses(kind, &earlier_after, &before) {
            c.execute(
                "UPDATE undo_steps SET undone_at = ?2 WHERE id = ?1",
                params![id, now()],
            )?;
            return Ok(());
        }
    }

    c.execute(
        "INSERT INTO undo_steps (user_id, board_id, card_id, kind, before, after) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![user, board, card, kind, before.to_string(), after.to_string()],
    )?;
    c.execute(
        "DELETE FROM undo_steps WHERE user_id = ?1 AND id NOT IN
         (SELECT id FROM undo_steps WHERE user_id = ?1 ORDER BY id DESC LIMIT ?2)",
        params![user, KEEP],
    )?;
    Ok(())
}

pub fn column_values(c: &Connection, card: i64, columns: &[&str]) -> rusqlite::Result<Value> {
    let mut out = Map::new();
    for col in FIELDS.iter().filter(|col| columns.contains(col)) {
        let v: Sql = c.query_row(
            &format!("SELECT {col} FROM cards WHERE id = ?1"),
            [card],
            |r| r.get(0),
        )?;
        let json = match v {
            Sql::Integer(i) => json!(i),
            Sql::Real(f) => json!(f),
            Sql::Text(s) => json!(s),
            Sql::Null | Sql::Blob(_) => Value::Null,
        };
        out.insert((*col).to_string(), json);
    }
    Ok(Value::Object(out))
}

struct Step {
    board: i64,
    card: i64,
    kind: String,
    before: Value,
    after: Value,
}

#[derive(Deserialize, Default)]
struct Scope {
    board: Option<i64>,
}

async fn undo(
    company: Company,
    headers: HeaderMap,
    body: Option<Json<Scope>>,
) -> Result<Json<Value>, ApiError> {
    crate::auth::check_csrf(&company.user, &headers)?;
    let user = company.user.0.user_id;
    let only = body.map(|Json(s)| s).unwrap_or_default().board;
    let step = company
        .db
        .write(move |c| {
            let tx = c.transaction()?;
            let found = tx
                .query_row(
                    "SELECT id, board_id, card_id, kind, before, after FROM undo_steps
                     WHERE user_id = ?1 AND undone_at IS NULL AND created_at > ?2 AND (?3 IS NULL OR board_id = ?3)
                     ORDER BY id DESC LIMIT 1",
                    params![user, now() - WINDOW_SECS, only],
                    |r| {
                        let parse = |s: String| serde_json::from_str(&s).unwrap_or(Value::Null);
                        Ok((
                            r.get::<_, i64>(0)?,
                            Step {
                                board: r.get(1)?,
                                card: r.get(2)?,
                                kind: r.get(3)?,
                                before: parse(r.get(4)?),
                                after: parse(r.get(5)?),
                            },
                        ))
                    },
                )
                .optional()?;
            let Some((id, step)) = found else {
                return Ok(None);
            };
            tx.execute(
                "UPDATE undo_steps SET undone_at = ?2 WHERE id = ?1",
                params![id, now()],
            )?;
            tx.commit()?;
            Ok(Some(step))
        })
        .await?
        .ok_or_else(|| bad("there is nothing to undo"))?;
    let board = Board::load(company, step.board).await?;
    let by = board.writing(&headers, Act::Edit)?;
    let (id, pid) = (board.id, board.project.id);
    let done = board
        .project
        .db()
        .write(move |c| {
            let tx = c.transaction()?;
            let result = apply(&tx, by, pid, id, &step)?;
            if result.is_ok() {
                tx.commit()?;
            }
            Ok(result)
        })
        .await??;
    Ok(Json(done))
}

fn free_position(
    tx: &Connection,
    list: i64,
    card: i64,
    wanted: Option<&str>,
) -> rusqlite::Result<String> {
    if let Some(p) = wanted {
        let taken: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM cards WHERE list_id = ?1 AND position = ?2 AND id != ?3 AND archived_at IS NULL)",
            params![list, p, card],
            |r| r.get(0),
        )?;
        if !taken {
            return Ok(p.to_string());
        }
    }
    end_of_list(tx, list)
}

fn apply(
    tx: &Connection,
    by: i64,
    pid: i64,
    id: i64,
    step: &Step,
) -> rusqlite::Result<Result<Value, ApiError>> {
    let at = At::card(pid, id, step.card);
    let archived = card_in_board(tx, id, step.card, true)?;
    let open = card_in_board(tx, id, step.card, false)?;
    let Some(title) = archived.as_ref().or(open.as_ref()).map(|r| r.title.clone()) else {
        return Ok(Err(bad("that card no longer exists")));
    };
    let (b, a) = (&step.before, &step.after);
    match step.kind.as_str() {
        "move" => {
            let Some(row) = open else {
                return Ok(Err(bad(CHANGED)));
            };
            if Some(row.list) != a["list"].as_i64() {
                return Ok(Err(bad(CHANGED)));
            }

            let list = b["list"].as_i64().unwrap_or_default();
            if !open_list(tx, id, list)? {
                return Ok(Err(bad("the list it came from is gone")));
            }

            let pos = free_position(tx, list, step.card, b["position"].as_str())?;
            tx.execute(
                "UPDATE cards SET list_id = ?2, position = ?3, updated_at = ?4 WHERE id = ?1",
                params![step.card, list, pos, now()],
            )?;
            events::record(
                tx,
                by,
                "card_moved",
                at,
                json!({ "from_list": row.list, "to_list": list, "undo": true }),
            )?;
        }
        "archive" => {
            if a["archived"].as_bool() != Some(archived.is_some()) {
                return Ok(Err(bad(CHANGED)));
            }

            if b["archived"].as_bool() == Some(true) {
                tx.execute(
                    "UPDATE cards SET archived_at = ?2 WHERE id = ?1",
                    params![step.card, now()],
                )?;
                events::record(
                    tx,
                    by,
                    "card_archived",
                    at,
                    json!({ "title": title, "undo": true }),
                )?;
            } else {
                let back = b["list"]
                    .as_i64()
                    .filter(|l| open_list(tx, id, *l).unwrap_or(false));
                let Some(list) = back else {
                    return Ok(Err(bad("the list it came from is gone")));
                };
                let pos = free_position(tx, list, step.card, b["position"].as_str())?;
                tx.execute(
                    "UPDATE cards SET archived_at = NULL, list_id = ?2, position = ?3 WHERE id = ?1",
                    params![step.card, list, pos],
                )?;
                events::record(
                    tx,
                    by,
                    "card_restored",
                    at,
                    json!({ "title": title, "undo": true }),
                )?;
            }
        }
        "fields" => {
            if open.is_none() {
                return Ok(Err(bad("that card is archived; restore it first")));
            }

            let Some(fields) = b.as_object() else {
                return Ok(Err(bad("that change cannot be undone")));
            };
            let columns: Vec<&str> = fields.keys().map(String::as_str).collect();
            if column_values(tx, step.card, &columns)? != *a {
                return Ok(Err(bad(CHANGED)));
            }

            let mut changed = Map::new();
            for (col, v) in fields
                .iter()
                .filter(|(col, _)| FIELDS.contains(&col.as_str()))
            {
                let mut value = match v {
                    Value::Bool(x) => Sql::Integer(*x as i64),
                    Value::Number(n) => n.as_i64().map_or(Sql::Null, Sql::Integer),
                    Value::String(s) => Sql::Text(s.clone()),
                    _ => Sql::Null,
                };
                if col == "cover_attachment"
                    && let Sql::Integer(att) = value
                    && !tx.query_row(
                        "SELECT EXISTS (SELECT 1 FROM attachments WHERE id = ?1 AND card_id = ?2)",
                        params![att, step.card],
                        |r| r.get::<_, bool>(0),
                    )?
                {
                    value = Sql::Null;
                }
                tx.execute(
                    &format!("UPDATE cards SET {col} = ?2, updated_at = ?3 WHERE id = ?1"),
                    params![step.card, value, now()],
                )?;
                if col != "description_text" && col != "cover_attachment" {
                    let shown = if col == "description" {
                        json!(true)
                    } else {
                        v.clone()
                    };
                    changed.insert(col.clone(), shown);
                }
            }
            changed.insert("undo".into(), json!(true));
            events::record(tx, by, "card_updated", at, Value::Object(changed))?;
        }
        "label" | "member" => {
            let target = b["id"].as_i64().unwrap_or_default();
            let on = b["on"].as_bool().unwrap_or(false);
            let (table, column, added, removed, key) = if step.kind == "label" {
                (
                    "card_labels",
                    "label_id",
                    "label_added",
                    "label_removed",
                    "label",
                )
            } else {
                (
                    "card_members",
                    "user_id",
                    "member_assigned",
                    "member_unassigned",
                    "user",
                )
            };
            let present: bool = tx.query_row(
                &format!(
                    "SELECT EXISTS (SELECT 1 FROM {table} WHERE card_id = ?1 AND {column} = ?2)"
                ),
                params![step.card, target],
                |r| r.get(0),
            )?;
            if present == on {
                return Ok(Err(bad(CHANGED)));
            }

            if on {
                let allowed = if step.kind == "label" {
                    crate::cards::detail::label_on_board(tx, id, target)?
                } else {
                    crate::cards::detail::can_be_assigned(tx, id, target)?
                };
                if !allowed {
                    return Ok(Err(bad("that label or person is no longer on this board")));
                }

                tx.execute(
                    &format!("INSERT INTO {table} (card_id, {column}) VALUES (?1, ?2)"),
                    params![step.card, target],
                )?;
            } else {
                tx.execute(
                    &format!("DELETE FROM {table} WHERE card_id = ?1 AND {column} = ?2"),
                    params![step.card, target],
                )?;
            }
            let kind = if on { added } else { removed };
            events::record(tx, by, kind, at, json!({ key: target, "undo": true }))?;
        }
        _ => return Ok(Err(bad("that change cannot be undone"))),
    }
    Ok(Ok(
        json!({ "kind": step.kind, "card": step.card, "board": id, "title": title }),
    ))
}
