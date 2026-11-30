use serde_json::Value;

use super::slack;

pub const JSON: &str = "json";

pub fn validate(format: &str, url: &str, allow_local: bool) -> Result<(), String> {
    match format {
        JSON => Ok(()),
        slack::FORMAT => slack::check(url, allow_local),
        _ => Err("the format must be json or a chat channel".into()),
    }
}

pub fn is_chat(format: &str) -> bool {
    format != JSON
}

pub fn body(format: &str, base: &str, payload: &str) -> String {
    if format == slack::FORMAT {
        let v: Value = serde_json::from_str(payload).unwrap_or(Value::Null);
        slack::message(base, &v).to_string()
    } else {
        payload.to_string()
    }
}

pub fn shown_url(format: &str, url: &str) -> String {
    if format == slack::FORMAT {
        slack::masked(url)
    } else {
        url.to_string()
    }
}
