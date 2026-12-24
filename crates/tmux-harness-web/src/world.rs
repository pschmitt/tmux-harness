//! What all hosts show right now, with the number of the change that made each
//! field what it is. So a client that names the last change it has seen gets
//! exactly what is new, however long it was away.

use std::collections::{BTreeMap, HashMap};

use serde_json::{Map, Value, json};

/// Panes that are gone, remembered for each host.
const GONE: usize = 200;
/// Fields somebody waits for; what else changes can come a bit later.
const URGENT: [&str; 3] = ["state", "dialog", "id"];

#[derive(Default)]
struct Pane {
    /// The change it came with.
    born: u64,
    fields: HashMap<String, (Value, u64)>,
    /// Fields it had, and when they went.
    unset: HashMap<String, u64>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Link {
    Connecting,
    Live,
    Lost,
}

impl Link {
    fn name(self) -> &'static str {
        match self {
            Self::Connecting => "connecting",
            Self::Live => "live",
            Self::Lost => "lost",
        }
    }
}

struct Host {
    name: String,
    label: String,
    link: Link,
    problem: Option<String>,
    /// When one of the three above changed.
    linked: u64,
    usage: (Value, u64),
    panes: BTreeMap<String, Pane>,
    gone: Vec<(String, u64)>,
    /// Up to this change, panes that went are forgotten.
    forgotten: u64,
}

pub struct World {
    /// Tells this run of the gateway from others: its changes count anew.
    epoch: String,
    last: u64,
    /// The last change somebody waits for.
    urgent: u64,
    hosts: Vec<Host>,
}

impl World {
    /// `hosts`: their names; the one we run on is "".
    pub fn new(epoch: String, hosts: impl IntoIterator<Item = String>) -> Self {
        let host = |name: String| Host {
            label: name.clone(),
            name,
            link: Link::Connecting,
            problem: None,
            linked: 1,
            usage: (Value::Null, 0),
            panes: BTreeMap::new(),
            gone: Vec::new(),
            forgotten: 0,
        };
        Self {
            epoch,
            last: 1,
            urgent: 1,
            hosts: hosts.into_iter().map(host).collect(),
        }
    }

    pub fn last(&self) -> u64 {
        self.last
    }

    pub fn urgent(&self) -> u64 {
        self.urgent
    }

    /// The place a client names to go on from.
    fn at(&self) -> String {
        format!("{}.{}", self.epoch, self.last)
    }

    /// The change a client has seen; 0 when it has to start over.
    pub fn since(&self, at: &str) -> u64 {
        at.rsplit_once('.')
            .filter(|(epoch, _)| *epoch == self.epoch)
            .and_then(|(_, seen)| seen.parse().ok())
            .filter(|seen| *seen <= self.last)
            .filter(|seen| self.hosts.iter().all(|h| h.forgotten <= *seen))
            .unwrap_or(0)
    }

    pub fn problem(&self, host: usize) -> Option<String> {
        self.hosts[host].problem.clone()
    }

    pub fn link(&mut self, host: usize, link: Link, problem: Option<String>) {
        let next = self.last + 1;
        let host = &mut self.hosts[host];
        if host.link != link || host.problem != problem {
            (host.link, host.problem, host.linked) = (link, problem, next);
            self.last = next;
        }
    }

    pub fn usage(&mut self, host: usize, usage: Value) {
        if self.hosts[host].usage.0 != usage {
            self.last += 1;
            self.hosts[host].usage = (usage, self.last);
        }
    }

    /// Takes one frame of a daemon's `/v1/events`.
    pub fn take(&mut self, host: usize, mut frame: Value) {
        let pane = |v: &Value| v["paneId"].as_str().map(str::to_string);
        match frame["type"].as_str().unwrap_or_default() {
            "snapshot" => {
                if let Some(label) = frame["host"].as_str()
                    && self.hosts[host].name.is_empty()
                    && self.hosts[host].label != label
                {
                    self.last += 1;
                    (self.hosts[host].label, self.hosts[host].linked) = (label.into(), self.last);
                }
                let Value::Array(sessions) = frame["sessions"].take() else {
                    return;
                };
                let there: Vec<String> = sessions.iter().filter_map(pane).collect();
                let old: Vec<String> = self.hosts[host].panes.keys().cloned().collect();
                for id in old.iter().filter(|id| !there.contains(id)) {
                    self.remove(host, id);
                }
                for session in sessions {
                    self.put(host, session);
                }
            }
            "session.added" | "session.updated" => self.put(host, frame["session"].take()),
            "session.patched" => {
                if let (Some(pane), Value::Object(patch)) = (pane(&frame), frame["patch"].take()) {
                    self.patch(host, &pane, patch);
                }
            }
            "session.removed" => {
                if let Some(pane) = pane(&frame) {
                    self.remove(host, &pane);
                }
            }
            "usage.updated" => self.usage(host, frame["usage"].take()),
            // `session.replaced`: the pane's `id` changes right after it
            _ => {}
        }
    }

    /// The whole session of a pane.
    fn put(&mut self, host: usize, session: Value) {
        let Value::Object(mut fields) = session else {
            return;
        };
        let Some(id) = fields
            .get("paneId")
            .and_then(Value::as_str)
            .map(str::to_string)
        else {
            return;
        };
        if let Some(pane) = self.hosts[host].panes.get(&id) {
            for key in pane.fields.keys() {
                fields.entry(key).or_insert(Value::Null);
            }
        }
        self.patch(host, &id, fields);
    }

    /// `null` takes a field away.
    fn patch(&mut self, host: usize, id: &str, patch: Map<String, Value>) {
        let next = self.last + 1;
        let there = &mut self.hosts[host];
        let new = !there.panes.contains_key(id);
        let pane = there.panes.entry(id.into()).or_insert_with(|| Pane {
            born: next,
            ..Pane::default()
        });
        let (mut changed, mut urgent) = (new, new);
        for (key, value) in patch {
            let same = match pane.fields.get(&key) {
                Some((old, _)) => *old == value,
                None => value.is_null(),
            };
            if same {
                continue;
            }
            changed = true;
            urgent |= URGENT.contains(&key.as_str());
            if value.is_null() {
                pane.fields.remove(&key);
                pane.unset.insert(key, next);
            } else {
                pane.unset.remove(&key);
                pane.fields.insert(key, (value, next));
            }
        }
        if new {
            there.gone.retain(|(gone, _)| gone != id);
        }
        if changed {
            self.last = next;
        }
        if urgent {
            self.urgent = next;
        }
    }

    fn remove(&mut self, host: usize, id: &str) {
        let there = &mut self.hosts[host];
        if there.panes.remove(id).is_none() {
            return;
        }
        self.last += 1;
        self.urgent = self.last;
        there.gone.push((id.into(), self.last));
        if there.gone.len() > GONE {
            there.forgotten = there.gone.remove(0).1;
        }
    }

    /// What is new after the change `seen`, 0 for everything; `None`: nothing.
    pub fn news(&self, seen: u64) -> Option<Value> {
        let full = seen == 0;
        if !full && seen >= self.last {
            return None;
        }
        let hosts: Vec<Value> = self
            .hosts
            .iter()
            .filter_map(|h| h.news(seen, full))
            .collect();
        let mut news = json!({ "type": "news", "at": self.at(), "hosts": hosts });
        if full {
            news["full"] = true.into();
        }
        Some(news)
    }
}

impl Host {
    fn news(&self, seen: u64, full: bool) -> Option<Value> {
        let mut news = Map::new();
        if self.linked > seen {
            news.insert("label".into(), self.label.clone().into());
            news.insert("link".into(), self.link.name().into());
            if let Some(problem) = &self.problem {
                news.insert("problem".into(), problem.clone().into());
            }
        }
        if self.usage.1 > seen {
            news.insert("usage".into(), self.usage.0.clone());
        }
        let panes: Vec<Value> = self
            .panes
            .iter()
            .filter_map(|(id, pane)| pane.news(id, seen, full))
            .collect();
        if !panes.is_empty() {
            news.insert("sessions".into(), panes.into());
        }
        let gone: Vec<Value> = self
            .gone
            .iter()
            .filter(|(_, when)| !full && *when > seen)
            .map(|(id, _)| id.clone().into())
            .collect();
        if !gone.is_empty() {
            news.insert("gone".into(), gone.into());
        }
        if news.is_empty() {
            return None;
        }
        news.insert("host".into(), self.name.clone().into());
        Some(news.into())
    }
}

impl Pane {
    fn news(&self, id: &str, seen: u64, full: bool) -> Option<Value> {
        let new = self.born > seen;
        let set: Map<String, Value> = self
            .fields
            .iter()
            .filter(|(key, (_, when))| (new || *when > seen) && *key != "paneId")
            .map(|(key, (value, _))| (key.clone(), value.clone()))
            .collect();
        let mut unset: Vec<&String> = self
            .unset
            .iter()
            .filter(|(_, when)| !new && **when > seen)
            .map(|(key, _)| key)
            .collect();
        unset.sort();
        if set.is_empty() && unset.is_empty() && !new {
            return None;
        }
        let mut news = json!({ "paneId": id, "set": set });
        if !unset.is_empty() {
            news["unset"] = json!(unset);
        }
        // Another one may have had this pane id before
        if new && !full {
            news["new"] = true.into();
        }
        Some(news)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world() -> World {
        let mut world = World::new("e".into(), ["".to_string(), "far".to_string()]);
        world.take(
            0,
            json!({ "type": "snapshot", "host": "here", "sessions": [
                { "id": "claude:a", "paneId": "%1", "state": "working", "title": "A" },
                { "id": "codex:b", "paneId": "%2", "state": "idle", "title": "B" },
            ] }),
        );
        world
    }

    #[test]
    fn sends_everything_first_and_then_only_what_changed() {
        let mut w = world();
        let all = w.news(0).unwrap();
        assert_eq!(all["full"], true);
        assert_eq!(all["hosts"][0]["label"], "here");
        assert_eq!(all["hosts"][0]["sessions"][1]["set"]["title"], "B");
        assert_eq!(all["hosts"][1]["link"], "connecting");
        let seen = w.since(all["at"].as_str().unwrap());
        assert_eq!(w.news(seen), None);

        w.take(
            0,
            json!({ "type": "session.patched", "paneId": "%1", "patch": { "title": "A2" } }),
        );
        w.take(
            0,
            json!({ "type": "session.patched", "paneId": "%1", "patch": { "title": "A3" } }),
        );
        let news = w.news(seen).unwrap();
        let hosts =
            json!([{ "host": "", "sessions": [{ "paneId": "%1", "set": { "title": "A3" } }] }]);
        assert_eq!(news["hosts"], hosts, "the last of both, and nothing else");
        assert!(news.get("full").is_none());
    }

    #[test]
    fn a_daemon_that_starts_over_costs_nothing() {
        let mut w = world();
        let seen = w.last();
        w.take(
            0,
            json!({ "type": "snapshot", "host": "here", "sessions": [
                { "id": "claude:a", "paneId": "%1", "state": "working", "title": "A" },
                { "id": "codex:b", "paneId": "%2", "state": "idle" },
            ] }),
        );
        let hosts = json!([{ "host": "", "sessions": [{ "paneId": "%2", "set": {}, "unset": ["title"] }] }]);
        assert_eq!(w.news(seen).unwrap()["hosts"], hosts);
        let seen = w.last();
        w.take(
            0,
            json!({ "type": "snapshot", "host": "here", "sessions": [] }),
        );
        assert_eq!(
            w.news(seen).unwrap()["hosts"][0]["gone"],
            json!(["%1", "%2"])
        );
        for odd in [
            json!({}),
            json!("x"),
            json!({ "type": "session.added", "session": {} }),
            json!({ "type": "session.patched", "patch": {} }),
        ] {
            w.take(0, odd);
        }
    }

    #[test]
    fn a_pane_id_that_comes_back_is_another_session() {
        let mut w = world();
        let seen = w.last();
        w.take(
            0,
            json!({ "type": "session.removed", "id": "claude:a", "paneId": "%1" }),
        );
        w.take(
            0,
            json!({ "type": "session.added", "session": { "id": "agy:c", "paneId": "%1" } }),
        );
        let hosts = json!([{ "host": "", "sessions": [{ "paneId": "%1", "set": { "id": "agy:c" }, "new": true }] }]);
        assert_eq!(w.news(seen).unwrap()["hosts"], hosts);
    }

    #[test]
    fn tells_what_cannot_wait() {
        let mut w = world();
        let before = w.urgent();
        w.take(
            0,
            json!({ "type": "session.patched", "paneId": "%1", "patch": { "lastSnippet": "x" } }),
        );
        w.usage(1, json!([{ "agentId": "claude" }]));
        assert_eq!(w.urgent(), before);
        w.take(
            0,
            json!({ "type": "session.patched", "paneId": "%1", "patch": { "state": "waiting" } }),
        );
        assert_eq!(w.urgent(), w.last());
    }

    #[test]
    fn starts_over_when_it_cannot_know() {
        let mut w = world();
        assert_eq!(w.since("e.2"), 2);
        for at in ["", "e", "other.2", "e.99", "e.x"] {
            assert_eq!(w.since(at), 0, "{at}");
        }
        for n in 0..=GONE {
            let pane = format!("%9{n}");
            w.take(
                0,
                json!({ "type": "session.added", "session": { "paneId": pane } }),
            );
            w.take(0, json!({ "type": "session.removed", "paneId": pane }));
        }
        assert_eq!(w.since("e.2"), 0, "a pane that went is forgotten");
        assert_eq!(w.since(&w.at()), w.last());
    }

    #[test]
    fn a_link_is_told_once() {
        let mut w = world();
        let seen = w.last();
        w.link(1, Link::Lost, Some("No route to host".into()));
        let after = w.last();
        w.link(1, Link::Lost, Some("No route to host".into()));
        assert_eq!(w.last(), after);
        let hosts = json!([{ "host": "far", "label": "far", "link": "lost", "problem": "No route to host" }]);
        assert_eq!(w.news(seen).unwrap()["hosts"], hosts);
    }
}
