//! Only explicit client settings enable a one-shot moderation command.
use serde_json::{Value, json};

pub enum Moderation<'a> {
    Delete(&'a str),
    Timeout(&'a str, u64),
}

pub fn enabled(input: &Value, name: &str) -> bool {
    input["execution_host"] == "client" && input["config"][name] == "true"
}

pub fn parse<'a>(input: &'a Value, channel: &str) -> Option<Moderation<'a>> {
    let name = input["name"].as_str()?;
    if channel.is_empty() || input["channel_id"] != channel || !enabled(input, name) {
        return None;
    }
    let id = |key: &str, max| {
        input[key].as_str().filter(|v| {
            !v.is_empty()
                && v.len() <= max
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_:.".contains(&b))
        })
    };
    match name {
        "chat.delete" => Some(Moderation::Delete(id("message_id", 256)?)),
        "user.timeout" => {
            let duration = input["duration_seconds"].as_u64()?;
            (1..=1_209_600)
                .contains(&duration)
                .then_some(Moderation::Timeout(id("user_id", 128)?, duration))
        }
        _ => None,
    }
}

pub fn receipt(meta: &Value, status: u64, confirmed: bool) -> Value {
    let sent = if status == 0 || status >= 500 || (200..300).contains(&status) && !confirmed {
        Value::Null
    } else {
        json!(confirmed)
    };
    json!({"type":"delivery","request_id":meta["request_id"],"channel_id":meta["channel_id"],"sent":sent})
}
