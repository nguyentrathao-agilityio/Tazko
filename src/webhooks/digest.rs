use rusqlite::{Connection, params};
use serde_json::{Value, json};

use super::worker::owners;
use crate::db::{Database, DbResult};
use crate::session::now;
use crate::state::AppState;

pub const EVENT: &str = "board.digest";
const DAY: i64 = 86_400;
const SHOWN: usize = 20;
const COUNTED: i64 = 200;

pub fn last_slot(at: i64, hour: i64) -> i64 {
    let slot = at.div_euclid(DAY) * DAY + hour * 3600;
    if slot > at { slot - DAY } else { slot }
}

struct Due {
    id: i64,
    projects: Option<Vec<i64>>,
    owner: i64,
}

pub async fn send_due(state: &AppState, slug: &str, db: &Database) -> DbResult<usize> {
    let at = now();
    let waiting: bool = db
        .read(move |c| Ok(!due_hooks(c, at, None)?.is_empty()))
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

fn due_hooks(c: &Connection, at: i64, owners: Option<&[i64]>) -> rusqlite::Result<Vec<Due>> {
    let mut stmt = c.prepare(
        "SELECT id, events, projects, created_by, digest_hour, coalesce(digest_sent_at, created_at)
         FROM webhooks WHERE active = 1",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                super::parse_list::<String>(r.get(1)?).unwrap_or_default(),
                r.get::<_, i64>(4)?,
                r.get::<_, i64>(5)?,
                Due {
                    id: r.get(0)?,
                    projects: super::parse_list(r.get(2)?),
                    owner: r.get(3)?,
                },
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows
        .into_iter()
        .filter(|(events, hour, last, hook)| {
            events.iter().any(|e| e == EVENT)
                && *last < last_slot(at, *hour)
                && owners.is_none_or(|o| o.contains(&hook.owner))
        })
        .map(|(_, _, _, hook)| hook)
        .collect())
}

pub fn queue(c: &Connection, slug: &str, owners: &[i64], at: i64) -> rusqlite::Result<usize> {
    let hooks = due_hooks(c, at, Some(owners))?;
    if hooks.is_empty() {
        return Ok(0);
    }

    let since = at - DAY;
    let mut stmt = c.prepare(
        "SELECT b.id, b.name, p.id, p.name FROM boards b JOIN projects p ON p.id = b.project_id
         WHERE b.closed_at IS NULL AND p.deleted_at IS NULL AND p.archived_at IS NULL ORDER BY p.id, b.id",
    )?;
    let boards = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut made = 0;
    for hook in &hooks {
        for (board, board_name, project, project_name) in &boards {
            if hook.projects.as_ref().is_some_and(|p| !p.contains(project))
                || !crate::realtime::allowed(c, *board, hook.owner)?
            {
                continue;
            }

            let Some(body) = summary(c, *board, at, since)? else {
                continue;
            };
            let mut body = body;
            body["event"] = json!(EVENT);
            body["company"] = json!(slug);
            body["created_at"] = json!(at);
            body["actor"] = Value::Null;
            body["project"] = json!({ "id": project, "name": project_name });
            body["board"] = json!({ "id": board, "name": board_name });
            body["period"] = json!({ "from": since, "to": at });
            c.execute(
                "INSERT INTO webhook_deliveries (webhook_id, event, payload) VALUES (?1, ?2, ?3)",
                params![hook.id, EVENT, body.to_string()],
            )?;
            made += 1;
        }
        c.execute(
            "UPDATE webhooks SET digest_sent_at = ?2 WHERE id = ?1",
            params![hook.id, at],
        )?;
    }
    Ok(made)
}

fn section(c: &Connection, filter: &str, order: &str, args: &[i64]) -> rusqlite::Result<Value> {
    let mut stmt = c.prepare(&format!(
        "SELECT k.id, k.title, l.title, k.due_at FROM cards k JOIN lists l ON l.id = k.list_id
         WHERE k.board_id = ?1 AND k.is_template = 0 AND k.archived_at IS NULL AND l.archived_at IS NULL AND {filter}
         ORDER BY {order} LIMIT {COUNTED}"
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
    Ok(json!({
        "count": cards.len(),
        "cards": cards.into_iter().take(SHOWN).collect::<Vec<_>>(),
    }))
}

fn summary(c: &Connection, board: i64, at: i64, since: i64) -> rusqlite::Result<Option<Value>> {
    let body = json!({
        "due_soon": section(c, "k.done = 0 AND k.due_at >= ?2 AND k.due_at < ?2 + 86400", "k.due_at, k.id", &[board, at])?,
        "overdue": section(c, "k.done = 0 AND k.due_at < ?2", "k.due_at, k.id", &[board, at])?,
        "completed": section(
            c,
            "k.id IN (SELECT card_id FROM events WHERE board_id = ?1 AND created_at >= ?2
                      AND (type = 'card_repeated' OR (type IN ('card_done', 'card_updated') AND json_extract(payload, '$.done') = 1)))",
            "k.id",
            &[board, since],
        )?,
        "created": section(c, "k.created_at >= ?2", "k.id", &[board, since])?,
    });
    let empty = ["due_soon", "overdue", "completed", "created"]
        .iter()
        .all(|k| body[k]["count"] == 0);
    Ok((!empty).then_some(body))
}
