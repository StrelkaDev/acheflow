use serde_json::{Value, json};

#[derive(Default)]
pub struct Counter;

impl Counter {
    pub fn handle(&mut self, input: Value) -> Vec<Value> {
        let project = &input["project"];
        let Some(title) = project["settings"]["title"].as_str() else {
            return vec![];
        };
        let count = project["data"]["count"].to_string();
        vec![json!({
            "type": "panel",
            "panel": {
                "extension_id": input["extension_id"],
                "title": title,
                "widgets": [{"type":"metric", "label":"Actions", "value":count}]
            }
        })]
    }
}

guest_sdk::export!(Counter);
