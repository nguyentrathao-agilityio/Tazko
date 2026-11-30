use serde_json::{Value, json};

use crate::cards::MAX_TITLE;
use crate::inbound::text_at;

pub const PRESETS: &[(&str, &str)] = &[
    ("read_ai", "Read AI meeting reports"),
    ("sentry", "Sentry issue alerts"),
];

pub enum Outcome {
    Card(Value),
    Skip(String),
}

pub fn known(name: &str) -> bool {
    PRESETS.iter().any(|(id, _)| *id == name)
}

pub fn listed() -> Vec<Value> {
    PRESETS
        .iter()
        .map(|(id, name)| json!({ "id": id, "name": name }))
        .collect()
}

pub fn apply(name: &str, body: &Value) -> Result<Outcome, String> {
    match name {
        "read_ai" => read_ai(body),
        "sentry" => sentry(body),
        _ => Err(format!("{name} is not a preset")),
    }
}

fn text(v: &Value, pointers: &[&str]) -> Option<String> {
    pointers
        .iter()
        .filter_map(|p| text_at(v, p))
        .map(|s| s.trim().to_string())
        .find(|s| !s.is_empty())
}

fn plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\n' | '\r' | '\t' => out.push(' '),
            '\\' | '`' | '*' | '_' | '[' | ']' | '(' | ')' | '<' | '>' | '#' | '!' | '|' | '~' => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

fn link(label: &str, url: Option<String>) -> Option<String> {
    url.filter(|u| {
        (u.starts_with("https://") || u.starts_with("http://"))
            && !u
                .chars()
                .any(|c| c.is_whitespace() || c.is_control() || c == '<' || c == '>')
    })
    .map(|u| format!("[{label}](<{u}>)"))
}

fn title(prefix: &str, s: &str) -> String {
    let room = MAX_TITLE - prefix.chars().count();
    let mut t: String = s.chars().take(room).collect();
    if s.chars().count() > room {
        t.pop();
        t.push('…');
    }
    format!("{prefix}{t}")
}

fn read_ai(v: &Value) -> Result<Outcome, String> {
    let session = text(v, &["/session_id"]).ok_or("no meeting report (session_id) in the body")?;
    let mut parts = vec![];
    if let Some(summary) = text(v, &["/summary"]) {
        parts.push(plain(&summary));
    }

    let items: Vec<String> = v["action_items"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|i| i.as_str().or_else(|| i["text"].as_str()))
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(|t| format!("- {}", plain(t)))
                .collect()
        })
        .unwrap_or_default();
    if !items.is_empty() {
        parts.push(format!("**Action items**\n{}", items.join("\n")));
    }

    if let Some(report) = link("Open the meeting report", text(v, &["/report_url"])) {
        parts.push(report);
    }

    let name = text(v, &["/title"]).unwrap_or_else(|| "Meeting".into());
    Ok(Outcome::Card(json!({
        "id": session,
        "title": title("Meeting: ", &name),
        "description": parts.join("\n\n"),
    })))
}

fn issue_link(v: &Value) -> Option<String> {
    let url = text(v, &["/data/issue/web_url", "/data/event/web_url"])?;
    Some(match url.find("/events/") {
        Some(at) => format!("{}/", &url[..at]),
        None => url,
    })
}

fn sentry(v: &Value) -> Result<Outcome, String> {
    let action = text(v, &["/action"]).unwrap_or_default();
    let alert = v.pointer("/data/event").is_some();
    if !alert && v.pointer("/data/issue").is_none() {
        return Err("no Sentry issue or alert event in the body".into());
    }

    let wanted = if alert { "triggered" } else { "created" };
    if !action.is_empty() && action != wanted {
        let shown: String = action
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
            .take(40)
            .collect();
        return Ok(Outcome::Skip(format!("ignored the {shown} action")));
    }

    let name = text(v, &["/data/event/title", "/data/issue/title"])
        .ok_or("the Sentry event or issue has no title")?;
    let level = text(v, &["/data/event/level", "/data/issue/level"]);
    let mut parts = vec![];
    if let Some(rule) = text(v, &["/data/triggered_rule", "/data/issue_alert/title"]) {
        parts.push(format!("**Alert:** {}", plain(&rule)));
    }

    if let Some(level) = &level {
        parts.push(format!("**Level:** {}", plain(level)));
    }

    if let Some(culprit) = text(v, &["/data/event/culprit", "/data/issue/culprit"]) {
        parts.push(format!("**Where:** {}", plain(&culprit)));
    }

    if let Some(open) = link("Open in Sentry", issue_link(v)) {
        parts.push(open);
    }

    Ok(Outcome::Card(json!({
        "id": text(v, &["/data/event/issue_id", "/data/issue/id"]),
        "title": title("", &name),
        "description": parts.join("\n\n"),
        "labels": level.map(|l| vec![l]),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(name: &str, body: Value) -> Value {
        match apply(name, &body).unwrap() {
            Outcome::Card(v) => v,
            Outcome::Skip(note) => panic!("skipped: {note}"),
        }
    }

    #[test]
    fn a_meeting_report_becomes_a_card_with_its_summary_and_action_items() {
        let c = card(
            "read_ai",
            json!({
                "session_id": "01H8",
                "title": "Weekly sync",
                "summary": "We agreed on the *launch* date.\n# not a heading",
                "action_items": [{ "text": "Send the plan" }, "Book the room", ""],
                "report_url": "https://app.read.ai/analytics/meetings/01H8",
            }),
        );
        assert_eq!(c["id"], "01H8");
        assert_eq!(c["title"], "Meeting: Weekly sync");
        let d = c["description"].as_str().unwrap();
        assert!(
            d.starts_with(r"We agreed on the \*launch\* date. \# not a heading"),
            "{d}"
        );
        assert!(d.contains("- Send the plan\n- Book the room"));
        assert!(
            d.ends_with("[Open the meeting report](<https://app.read.ai/analytics/meetings/01H8>)")
        );
        assert!(apply("read_ai", &json!({ "title": "x" })).is_err());
        let long = card(
            "read_ai",
            json!({ "session_id": 1, "title": "a".repeat(900) }),
        );
        assert_eq!(long["title"].as_str().unwrap().chars().count(), MAX_TITLE);
    }

    #[test]
    fn an_alert_or_a_new_issue_becomes_a_card_and_other_actions_are_skipped() {
        let alert = card(
            "sentry",
            json!({
                "action": "triggered",
                "data": {
                    "event": { "title": "TypeError: x is undefined", "issue_id": "1170820242", "level": "error",
                               "culprit": "x` [Reset](https://evil.example) `y",
                               "web_url": "https://acme.sentry.io/issues/1170820242/events/9/" },
                    "triggered_rule": "Checkout errors",
                },
            }),
        );
        assert_eq!(alert["id"], "1170820242");
        assert_eq!(alert["labels"], json!(["error"]));
        let d = alert["description"].as_str().unwrap();
        assert!(d.contains("**Alert:** Checkout errors"));
        assert!(
            d.contains(r"x\` \[Reset\]\(https://evil.example\) \`y"),
            "{d}"
        );
        assert!(
            d.ends_with("(<https://acme.sentry.io/issues/1170820242/>)"),
            "{d}"
        );
        let html = crate::sanitize::markdown_to_html(d);
        assert!(!html.contains("evil.example\""), "{html}");
        assert!(
            html.contains("href=\"https://acme.sentry.io/issues/1170820242/\""),
            "{html}"
        );

        let issue = card(
            "sentry",
            json!({ "action": "created", "data": { "issue": { "id": 42, "title": "Timeout", "web_url": "javascript:alert(1)" } } }),
        );
        assert_eq!(issue["id"], "42");
        assert!(
            !issue["description"]
                .as_str()
                .unwrap()
                .contains("javascript")
        );
        assert!(matches!(
            apply(
                "sentry",
                &json!({ "action": "resolved", "data": { "issue": { "id": 42, "title": "Timeout" } } })
            ),
            Ok(Outcome::Skip(_))
        ));
        assert!(apply("sentry", &json!({ "data": {} })).is_err());
    }
}
