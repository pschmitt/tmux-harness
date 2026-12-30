//! What all hosts show right now, with the number of the change that made each
//! field what it is. So a client that names the last change it has seen gets
//! exactly what is new, however long it was away.

use std::collections::{BTreeMap, HashMap};

use serde_json::{Map, Value, json};

use crate::remote::Known;

/// Panes that are gone, remembered for each host.
const GONE: usize = 200;
/// Fields somebody waits for; what else changes can come a bit later.
const URGENT: [&str; 3] = ["state", "dialog", "id"];
/// What changes with every tool call. It has a count of its own, so that who
/// does not want it hears nothing of it.
const STEPS: [&str; 2] = ["step", "lastWords"];

#[derive(Default)]
struct Pane {
    /// The change it came with.
    born: u64,
    fields: HashMap<String, (Value, u64)>,
    /// Fields it had, and when they went.
    unset: HashMap<String, u64>,
    /// The [`STEPS`] it has or had (null), by their own count.
    steps: HashMap<&'static str, (Value, u64)>,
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
    /// The label is what its daemon says. One that is given never changes:
    /// clients know a host by it also while it is away.
    told: bool,
    link: Link,
    problem: Option<String>,
    /// When one of the three above changed.
    linked: u64,
    usage: (Value, u64),
    /// Null: its daemon knows no shelf.
    shelf: (Value, u64),
    panes: BTreeMap<String, Pane>,
    gone: Vec<(String, u64)>,
    /// Up to this change, panes that went are forgotten.
    forgotten: u64,
    /// Its last change, and the last one somebody waits for.
    last: u64,
    urgent: u64,
}

pub struct World {
    /// Tells this run of the gateway from others: its changes count anew.
    epoch: String,
    last: u64,
    /// The number of the last change of a step.
    stepped: u64,
    hosts: Vec<Host>,
}

impl World {
    /// One of the `hosts` has no name; without a label either its daemon says
    /// what to call it.
    pub fn new(epoch: String, hosts: impl IntoIterator<Item = Known>) -> Self {
        let host = |Known { name, label, .. }| Host {
            told: label.is_empty(),
            label,
            name,
            link: Link::Connecting,
            problem: None,
            linked: 1,
            usage: (Value::Null, 0),
            shelf: (Value::Null, 0),
            panes: BTreeMap::new(),
            gone: Vec::new(),
            forgotten: 0,
            last: 1,
            urgent: 1,
        };
        Self {
            epoch,
            last: 1,
            stepped: 0,
            hosts: hosts.into_iter().map(host).collect(),
        }
    }

    pub fn last(&self) -> u64 {
        self.last
    }

    pub fn stepped(&self) -> u64 {
        self.stepped
    }

    /// The number of the change that is made now.
    fn change(&mut self, host: usize, urgent: bool) -> u64 {
        self.last += 1;
        self.hosts[host].last = self.last;
        if urgent {
            self.hosts[host].urgent = self.last;
        }
        self.last
    }

    pub fn host(&self, name: &str) -> Option<usize> {
        self.hosts.iter().position(|h| h.name == name)
    }

    /// Whether there is news, and whether somebody waits for it.
    pub fn waiting(&self, seen: &[u64]) -> Option<bool> {
        let hosts = || self.hosts.iter().zip(seen);
        hosts()
            .any(|(h, seen)| h.last > *seen)
            .then(|| hosts().any(|(h, seen)| h.urgent > *seen))
    }

    /// The place a client names to go on from.
    pub fn at(&self) -> String {
        format!("{}.{}", self.epoch, self.last)
    }

    /// The change a client has seen of each host; 0 where it has to start over.
    pub fn since(&self, at: &str) -> Vec<u64> {
        let seen = at
            .rsplit_once('.')
            .filter(|(epoch, _)| *epoch == self.epoch)
            .and_then(|(_, seen)| seen.parse().ok())
            .filter(|seen| *seen <= self.last)
            .unwrap_or(0);
        let hosts = self.hosts.iter();
        hosts
            .map(|h| if h.forgotten <= seen { seen } else { 0 })
            .collect()
    }

    /// All conversations, with what a notification says of them; an id has its
    /// host in front, as on the page.
    pub fn sessions(&self) -> Vec<Value> {
        const SAID: [&str; 6] = [
            "state",
            "since",
            "title",
            "windowName",
            "lastSnippet",
            "dialog",
        ];
        let one = |host: &Host, pane: &Pane| {
            let id = pane.fields.get("id")?.0.as_str()?;
            let mut session = Map::new();
            for key in SAID {
                if let Some((value, _)) = pane.fields.get(key) {
                    session.insert(key.into(), value.clone());
                }
            }
            let id = match host.name.as_str() {
                "" => id.to_string(),
                host => format!("{host}/{id}"),
            };
            session.insert("id".into(), id.into());
            Some(session.into())
        };
        let hosts = self.hosts.iter();
        hosts
            .flat_map(|h| h.panes.values().filter_map(move |p| one(h, p)))
            .collect()
    }

    pub fn problem(&self, host: usize) -> Option<String> {
        self.hosts[host].problem.clone()
    }

    pub fn link(&mut self, host: usize, link: Link, problem: Option<String>) {
        if self.hosts[host].link != link || self.hosts[host].problem != problem {
            let now = self.change(host, false);
            let host = &mut self.hosts[host];
            (host.link, host.problem, host.linked) = (link, problem, now);
        }
    }

    pub fn usage(&mut self, host: usize, usage: Value) {
        if self.hosts[host].usage.0 != usage {
            let now = self.change(host, false);
            self.hosts[host].usage = (usage, now);
        }
    }

    fn shelf(&mut self, host: usize, shelf: Value) {
        if self.hosts[host].shelf.0 != shelf {
            let now = self.change(host, true);
            self.hosts[host].shelf = (shelf, now);
        }
    }

    /// Takes one frame of a daemon's `/v1/events`.
    pub fn take(&mut self, host: usize, mut frame: Value) {
        let pane = |v: &Value| v["paneId"].as_str().map(str::to_string);
        match frame["type"].as_str().unwrap_or_default() {
            "snapshot" => {
                if let Some(label) = frame["host"].as_str()
                    && self.hosts[host].told
                    && self.hosts[host].label != label
                {
                    let now = self.change(host, false);
                    (self.hosts[host].label, self.hosts[host].linked) = (label.into(), now);
                }
                self.shelf(host, frame["shelf"].take());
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
            "shelf.changed" => self.shelf(host, frame["shelf"].take()),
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
            let steps = pane.steps.keys().map(|key| key.to_string());
            for key in pane.fields.keys().cloned().chain(steps) {
                fields.entry(key).or_insert(Value::Null);
            }
        }
        self.patch(host, &id, fields);
    }

    /// `null` takes a field away.
    fn patch(&mut self, host: usize, id: &str, mut patch: Map<String, Value>) {
        let steps = STEPS.map(|key| patch.remove(key).map(|value| (key, value)));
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
        for (key, value) in steps.into_iter().flatten() {
            let old = pane.steps.get(key).map_or(&Value::Null, |(old, _)| old);
            if *old != value {
                self.stepped += 1;
                pane.steps.insert(key, (value, self.stepped));
            }
        }
        if new {
            there.gone.retain(|(gone, _)| gone != id);
        }
        if changed {
            self.change(host, urgent);
        }
    }

    fn remove(&mut self, host: usize, id: &str) {
        if self.hosts[host].panes.remove(id).is_none() {
            return;
        }
        let now = self.change(host, true);
        let there = &mut self.hosts[host];
        there.gone.push((id.into(), now));
        if there.gone.len() > GONE {
            there.forgotten = there.gone.remove(0).1;
        }
    }

    /// What is new after the change `seen` of each host, 0 for all of it;
    /// `None`: nothing.
    pub fn news(&self, seen: &[u64]) -> Option<Value> {
        let hosts: Vec<Value> = self
            .hosts
            .iter()
            .zip(seen)
            .filter_map(|(h, seen)| h.news(*seen))
            .collect();
        (!hosts.is_empty()).then(|| json!({ "type": "news", "at": self.at(), "hosts": hosts }))
    }

    /// Puts the steps that are new after `from` into the `news` after `seen`.
    pub fn add_steps(&self, news: &mut Option<Value>, seen: &[u64], from: u64) {
        for (host, seen) in self.hosts.iter().zip(seen) {
            // One that starts over has forgotten them, and one that is skipped wants none
            let from = match *seen {
                0 => 0,
                u64::MAX => continue,
                _ => from,
            };
            for (id, pane) in &host.panes {
                let new = pane.steps.iter().filter(|(_, (_, when))| *when > from);
                let (unset, set): (Vec<_>, Vec<_>) = new.partition(|(_, (v, _))| v.is_null());
                if set.is_empty() && unset.is_empty() {
                    continue;
                }
                let none = || json!({ "type": "news", "at": self.at(), "hosts": [] });
                let hosts = &mut news.get_or_insert_with(none)["hosts"];
                let there = entry(hosts, "host", &host.name);
                if there["sessions"].is_null() {
                    there["sessions"] = json!([]);
                }
                let session = entry(&mut there["sessions"], "paneId", id);
                for (key, (value, _)) in set {
                    session["set"][*key] = value.clone();
                }
                for (key, _) in unset {
                    match &mut session["unset"] {
                        Value::Array(all) => all.push((*key).into()),
                        none => *none = json!([key]),
                    }
                }
            }
        }
    }
}

/// The object of the list in which `key` is `name`, a new one if there is none.
fn entry<'a>(list: &'a mut Value, key: &str, name: &str) -> &'a mut Value {
    let Value::Array(all) = list else {
        unreachable!("both lists are made here")
    };
    let at = all.iter().position(|v| v[key] == name).unwrap_or_else(|| {
        let mut new = json!({ key: name });
        if key == "paneId" {
            new["set"] = json!({});
        }
        all.push(new);
        all.len() - 1
    });
    &mut all[at]
}

impl Host {
    fn news(&self, seen: u64) -> Option<Value> {
        let full = seen == 0;
        let mut news = Map::new();
        if full {
            news.insert("full".into(), true.into());
        }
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
        if self.shelf.1 > seen && !(full && self.shelf.0.is_null()) {
            let shelf = Some(self.shelf.0.clone()).filter(|s| !s.is_null());
            news.insert("shelf".into(), shelf.unwrap_or_else(|| json!([])));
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
        let mut world = World::new(
            "e".into(),
            [("", ""), ("far", "far")].map(|(name, label)| Known {
                name: name.into(),
                label: label.into(),
                look: Default::default(),
            }),
        );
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
        let all = w.news(&[0, 0]).unwrap();
        assert_eq!(all["hosts"][0]["full"], true);
        assert_eq!(all["hosts"][0]["label"], "here");
        assert_eq!(all["hosts"][0]["sessions"][1]["set"]["title"], "B");
        assert_eq!(all["hosts"][1]["link"], "connecting");
        let seen = w.since(all["at"].as_str().unwrap());
        assert_eq!((w.news(&seen), w.waiting(&seen)), (None, None));

        w.take(
            0,
            json!({ "type": "session.patched", "paneId": "%1", "patch": { "title": "A2" } }),
        );
        w.take(
            0,
            json!({ "type": "session.patched", "paneId": "%1", "patch": { "title": "A3" } }),
        );
        let news = w.news(&seen).unwrap();
        let hosts =
            json!([{ "host": "", "sessions": [{ "paneId": "%1", "set": { "title": "A3" } }] }]);
        assert_eq!(news["hosts"], hosts, "the last of both, and nothing else");
    }

    #[test]
    fn a_daemon_that_starts_over_costs_nothing() {
        let mut w = world();
        let seen = vec![w.last(); 2];
        w.take(
            0,
            json!({ "type": "snapshot", "host": "here", "sessions": [
                { "id": "claude:a", "paneId": "%1", "state": "working", "title": "A" },
                { "id": "codex:b", "paneId": "%2", "state": "idle" },
            ] }),
        );
        let hosts = json!([{ "host": "", "sessions": [{ "paneId": "%2", "set": {}, "unset": ["title"] }] }]);
        assert_eq!(w.news(&seen).unwrap()["hosts"], hosts);
        let seen = vec![w.last(); 2];
        w.take(
            0,
            json!({ "type": "snapshot", "host": "here", "sessions": [] }),
        );
        assert_eq!(
            w.news(&seen).unwrap()["hosts"][0]["gone"],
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
        let seen = vec![w.last(); 2];
        w.take(
            0,
            json!({ "type": "session.removed", "id": "claude:a", "paneId": "%1" }),
        );
        w.take(
            0,
            json!({ "type": "session.added", "session": { "id": "agy:c", "paneId": "%1" } }),
        );
        let hosts = json!([{ "host": "", "sessions": [{ "paneId": "%1", "set": { "id": "agy:c" }, "new": true }] }]);
        assert_eq!(w.news(&seen).unwrap()["hosts"], hosts);
    }

    #[test]
    fn tells_what_cannot_wait() {
        let mut w = world();
        let seen = vec![w.last(); 2];
        w.take(
            0,
            json!({ "type": "session.patched", "paneId": "%1", "patch": { "lastSnippet": "x" } }),
        );
        w.usage(1, json!([{ "agentId": "claude" }]));
        assert_eq!(w.waiting(&seen), Some(false));
        w.take(
            0,
            json!({ "type": "session.patched", "paneId": "%1", "patch": { "state": "waiting" } }),
        );
        assert_eq!(w.waiting(&seen), Some(true));
        // Another way leads to the first host: only the second counts
        let seen = [u64::MAX, seen[1]];
        assert_eq!(w.waiting(&seen), Some(false));
        let news = w.news(&seen).unwrap();
        assert_eq!(news["hosts"].as_array().unwrap().len(), 1);
        assert_eq!(news["hosts"][0]["host"], "far");
        assert_eq!(
            w.news(&[0, w.last()]).unwrap()["hosts"][0]["full"],
            true,
            "and back, all of it"
        );
    }

    #[test]
    fn steps_are_only_for_those_who_ask() {
        let mut w = world();
        let seen = vec![w.last(); 2];
        let step = |name: &str| json!({ "name": name, "summary": "x" });
        let patch = |w: &mut World, patch: Value| {
            w.take(
                0,
                json!({ "type": "session.patched", "paneId": "%1", "patch": patch }),
            );
        };
        patch(&mut w, json!({ "step": step("Read") }));
        assert_eq!((w.waiting(&seen), w.news(&seen)), (None, None));
        assert_eq!((w.stepped(), w.last()), (1, seen[0]));
        let with = |w: &World, seen: &[u64], from: u64| {
            let mut news = w.news(seen);
            w.add_steps(&mut news, seen, from);
            news.map(|mut n| n["hosts"].take())
        };
        let one = json!([{ "host": "", "sessions": [{ "paneId": "%1", "set": { "step": step("Read") } }] }]);
        assert_eq!(with(&w, &seen, 0), Some(one));
        assert_eq!(with(&w, &seen, 1), None);
        assert_eq!(with(&w, &[u64::MAX, seen[1]], 0), None);

        // Together with what else is new, and gone when the turn is over
        patch(
            &mut w,
            json!({ "state": "done", "step": null, "lastWords": "All well" }),
        );
        let both = json!([{ "host": "", "sessions": [{ "paneId": "%1", "set": { "state": "done", "lastWords": "All well" }, "unset": ["step"] }] }]);
        assert_eq!(with(&w, &seen, 1), Some(both));
        let all = with(&w, &[0, 0], w.stepped()).unwrap();
        assert_eq!(all[0]["sessions"][0]["set"]["lastWords"], "All well");

        // A daemon that starts over without them takes them away
        let from = w.stepped();
        let session = json!({ "id": "claude:a", "paneId": "%1", "state": "done", "title": "A" });
        w.take(
            0,
            json!({ "type": "session.updated", "session": session.clone() }),
        );
        let seen = vec![w.last(); 2];
        let gone = json!([{ "host": "", "sessions": [{ "paneId": "%1", "set": {}, "unset": ["lastWords"] }] }]);
        assert_eq!(with(&w, &seen, from), Some(gone));
        let from = w.stepped();
        w.take(0, json!({ "type": "session.updated", "session": session }));
        assert_eq!(w.stepped(), from);
    }

    #[test]
    fn tells_the_whole_shelf_when_it_changed() {
        let mut w = world();
        assert_eq!(w.news(&[0, 0]).unwrap()["hosts"][0].get("shelf"), None);
        let seen = vec![w.last(); 2];
        let shelf = json!([{ "id": "claude:a" }]);
        w.take(0, json!({ "type": "shelf.changed", "shelf": shelf }));
        assert_eq!(w.waiting(&seen), Some(true));
        assert_eq!(w.news(&seen).unwrap()["hosts"][0]["shelf"], shelf);
        assert_eq!(w.news(&[0, 0]).unwrap()["hosts"][0]["shelf"], shelf);
        let seen = vec![w.last(); 2];
        w.take(0, json!({ "type": "shelf.changed", "shelf": shelf }));
        assert_eq!(w.news(&seen), None);
    }

    #[test]
    fn starts_over_when_it_cannot_know() {
        let mut w = world();
        assert_eq!(w.since("e.2"), [2, 2]);
        for at in ["", "e", "other.2", "e.99", "e.x"] {
            assert_eq!(w.since(at), [0, 0], "{at}");
        }
        for n in 0..=GONE {
            let pane = format!("%9{n}");
            w.take(
                0,
                json!({ "type": "session.added", "session": { "paneId": pane } }),
            );
            w.take(0, json!({ "type": "session.removed", "paneId": pane }));
        }
        assert_eq!(w.since("e.2"), [0, 2], "a pane that went is forgotten");
        assert_eq!(w.since(&w.at()), [w.last(); 2]);
    }

    #[test]
    fn a_link_is_told_once() {
        let mut w = world();
        let seen = vec![w.last(); 2];
        w.link(1, Link::Lost, Some("No route to host".into()));
        let after = w.last();
        w.link(1, Link::Lost, Some("No route to host".into()));
        assert_eq!(w.last(), after);
        let hosts = json!([{ "host": "far", "label": "far", "link": "lost", "problem": "No route to host" }]);
        assert_eq!(w.news(&seen).unwrap()["hosts"], hosts);
    }
}
