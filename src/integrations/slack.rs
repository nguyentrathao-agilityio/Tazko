use serde_json::{Value, json};

pub const FORMAT: &str = "slack";
pub const HOST: &str = "hooks.slack.com";
const SHOWN: usize = 5;
const CAP: u64 = 200;

pub fn allowed_url(url: &str) -> bool {
    url.strip_prefix("https://")
        .and_then(|rest| rest.split_once('/'))
        .is_some_and(|(host, path)| {
            host.eq_ignore_ascii_case(HOST) && path.starts_with("services/")
        })
}

fn local(url: &str) -> bool {
    ["http://127.0.0.1:", "http://localhost:", "http://[::1]:"]
        .iter()
        .any(|p| url.starts_with(p))
}

pub fn check(url: &str, allow_local: bool) -> Result<(), String> {
    if allowed_url(url) || (allow_local && local(url)) {
        Ok(())
    } else {
        Err("a Slack channel needs an incoming webhook address that starts with https://hooks.slack.com/services/".into())
    }
}

pub fn masked(url: &str) -> String {
    match url.strip_prefix("https://hooks.slack.com/services/") {
        Some(rest) => format!(
            "https://hooks.slack.com/services/{}/…",
            rest.split('/').next().unwrap_or("")
        ),
        None => url.to_string(),
    }
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '*' | '_' | '~' | '`' | '@' | ':' | '.' => {
                out.push(c);
                out.push('\u{200B}');
            }
            c => out.push(c),
        }
    }
    out
}

fn cut(s: &str, max: usize) -> String {
    let mut out: String = s.chars().take(max).collect();
    if s.chars().count() > max {
        out.push('…');
    }
    out
}

fn name(v: &Value) -> String {
    let n = v["name"].as_str().filter(|n| !n.trim().is_empty());
    let local = v["email"]
        .as_str()
        .and_then(|e| e.split('@').next())
        .filter(|l| !l.is_empty());
    escape(n.or(local).unwrap_or("Someone"))
}

fn link(url: &str, label: &str) -> String {
    format!(
        "<{}|{}>",
        url.replace(['<', '>', '|'], ""),
        escape(&cut(label, 150))
    )
}

fn board_url(base: &str, body: &Value) -> String {
    format!(
        "{base}/c/{}/b/{}",
        body["company"].as_str().unwrap_or(""),
        body["board"]["id"]
    )
}

fn card_url(base: &str, body: &Value, card: &Value) -> String {
    format!("{}/c/{}", board_url(base, body), card["id"])
}

fn section(base: &str, body: &Value, key: &str, label: &str) -> Option<String> {
    let count = body[key]["count"].as_u64().unwrap_or(0);
    if count == 0 {
        return None;
    }

    let capped = count >= CAP;
    let shown = if capped {
        format!("{count}+")
    } else {
        count.to_string()
    };
    let mut lines = vec![format!("*{label}: {shown}*")];
    for c in body[key]["cards"]
        .as_array()
        .into_iter()
        .flatten()
        .take(SHOWN)
    {
        lines.push(format!(
            "• {} _({})_",
            link(&card_url(base, body, c), c["title"].as_str().unwrap_or("")),
            escape(c["list"].as_str().unwrap_or(""))
        ));
    }

    if capped {
        lines.push("…and more".to_string());
    } else if count as usize > SHOWN {
        lines.push(format!("…and {} more", count as usize - SHOWN));
    }
    Some(lines.join("\n"))
}

pub fn message(base: &str, body: &Value) -> Value {
    let who = name(&body["actor"]);
    let board = escape(body["board"]["name"].as_str().unwrap_or(""));
    let card = &body["card"];
    let card_link = || {
        link(
            &card_url(base, body, card),
            card["title"].as_str().unwrap_or(""),
        )
    };
    let list = || escape(card["list"]["name"].as_str().unwrap_or(""));
    let text = match body["event"].as_str().unwrap_or("") {
        "ping" => "Test message from Tazko: this channel will get board updates.".to_string(),
        "card.created" => format!("*{who}* added {} to {} on {board}", card_link(), list()),
        "card.updated" => {
            let changed: Vec<&str> = body["changed"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            if changed.is_empty() {
                format!("*{who}* updated {} on {board}", card_link())
            } else {
                format!(
                    "*{who}* updated {} on {board} ({})",
                    card_link(),
                    escape(&changed.join(", "))
                )
            }
        }
        "card.moved" => format!(
            "*{who}* moved {} from {} to {} on {board}",
            card_link(),
            escape(body["from_list"]["name"].as_str().unwrap_or("another list")),
            list()
        ),
        "card.completed" => format!("*{who}* completed {} on {board}", card_link()),
        "card.archived" => format!("*{who}* archived {} on {board}", card_link()),
        "comment.created" => format!(
            "*{who}* commented on {}:\n>{}",
            card_link(),
            escape(&cut(body["comment"]["body"].as_str().unwrap_or(""), 300)).replace('\n', "\n>")
        ),
        "member.added" => format!(
            "*{who}* added {} to {}",
            name(&body["member"]),
            escape(body["project"]["name"].as_str().unwrap_or("a project"))
        ),
        "board.created" => format!(
            "*{who}* created the board {}",
            link(
                &board_url(base, body),
                body["board"]["name"].as_str().unwrap_or("")
            )
        ),
        "board.digest" => {
            let mut parts = vec![format!("*Daily summary · {board}*")];
            parts.extend(
                [
                    ("overdue", "Overdue"),
                    ("due_soon", "Due in the next 24 hours"),
                    ("completed", "Completed"),
                    ("created", "New"),
                ]
                .iter()
                .filter_map(|(key, label)| section(base, body, key, label)),
            );
            parts.join("\n\n")
        }
        other => format!("Tazko event {}", escape(other)),
    };
    json!({ "text": text, "unfurl_links": false, "unfurl_media": false, "link_names": false })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moved() -> Value {
        json!({
            "event": "card.moved", "company": "acme",
            "actor": { "id": 3, "name": "Mai <b>", "email": "mai@example.com" },
            "project": { "id": 1, "name": "Web" }, "board": { "id": 2, "name": "Sprint & co" },
            "card": { "id": 41, "title": "Ship <the> beta", "list": { "id": 7, "name": "Doing" } },
            "from_list": { "id": 6, "name": "To do" },
        })
    }

    #[test]
    fn events_become_short_channel_messages_with_escaped_text() {
        let m = message("https://tazko.example", &moved());
        assert_eq!(
            m["text"],
            "*Mai &lt;b&gt;* moved <https://tazko.example/c/acme/b/2/c/41|Ship &lt;the&gt; beta> from To do to Doing on Sprint &amp; co"
        );
        assert_eq!(m["unfurl_links"], false);
        assert_eq!(m["link_names"], false);
    }

    #[test]
    fn names_never_show_emails_or_formatting() {
        let v = json!({ "name": "", "email": "jane.doe@client.example" });
        assert_eq!(name(&v), "jane.\u{200B}doe");
        let e = escape("*bold* <!channel> @here");
        assert!(e.contains("&lt;!channel&gt;"));
        assert!(!e.contains("*b") && !e.contains("@h"));
        assert_eq!(
            masked("https://hooks.slack.com/services/T0/B0/xyz"),
            "https://hooks.slack.com/services/T0/…"
        );
    }

    #[test]
    fn a_daily_summary_lists_a_few_cards_per_section() {
        let cards: Vec<Value> = (1..=7)
            .map(|i| json!({ "id": i, "title": format!("Card {i}"), "list": "Doing", "due_at": null }))
            .collect();
        let body = json!({
            "event": "board.digest", "company": "acme", "board": { "id": 2, "name": "Sprint" },
            "overdue": { "count": 7, "cards": cards }, "due_soon": { "count": 0, "cards": [] },
            "completed": { "count": 0, "cards": [] }, "created": { "count": 0, "cards": [] },
        });
        let text = message("https://t.example", &body)["text"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(text.starts_with("*Daily summary · Sprint*\n\n*Overdue: 7*"));
        assert!(text.contains("<https://t.example/c/acme/b/2/c/5|Card 5>"));
        assert!(!text.contains("Card 6"));
        assert!(text.ends_with("…and 2 more"));
        assert!(!text.contains("Due in the next"));
        let mut big = body.clone();
        big["overdue"]["count"] = json!(200);
        let text = message("https://t.example", &big)["text"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(text.contains("*Overdue: 200+*") && text.ends_with("…and more"));
    }

    #[test]
    fn only_channel_webhook_addresses_are_accepted() {
        assert!(allowed_url("https://hooks.slack.com/services/T0/B0/xyz"));
        assert!(!allowed_url(
            "https://hooks.slack.com.evil.example/services/x"
        ));
        assert!(!allowed_url("https://example.com/services/x"));
        assert!(!allowed_url("http://hooks.slack.com/services/x"));
        assert!(check("http://127.0.0.1:9/hook", true).is_ok());
        assert!(check("https://example.com/in", true).is_err());
    }
}
