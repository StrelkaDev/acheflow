//! Independent read-only provider for distributed discovery tests.
use serde_json::{Value, json};
#[derive(Default)]
pub struct Audience;
impl Audience {
    pub fn handle(&mut self, input: Value) -> Vec<Value> {
        if input["dependencies"]["project"].is_object() {
            return vec![];
        }
        match input["type"].as_str() {
            Some("start") => vec![
                json!({"type":"channel","channel":{"id":"channel","label":"Audience","capabilities":["chat.read","audience.read"]}}),
            ],
            Some("tick") => vec![
                json!({"type":"reward","platform":input["extension_id"],"channel_id":"channel","reward_id":"cheer","redemption_id":"once","occurred_at_ms":input["now_ms"]}),
                json!({"type":"audience","sample":{"channel_id":"channel","platform":input["extension_id"],"stream_id":"live","observed_at_ms":input["now_ms"],"concurrent":7,"offline":false,"unique":null}}),
            ],
            _ => vec![],
        }
    }
}
guest_sdk::export!(Audience);
