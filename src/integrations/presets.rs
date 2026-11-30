use serde_json::{Value, json};

pub const PRESETS: &[(&str, &str)] = &[
    ("read_ai", "Read AI meeting reports"),
    ("sentry", "Sentry issue alerts"),
];

pub fn known(name: &str) -> bool {
    PRESETS.iter().any(|(id, _)| *id == name)
}

pub fn apply(name: &str, body: &Value) -> Result<Value, String> {
    match name {
        "read_ai" => Ok(read_ai(body)),
        "sentry" => sentry(body),
        _ => Err(format!("{name} is not a preset")),
    }
}

fn text<'a>(v: &'a Value, pointers: &[&str]) -> Option<&'a str> {
    pointers
        .iter()
        .filter_map(|p| v.pointer(p)?.as_str())
        .map(str::trim)
        .find(|s| !s.is_empty())
}

fn id(v: &Value, pointers: &[&str]) -> Option<String> {
    pointers.iter().find_map(|p| match v.pointer(p)? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    })
}

fn link(label: &str, url: Option<&str>) -> Option<String> {
    url.filter(|u| u.starts_with("https://") || u.starts_with("http://"))
        .map(|u| format!("[{label}]({u})"))
}

fn read_ai(v: &Value) -> Value {
    let title = text(v, &["/title"]).unwrap_or("Meeting");
    let mut parts = vec![];
    if let Some(summary) = text(v, &["/summary"]) {
        parts.push(summary.to_string());
    }

    let items: Vec<String> = v["action_items"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|i| i.as_str().or_else(|| i["text"].as_str()))
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(|t| format!("- {t}"))
                .collect()
        })
        .unwrap_or_default();
    if !items.is_empty() {
        parts.push(format!("**Action items**\n{}", items.join("\n")));
    }

    if let Some(report) = link("Open the meeting report", text(v, &["/report_url"])) {
        parts.push(report);
    }

    json!({
        "id": id(v, &["/session_id"]),
        "title": format!("Meeting: {title}"),
        "description": parts.join("\n\n"),
    })
}

fn sentry(v: &Value) -> Result<Value, String> {
    let title = text(v, &["/data/event/title", "/data/issue/title"])
        .ok_or("no Sentry issue or alert event in the body")?;
    let mut parts = vec![];
    if let Some(rule) = text(v, &["/data/issue_alert/title"]) {
        parts.push(format!("**Alert:** {rule}"));
    }

    if let Some(level) = text(v, &["/data/event/level", "/data/issue/level"]) {
        parts.push(format!("**Level:** {level}"));
    }

    if let Some(culprit) = text(v, &["/data/event/culprit", "/data/issue/culprit"]) {
        parts.push(format!("**Where:** `{culprit}`"));
    }

    if let Some(open) = link(
        "Open in Sentry",
        text(v, &["/data/event/web_url", "/data/issue/web_url"]),
    ) {
        parts.push(open);
    }

    Ok(json!({
        "id": id(v, &["/data/event/issue_id", "/data/issue/id"]),
        "title": title,
        "description": parts.join("\n\n"),
        "labels": text(v, &["/data/event/level", "/data/issue/level"]).map(|l| vec![l]),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_meeting_report_becomes_a_card_with_its_summary_and_action_items() {
        let card = apply(
            "read_ai",
            &json!({
                "session_id": "01H8",
                "title": "Weekly sync",
                "summary": "We agreed on the launch date.",
                "action_items": [{ "text": "Send the plan" }, "Book the room", ""],
                "report_url": "https://app.read.ai/analytics/meetings/01H8",
            }),
        )
        .unwrap();
        assert_eq!(card["id"], "01H8");
        assert_eq!(card["title"], "Meeting: Weekly sync");
        let d = card["description"].as_str().unwrap();
        assert!(d.starts_with("We agreed on the launch date."));
        assert!(d.contains("- Send the plan\n- Book the room"));
        assert!(
            d.ends_with("[Open the meeting report](https://app.read.ai/analytics/meetings/01H8)")
        );
    }

    #[test]
    fn an_alert_or_an_issue_becomes_a_card_with_level_and_link() {
        let alert = apply(
            "sentry",
            &json!({
                "action": "triggered",
                "data": {
                    "event": { "title": "TypeError: x is undefined", "issue_id": "1170820242", "level": "error",
                               "culprit": "checkout/pay", "web_url": "https://acme.sentry.io/issues/1170820242/events/9/" },
                    "issue_alert": { "title": "Checkout errors" },
                },
            }),
        )
        .unwrap();
        assert_eq!(alert["id"], "1170820242");
        assert_eq!(alert["title"], "TypeError: x is undefined");
        assert_eq!(alert["labels"], json!(["error"]));
        assert!(
            alert["description"]
                .as_str()
                .unwrap()
                .contains("**Alert:** Checkout errors")
        );

        let issue = apply(
            "sentry",
            &json!({ "action": "created", "data": { "issue": { "id": "42", "title": "Timeout", "web_url": "javascript:alert(1)" } } }),
        )
        .unwrap();
        assert_eq!(issue["id"], "42");
        assert!(
            !issue["description"]
                .as_str()
                .unwrap()
                .contains("javascript")
        );
        assert!(apply("sentry", &json!({ "data": {} })).is_err());
    }
}
