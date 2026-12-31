//! Real WASM contract fixture, installed only by host tests under arbitrary IDs.
use serde_json::{Value, json};
#[derive(Default)]
pub struct Fixture {
    poll: Option<(u64, usize)>,
    events: u64,
    direct: Option<(String, String)>,
}
impl Fixture {
    pub fn handle(&mut self, input: Value) -> Vec<Value> {
        let origin = input["extension_id"].as_str().unwrap_or("fixture");
        match input["type"].as_str() {
            Some("service") => {
                return vec![
                    json!({"type":"service_reply","value":{"echo":input["value"],"provider":origin}}),
                ];
            }
            Some("service_result") => {
                return vec![json!({"type":"storage","value":input["value"]})];
            }
            Some("start") if input["dependencies"]["echo"].is_object() => {
                return vec![json!({"type":"service_call","feature":"echo","value":"hello"})];
            }
            Some("start") if input["extension_id"] == "library" => return vec![],
            _ => {}
        }
        let now = input["now_ms"].as_u64().unwrap_or(0);
        if input["config"]["visual_source_fixture"] == "true" {
            if input["type"] == "entry" {
                self.events += 1;
            }
            let origin = format!("{origin}:{}", self.events);
            let mut out:Vec<Value>=input["sources"].as_array().into_iter().flatten().map(|source|json!({"type":"source","frame":{"source_id":source["id"],"type_id":source["kind"]["type_id"],"document":{"css":".fixture {color:white;background:blue;}","nodes":[{"tag":"div","classes":"fixture","text":origin}]}}})).collect();
            if input["type"] == "entry"
                && matches!(
                    input["entry"]["point"].as_str(),
                    Some("channel" | "event" | "capability")
                )
            {
                out.push(json!({"type":"entry","update":{"id":input["call"]["id"],"schema_version":input["call"]["schema_version"],"value":self.events.to_string()}}));
            }
            return out;
        }

        if input["config"]["loop"] == "true"
            && (input["type"] == "start"
                || (input["type"] == "event" && input["name"] == "chat.message"))
        {
            self.events += 1;
            return vec![
                json!({"type":"chat","message":{"platform":origin,"channel_id":"channel","message_id":format!("{origin}:{}",self.events),"user_id":"loop","display_name":"Loop","text":"loop","roles":[],"occurred_at_ms":now}}),
            ];
        }
        if input["config"]["server_authorization_fixture"] == "true"
            && input["type"] == "local_server_authorize"
        {
            return vec![
                json!({"type":"secret_commit","keep":["access_token"]}),
                json!({"type":"storage","value":{"account":input["config"]["authorized_account"].as_str().unwrap_or("verified-bot")}}),
            ];
        }
        if input["type"] == "prepare_action" && input["config"]["action_prepare_write"] == "true" {
            return vec![
                json!({"type":"http","method":"POST","id":"forbidden","url":"https://provider.invalid/write"}),
            ];
        }
        if input["type"] == "prepare_action" && input["config"]["action_prepare_stream"] == "true" {
            return vec![
                json!({"type":"websocket","id":"forbidden","url":"wss://provider.invalid/stream"}),
            ];
        }
        if input["type"] == "prepare_action" {
            return vec![
                json!({"type":"channel","channel":{"id":input["channel_id"],"capabilities":["chat.send"]}}),
            ];
        }
        if input["type"] == "command"
            && input["name"] == "chat.send"
            && input["config"]["direct_action_url"].is_string()
        {
            self.direct = Some((
                input["request_id"].as_str().unwrap_or_default().into(),
                input["channel_id"].as_str().unwrap_or_default().into(),
            ));
            let effect = json!({"type":"http","id":"direct:write","method":"POST","url":input["config"]["direct_action_url"],"headers":{"Authorization":{"secret":"access_token","prefix":"Bearer "}},"body":{"text":input["text"]}});
            return if input["config"]["direct_action_twice"] == "true" {
                vec![effect.clone(), effect]
            } else {
                vec![effect]
            };
        }
        if input["type"] == "http_result"
            && input["id"] == "direct:write"
            && let Some((request, channel)) = self.direct.take()
        {
            return vec![
                json!({"type":"delivery","request_id":request,"channel_id":channel,"sent":input["status"]==200,"external_id":input["payload"]["id"]}),
            ];
        }
        match input["type"].as_str().unwrap_or_default() {
            "command"
                if input["name"] == "interaction.trigger"
                    && input["interaction_id"] == "launch" =>
            {
                vec![
                    json!({"type":"delivery","request_id":input["request_id"],"channel_id":input["channel_id"],"sent":true,"external_id":"fixture-interaction"}),
                ]
            }
            "start" if input["config"]["server_fixture"] == "true" => vec![
                json!({"type":"channel","channel":{"id":"channel","label":origin,"player_url":format!("https://{origin}.example.invalid/live"),"capabilities":["chat.read","chat.send"]}}),
            ],
            "start" if input["config"]["studio_fixture"] == "true" => vec![
                json!({"type":"channel","channel":{"id":"channel","label":origin,"capabilities":["chat.read"]}}),
            ],
            "tick"
                if input["config"]["studio_fixture"] == "true"
                    || input["config"]["server_fixture"] == "true" =>
            {
                if input["config"]["server_auth_lost"] == "true" {
                    return vec![json!({"type":"status","state":"needs_authorization"})];
                }
                self.events += 1;
                vec![
                    json!({"type":"chat","message":{"platform":origin,"channel_id":"channel","message_id":format!("studio:{}",self.events),"user_id":"viewer","display_name":"Viewer","text":"Live fixture message","roles":[],"occurred_at_ms":now}}),
                ]
            }
            "start" if input["config"]["transport_url"].is_string() => {
                vec![json!({"type":"http","id":"slow","url":input["config"]["transport_url"]})]
            }
            "start" => vec![
                json!({"type":"channel","channel":{"id":"channel","label":origin,"capabilities":["chat.send","poll.create"]}}),
                json!({"type":"donation","donation":{"id":"receipt","channel_id":"channel","display_name":"Viewer","amount_minor":125,"currency":"EUR","message":"Thank you","occurred_at_ms":now}}),
                json!({"type":"interaction","action":"register","interaction":{"id":"wave","label":"Wave","enabled":true}}),
            ],
            "command" if input["name"] == "chat.send" => {
                let external = format!(
                    "external:{}",
                    input["request_id"].as_str().unwrap_or_default()
                );
                let sent = origin != "broken";
                vec![
                    json!({"type":"delivery","request_id":input["request_id"],"channel_id":"channel","sent":sent,"external_id":if sent{Some(external.clone())}else{None},"error":if sent{None}else{Some("Provider rejected the send")}}),
                    json!({"type":"chat","message":{"platform":origin,"channel_id":"channel","message_id":external,"user_id":"local-account","display_name":"Account","text":input["text"],"roles":[],"occurred_at_ms":now}}),
                ]
            }
            "command" if input["name"] == "poll.create" => {
                let id = input["poll_id"].as_u64().unwrap();
                let options = input["options"].as_array().unwrap().len();
                self.poll = Some((id, options));
                vec![self.update(id, options, "active", 2)]
            }
            "command" if input["name"] == "poll.close" => {
                let Some((id, options)) = self.poll.take() else {
                    return vec![];
                };
                vec![self.update(id, options, "completed", 4)]
            }
            "tick" => self
                .poll
                .map(|(id, options)| vec![self.update(id, options, "active", 3)])
                .unwrap_or_default(),
            _ => vec![],
        }
    }
}
impl Fixture {
    fn update(&self, id: u64, options: usize, state: &str, count: u64) -> Value {
        json!({"type":"poll","update":{"poll_id":id,"channel_id":"channel","external_id":format!("native-{id}"),"state":state,"votes":vec![count;options],"error":null}})
    }
}
guest_sdk::export!(Fixture);
