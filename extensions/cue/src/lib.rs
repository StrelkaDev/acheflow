use serde_json::{Value, json};
#[derive(Default)]
pub struct Cue;
impl Cue {
    pub fn handle(&mut self, input: Value) -> Vec<Value> {
        match input["type"].as_str() {
            Some("start") => vec![
                json!({"type":"channel","channel":{"id":"pulse","capabilities":["interaction.trigger"]}}),
            ],
            Some("command")
                if input["name"] == "interaction.trigger"
                    && input["interaction_id"] == "pulse"
                    && input["channel_id"] == "pulse" =>
            {
                vec![
                    json!({"type":"device_action","request_id":input["request_id"],"name":"pulse","args":{"count":1}}),
                ]
            }
            _ => vec![],
        }
    }
}
guest_sdk::export!(Cue);
