use axum::Router;
use axum::http::HeaderMap;
use axum::response::Json;
use axum::routing::post;
use rusqlite::types::Value as Sql;
use rusqlite::{Connection, OptionalExtension, params};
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

pub fn routes() -> axum::Router<crate::state::AppState> {
    Router::new().route(&format!("{COMPANY_PREFIX}/undo"), post(undo))
}

pub fn remember(
    c: &Connection,
    user: i64,
    board: i64,
    card: i64,
    kind: &str,
    before: Value,
) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO undo_steps (user_id, board_id, card_id, kind, before) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![user, board, card, kind, before.to_string()],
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
    for col in columns.iter().filter(|col| FIELDS.contains(col)) {
        let v: Sql = c.query_row(
            &format!("SELECT {col} FROM cards WHERE id = ?1"),
            [card],
            |r| r.get(0),
        )?;
        let json = match v {
            Sql::Null => Value::Null,
            Sql::Integer(i) => json!(i),
            Sql::Real(f) => json!(f),
            Sql::Text(s) => json!(s),
            Sql::Blob(_) => Value::Null,
        };
        out.insert((*col).to_string(), json);
    }
    Ok(Value::Object(out))
}

struct Step {
    id: i64,
    board: i64,
    card: i64,
    kind: String,
    before: Value,
}

async fn undo(company: Company, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    let user = company.user.0.user_id;
    let step = company
        .db
        .read(move |c| {
            Ok(c.query_row(
                "SELECT id, board_id, card_id, kind, before FROM undo_steps
                 WHERE user_id = ?1 AND undone_at IS NULL AND created_at > ?2 ORDER BY id DESC LIMIT 1",
                params![user, now() - WINDOW_SECS],
                |r| {
                    Ok(Step {
                        id: r.get(0)?,
                        board: r.get(1)?,
                        card: r.get(2)?,
                        kind: r.get(3)?,
                        before: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or(Value::Null),
                    })
                },
            )
            .optional()?)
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
            let claimed = tx.execute(
                "UPDATE undo_steps SET undone_at = ?2 WHERE id = ?1 AND undone_at IS NULL",
                params![step.id, now()],
            )?;
            if claimed == 0 {
                return Ok(Err(bad("that change was already undone")));
            }

            let result = apply(&tx, by, pid, id, &step)?;
            tx.commit()?;
            Ok(result)
        })
        .await??;
    Ok(Json(done))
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
    let b = &step.before;
    match step.kind.as_str() {
        "move" => {
            let Some(row) = open else {
                return Ok(Err(bad("that card is archived; restore it first")));
            };
            let list = b["list"].as_i64().unwrap_or_default();
            if !open_list(tx, id, list)? {
                return Ok(Err(bad("the list it came from is gone")));
            }

            let pos = b["position"]
                .as_str()
                .map(str::to_string)
                .unwrap_or(end_of_list(tx, list)?);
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
                let pos = b["position"]
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or(end_of_list(tx, list)?);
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
            let Some(fields) = b.as_object() else {
                return Ok(Err(bad("that change cannot be undone")));
            };
            let mut changed = Map::new();
            for (col, v) in fields
                .iter()
                .filter(|(col, _)| FIELDS.contains(&col.as_str()))
            {
                let value = match v {
                    Value::Null => Sql::Null,
                    Value::Bool(x) => Sql::Integer(*x as i64),
                    Value::Number(n) => n.as_i64().map_or(Sql::Null, Sql::Integer),
                    Value::String(s) => Sql::Text(s.clone()),
                    _ => continue,
                };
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
            let (table, column) = if step.kind == "label" {
                ("card_labels", "label_id")
            } else {
                ("card_members", "user_id")
            };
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
        &format!("INSERT INTO {table} (card_id, {column}) VALUES (?1, ?2) ON CONFLICT DO NOTHING"),
        params![step.card, target],
    )?;
            } else {
                tx.execute(
                    &format!("DELETE FROM {table} WHERE card_id = ?1 AND {column} = ?2"),
                    params![step.card, target],
                )?;
            }
            let kind = match (step.kind.as_str(), on) {
                ("label", true) => "label_added",
                ("label", false) => "label_removed",
                (_, true) => "member_assigned",
                _ => "member_unassigned",
            };
            let key = if step.kind == "label" {
                "label"
            } else {
                "user"
            };
            events::record(tx, by, kind, at, json!({ key: target, "undo": true }))?;
        }
        _ => return Ok(Err(bad("that change cannot be undone"))),
    }
    Ok(Ok(
        json!({ "kind": step.kind, "card": step.card, "board": id, "title": title }),
    ))
}
