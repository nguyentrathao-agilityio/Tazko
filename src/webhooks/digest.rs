use std::collections::HashMap;
use std::collections::hash_map::Entry;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::worker::owners;
use crate::db::{Database, DbResult};
use crate::session::now;
use crate::state::AppState;

pub const EVENT: &str = "board.digest";
const DAY: i64 = 86_400;
const SHOWN: i64 = 20;
const COUNTED: i64 = 200;

const DUE: &str = "SELECT id, projects, created_by, coalesce(digest_sent_at, created_at) FROM webhooks
     WHERE active = 1 AND EXISTS (SELECT 1 FROM json_each(events) WHERE value = 'board.digest')
       AND coalesce(digest_sent_at, created_at) <
           ?1 - ?1 % 86400 + digest_hour * 3600 - CASE WHEN ?1 % 86400 < digest_hour * 3600 THEN 86400 ELSE 0 END";

struct Due {
    id: i64,
    projects: Option<Vec<i64>>,
    owner: i64,
    since: i64,
}

pub async fn send_due(state: &AppState, slug: &str, db: &Database) -> DbResult<usize> {
    let at = now();
    let waiting: bool = db
        .read(move |c| Ok(c.query_row(&format!("SELECT EXISTS ({DUE})"), [at], |r| r.get(0))?))
        .await?;
    if !waiting {
        return Ok(0);
    }

    let owners = owners(state, slug).await?;
    let slug = slug.to_string();
    db.write(move |c| {
        let tx = c.transaction()?;
        let made = queue(&tx, &slug, &owners, at)?;
        tx.commit()?;
        Ok(made)
    })
    .await
}

fn due_hooks(c: &Connection, at: i64) -> rusqlite::Result<Vec<Due>> {
    let mut stmt = c.prepare(DUE)?;
    stmt.query_map([at], |r| {
        Ok(Due {
            id: r.get(0)?,
            projects: super::parse_list(r.get(1)?),
            owner: r.get(2)?,
            since: r.get::<_, i64>(3)?.max(at - DAY),
        })
    })?
    .collect()
}

pub fn queue(c: &Connection, slug: &str, owners: &[i64], at: i64) -> rusqlite::Result<usize> {
    let hooks = due_hooks(c, at)?;
    if hooks.is_empty() {
        return Ok(0);
    }

    let mut stmt = c.prepare(
        "SELECT b.id, b.project_id FROM boards b JOIN projects p ON p.id = b.project_id
         WHERE b.closed_at IS NULL AND p.deleted_at IS NULL AND p.archived_at IS NULL ORDER BY p.id, b.id",
    )?;
    let boards = stmt
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    let mut summaries: HashMap<(i64, i64), Option<Value>> = HashMap::new();
    let mut made = 0;
    for hook in &hooks {
        if owners.contains(&hook.owner) {
            let before = last_event_before(c, hook.since)?;
            for &(board, project) in &boards {
                if !super::worker::sees(
                    c,
                    hook.projects.as_deref(),
                    hook.owner,
                    project,
                    Some(board),
                )? {
                    continue;
                }

                let found = match summaries.entry((board, hook.since)) {
                    Entry::Occupied(e) => e.get().clone(),
                    Entry::Vacant(v) => {
                        v.insert(summary(c, board, at, hook.since, before)?).clone()
                    }
                };
                let Some(sections) = found else {
                    continue;
                };
                let mut body =
                    super::worker::envelope(c, slug, EVENT, at, None, Some(project), Some(board))?;
                body["period"] = json!({ "from": hook.since, "to": at });
                if let (Value::Object(body), Value::Object(sections)) = (&mut body, sections) {
                    body.extend(sections);
                }
                c.execute(
                    "INSERT INTO webhook_deliveries (webhook_id, event, payload) VALUES (?1, ?2, ?3)",
                    params![hook.id, EVENT, body.to_string()],
                )?;
                made += 1;
            }
        }

        c.execute(
            "UPDATE webhooks SET digest_sent_at = ?2 WHERE id = ?1",
            params![hook.id, at],
        )?;
    }
    Ok(made)
}

fn last_event_before(c: &Connection, since: i64) -> rusqlite::Result<i64> {
    Ok(c.query_row(
        "SELECT id FROM events WHERE created_at < ?1 ORDER BY id DESC LIMIT 1",
        [since],
        |r| r.get(0),
    )
    .optional()?
    .unwrap_or(0))
}

fn section(c: &Connection, filter: &str, order: &str, args: &[i64]) -> rusqlite::Result<Value> {
    let from = format!(
        "FROM cards k JOIN lists l ON l.id = k.list_id
         WHERE k.board_id = ?1 AND k.is_template = 0 AND k.archived_at IS NULL AND l.archived_at IS NULL AND {filter}"
    );
    let count: i64 = c.query_row(
        &format!("SELECT count(*) FROM (SELECT 1 {from} LIMIT {COUNTED})"),
        rusqlite::params_from_iter(args),
        |r| r.get(0),
    )?;
    if count == 0 {
        return Ok(json!({ "count": 0, "cards": [] }));
    }

    let mut stmt = c.prepare(&format!(
        "SELECT k.id, k.title, l.title, k.due_at {from} ORDER BY {order} LIMIT {SHOWN}"
    ))?;
    let cards = stmt
        .query_map(rusqlite::params_from_iter(args), |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "title": r.get::<_, String>(1)?,
                "list": r.get::<_, String>(2)?,
                "due_at": r.get::<_, Option<i64>>(3)?,
            }))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json!({ "count": count, "cards": cards }))
}

fn summary(
    c: &Connection,
    board: i64,
    at: i64,
    since: i64,
    before: i64,
) -> rusqlite::Result<Option<Value>> {
    let body = json!({
        "due_soon": section(c, "k.done = 0 AND k.due_at >= ?2 AND k.due_at < ?2 + 86400", "k.due_at, k.id", &[board, at])?,
        "overdue": section(c, "k.done = 0 AND k.due_at < ?2", "k.due_at, k.id", &[board, at])?,
        "completed": section(
            c,
            "((k.done = 1 AND k.id IN (SELECT card_id FROM events WHERE board_id = ?1 AND id > ?2
                                         AND type IN ('card_done', 'card_updated') AND json_extract(payload, '$.done') = 1))
              OR k.id IN (SELECT card_id FROM events WHERE board_id = ?1 AND id > ?2 AND type = 'card_repeated'))",
            "k.id",
            &[board, before],
        )?,
        "created": section(c, "k.created_at >= ?2", "k.id", &[board, since])?,
    });
    let empty = ["due_soon", "overdue", "completed", "created"]
        .iter()
        .all(|k| body[k]["count"] == 0);
    Ok((!empty).then_some(body))
}
