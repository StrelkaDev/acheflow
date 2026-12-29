use super::*;
use acheflow_media_api::routes::{Event, Page, Subscription};
use std::collections::VecDeque;

const LIMIT: usize = 256;
const TTL: u64 = 30_000;

#[derive(Default)]
pub(super) struct Journal {
    generation: String,
    topics: BTreeMap<&'static str, Topic>,
}
#[derive(Default)]
struct Topic {
    last: u64,
    rows: VecDeque<Event>,
}
impl Topic {
    fn append(&mut self, id: String, payload: serde_json::Value, time: u64) {
        if self.rows.iter().any(|e| e.id == id) {
            return;
        }
        self.last += 1;
        if self.rows.len() == LIMIT {
            self.rows.pop_front();
        }
        self.rows.push_back(Event {
            position: self.last,
            correlation_id: id.clone(),
            id,
            published_at_ms: time,
            expires_at_ms: time + TTL,
            payload,
        });
    }
    fn page(&self, q: &Subscription, time: u64) -> Page {
        let requested = q.cursor.as_ref().map_or(0, |c| c.after);
        let floor = self
            .rows
            .iter()
            .rev()
            .find(|e| e.expires_at_ms <= time)
            .map_or_else(
                || self.rows.front().map_or(self.last, |e| e.position - 1),
                |e| e.position,
            );
        let gap = requested < floor || requested > self.last;
        let start = if gap { floor } else { requested };
        let events: Vec<_> = self
            .rows
            .iter()
            .filter(|e| e.position > start)
            .take(4)
            .cloned()
            .collect();
        let after = events.last().map_or(start, |e| e.position);
        Page {
            cursor: acheflow_media_api::routes::Cursor {
                stream: q.stream.clone(),
                after,
            },
            events,
            gap,
            more: after < self.last,
        }
    }
}
impl Manager {
    pub(crate) fn record_event(
        &self,
        provider: &str,
        actor: &str,
        generation: &str,
        effect: &serde_json::Value,
        time: u64,
    ) {
        let (topic, payload, key) = match effect["type"].as_str() {
            Some("reward") => (
                "reward.redeemed",
                &effect["reward"],
                &effect["reward"]["redemption_id"],
            ),
            Some("chat") => (
                "chat.message",
                &effect["message"],
                &effect["message"]["message_id"],
            ),
            Some("audience") => (
                "audience.sample",
                &effect["sample"],
                &effect["sample"]["observed_at_ms"],
            ),
            _ => return,
        };
        // An old observation replayed by a reconnecting guest must not
        // acquire a new action deadline after its receipt has been purged.
        let time = if topic == "reward.redeemed" {
            let Some(t) = payload["occurred_at_ms"]
                .as_u64()
                .filter(|t| *t <= time + 10000 && time.saturating_sub(*t) < TTL)
            else {
                return;
            };
            t.min(time)
        } else if topic == "audience.sample" {
            let Some(observed) = key
                .as_u64()
                .filter(|t| *t <= time + 10000 && time.saturating_sub(*t) < TTL)
            else {
                return;
            };
            observed.min(time)
        } else {
            time
        };
        let mut states = self.states.lock().unwrap();
        let Some(entry) = states.get_mut(provider).filter(|e| e.actor == actor) else {
            return;
        };
        let j = &mut entry.journal;
        if j.generation != generation {
            j.topics.clear();
            j.generation = generation.into();
        }
        let topic_log = j.topics.entry(topic).or_default();
        if serde_json::to_vec(payload).unwrap().len() > 12000 {
            topic_log.last += 1;
            topic_log.rows.clear();
            return;
        }
        let bytes = serde_json::to_vec(&(
            &entry.spec.workspace,
            &entry.spec.project_id,
            provider,
            &entry.spec.binding.channel_id,
            topic,
            key,
        ))
        .unwrap();
        let id = openssl::sha::sha256(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        topic_log.append(id, payload.clone(), time);
    }
    pub(crate) fn event_page(&self, q: &Subscription, time: u64) -> Option<Page> {
        let source = &q.stream.origin;
        let states = self.states.lock().unwrap();
        let e = states.get(source.instance_id.strip_prefix("provider.")?)?;
        if e.spec.workspace != q.stream.workspace_id
            || Some(&e.spec.project_id) != q.stream.project_id.as_ref()
        {
            return None;
        }
        let j = &e.journal;
        let topic = (j.generation == source.generation)
            .then(|| j.topics.get(source.operation.id.as_str()))
            .flatten();
        Some(topic.unwrap_or(&Topic::default()).page(q, time))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_ordered_resume() {
        let q:Subscription=serde_json::from_value(serde_json::json!({"stream":{"workspace_id":"w","project_id":null,"origin":{"host_id":"h","instance_id":"provider.x","generation":"g","operation":{"kind":"event","id":"chat.message","schema_version":1,"capability":"chat.read"}}}})).unwrap();
        let mut topic = Topic::default();
        for n in 0..=LIMIT {
            for _ in 0..2 {
                topic.append(n.to_string(), n.into(), 10)
            }
        }
        let first = topic.page(&q, 11);
        assert!(first.gap && first.more);
        assert_eq!(first.events[0].position, 2);
        let q = Subscription {
            cursor: Some(first.cursor),
            ..q
        };
        let next = topic.page(&q, 11);
        assert!(!next.gap);
        assert_eq!(next.events[0].position, 6);
        let expired = topic.page(&q, 10 + TTL);
        assert!(expired.gap && expired.events.is_empty());
    }
}
