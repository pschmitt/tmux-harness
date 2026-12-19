//! Numbers from Home Assistant's REST API, for the `usage` overrides of the
//! config: `GET {url}/api/states/{entity_id}` with a bearer token.
//!
//! The daemon asks only while a client wants usage. [`HaCache`] keeps the
//! answer of each entity for a minute, lets one request per entity be in
//! flight, and backs off after errors. The token is read from its file for
//! each request and appears in no error, log line or cache.

use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long an answer is served without asking again.
pub const CACHE_FOR: Duration = Duration::from_secs(60);
/// How long a request may take.
const TIMEOUT: Duration = Duration::from_secs(5);
/// How long the last good value outlives failing requests.
const STALE_AFTER: Duration = Duration::from_secs(600);
/// The longest wait between attempts after errors.
const MAX_BACKOFF: Duration = Duration::from_secs(960);

/// Why a request failed. The text names the kind, never the URL or token.
#[derive(Debug, PartialEq, Eq)]
pub enum HaError {
    /// The entity id is not `domain.object_id`.
    BadEntity,
    /// The token file cannot be read or is empty.
    Token,
    /// Home Assistant answered with this status.
    Status(u16),
    /// No connection, a timeout, or a reply that is not understood.
    Transport,
}

impl fmt::Display for HaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadEntity => f.write_str("bad entity id"),
            Self::Token => f.write_str("cannot read the token file"),
            Self::Status(s) => write!(f, "status {s}"),
            Self::Transport => f.write_str("request failed"),
        }
    }
}

fn valid_entity(id: &str) -> bool {
    let part = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    };
    id.split_once('.').is_some_and(|(d, o)| part(d) && part(o))
}

/// The numeric state of `entity`: `Ok(None)` when it is `unavailable`,
/// `unknown` or not a number.
pub fn fetch_state(url: &str, token_file: &Path, entity: &str) -> Result<Option<f64>, HaError> {
    if !valid_entity(entity) {
        return Err(HaError::BadEntity);
    }
    let token = std::fs::read_to_string(token_file).map_err(|_| HaError::Token)?;
    let token = token.trim();
    if token.is_empty() || token.contains(['\r', '\n']) {
        return Err(HaError::Token);
    }
    // The ring provider lacks post-quantum key exchange, which a request to
    // a Home Assistant does not need; it spares us aws-lc and cmake.
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let tls = ureq::tls::TlsConfig::builder()
        .unversioned_rustls_crypto_provider(Arc::new(provider))
        .build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(TIMEOUT))
        .http_status_as_error(false)
        .max_redirects(0)
        .proxy(None)
        .build()
        .into();
    let mut response = agent
        .get(format!("{}/api/states/{entity}", url.trim_end_matches('/')))
        .header("Authorization", format!("Bearer {token}"))
        .header("Accept", "application/json")
        .call()
        .map_err(|_| HaError::Transport)?;
    let status = response.status().as_u16();
    if status != 200 {
        return Err(HaError::Status(status));
    }
    let body = response
        .body_mut()
        .with_config()
        .limit(1 << 20)
        .read_to_string()
        .map_err(|_| HaError::Transport)?;
    parse_state(&body)
}

/// The numeric `state` of a `/api/states/` reply.
pub fn parse_state(body: &str) -> Result<Option<f64>, HaError> {
    let v: serde_json::Value = serde_json::from_str(body).map_err(|_| HaError::Transport)?;
    let state = v
        .get("state")
        .and_then(|s| s.as_str())
        .ok_or(HaError::Transport)?;
    Ok(state.trim().parse::<f64>().ok().filter(|n| n.is_finite()))
}

#[derive(Default)]
struct Entry {
    value: Option<f64>,
    /// When the last request succeeded.
    ok_at: Option<Instant>,
    /// When the last request ended, either way.
    asked_at: Option<Instant>,
    retry_at: Option<Instant>,
    fails: u32,
    in_flight: bool,
}

/// What the daemon knows of the entities it asked for.
#[derive(Default)]
pub struct HaCache {
    entries: HashMap<String, Entry>,
}

impl HaCache {
    /// The entities among `wanted` that need a request now; they are marked
    /// in flight until [`record`](Self::record) (or [`abandon`](Self::abandon))
    /// is called for them.
    pub fn plan(&mut self, wanted: &[String], now: Instant) -> Vec<String> {
        let mut out = Vec::new();
        for id in wanted {
            let e = self.entries.entry(id.clone()).or_default();
            let fresh = e
                .asked_at
                .is_some_and(|t| now.duration_since(t) < CACHE_FOR);
            let waiting = e.retry_at.is_some_and(|t| now < t);
            if !e.in_flight && !fresh && !waiting && !out.contains(id) {
                e.in_flight = true;
                out.push(id.clone());
            }
        }
        out
    }

    /// Stores the outcome of a request.
    pub fn record(&mut self, id: &str, now: Instant, result: Result<Option<f64>, HaError>) {
        let e = self.entries.entry(id.to_string()).or_default();
        e.in_flight = false;
        e.asked_at = Some(now);
        match result {
            Ok(v) => {
                e.value = v;
                e.ok_at = Some(now);
                e.fails = 0;
                e.retry_at = None;
            }
            Err(err) => {
                e.fails = e.fails.saturating_add(1);
                let wait = CACHE_FOR
                    .saturating_mul(1 << e.fails.min(4))
                    .min(MAX_BACKOFF);
                e.retry_at = Some(now + wait);
                tracing::debug!(entity = id, error = %err, "home assistant request failed");
            }
        }
    }

    /// Lets the entity be planned again (the request was not made).
    pub fn abandon(&mut self, id: &str) {
        if let Some(e) = self.entries.get_mut(id) {
            e.in_flight = false;
        }
    }

    /// The last good value, unless errors kept it from refreshing for ten
    /// minutes.
    pub fn value(&self, id: &str, now: Instant) -> Option<f64> {
        let e = self.entries.get(id)?;
        let ok = e.ok_at?;
        (now.duration_since(ok) < STALE_AFTER)
            .then_some(e.value)
            .flatten()
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use super::*;

    /// A one-thread HTTP server that answers every request with `reply`
    /// (status, body) and records the requests' text.
    struct Fake {
        url: String,
        hits: Arc<AtomicUsize>,
        requests: Arc<Mutex<Vec<String>>>,
    }

    fn fake(status: u16, body: &'static str) -> Fake {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (h, r) = (hits.clone(), requests.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { return };
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).unwrap_or(0);
                r.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&buf[..n]).into());
                h.fetch_add(1, Ordering::SeqCst);
                let reply = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(reply.as_bytes());
            }
        });
        Fake {
            url,
            hits,
            requests,
        }
    }

    fn token_file(dir: &Path) -> std::path::PathBuf {
        let p = dir.join("token");
        std::fs::write(&p, "s3cr3t-test-token\n").unwrap();
        p
    }

    #[test]
    fn sends_the_bearer_token_and_parses_the_state() {
        let dir = tempfile::tempdir().unwrap();
        let server = fake(
            200,
            r#"{"entity_id":"sensor.x","state":"12.5","attributes":{}}"#,
        );
        let v = fetch_state(&server.url, &token_file(dir.path()), "sensor.example_pace");
        assert_eq!(v, Ok(Some(12.5)));
        let requests = server.requests.lock().unwrap();
        let req = &requests[0];
        assert!(
            req.starts_with("GET /api/states/sensor.example_pace HTTP/1.1"),
            "{req}"
        );
        let lower = req.to_ascii_lowercase();
        assert!(
            lower.contains("authorization: bearer s3cr3t-test-token\r\n"),
            "{req}"
        );
    }

    #[test]
    fn unavailable_and_non_numeric_states_are_none() {
        for body in [
            r#"{"state":"unavailable"}"#,
            r#"{"state":"unknown"}"#,
            r#"{"state":"abc"}"#,
            r#"{"state":"nan"}"#,
        ] {
            assert_eq!(parse_state(body), Ok(None), "{body}");
        }
        assert_eq!(parse_state(r#"{"state":"-4"}"#), Ok(Some(-4.0)));
        assert_eq!(parse_state("not json"), Err(HaError::Transport));
        assert_eq!(parse_state("{}"), Err(HaError::Transport));
    }

    #[test]
    fn errors_name_no_secret() {
        let dir = tempfile::tempdir().unwrap();
        let tok = token_file(dir.path());
        let denied = fake(401, r#"{"message":"401: Unauthorized"}"#);
        let err = fetch_state(&denied.url, &tok, "sensor.x").unwrap_err();
        assert_eq!(err, HaError::Status(401));
        for e in [
            err,
            fetch_state(&denied.url, &dir.path().join("none"), "sensor.x").unwrap_err(),
            fetch_state(&denied.url, &tok, "../etc/passwd").unwrap_err(),
            fetch_state("http://127.0.0.1:1", &tok, "sensor.x").unwrap_err(),
        ] {
            let text = format!("{e} {e:?}");
            assert!(
                !text.contains("s3cr3t") && !text.contains("127.0.0.1"),
                "{text}"
            );
        }
        // The path is not requested for a bad entity
        assert_eq!(denied.hits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn cache_answers_for_a_minute_with_one_request() {
        let mut cache = HaCache::default();
        let id = vec!["sensor.a".to_string()];
        let t0 = Instant::now();
        assert_eq!(cache.plan(&id, t0), id);
        // In flight: nobody else asks
        assert!(cache.plan(&id, t0).is_empty());
        cache.record("sensor.a", t0, Ok(Some(7.0)));
        let soon = t0 + Duration::from_secs(59);
        assert!(cache.plan(&id, soon).is_empty());
        assert_eq!(cache.value("sensor.a", soon), Some(7.0));
        let later = t0 + Duration::from_secs(61);
        assert_eq!(cache.plan(&id, later), id);
    }

    #[test]
    fn unavailable_is_cached_too_and_clears_the_value() {
        let mut cache = HaCache::default();
        let id = vec!["sensor.a".to_string()];
        let t0 = Instant::now();
        cache.plan(&id, t0);
        cache.record("sensor.a", t0, Ok(Some(1.0)));
        let t1 = t0 + Duration::from_secs(61);
        cache.plan(&id, t1);
        cache.record("sensor.a", t1, Ok(None));
        assert_eq!(cache.value("sensor.a", t1), None);
        assert!(cache.plan(&id, t1 + Duration::from_secs(30)).is_empty());
    }

    #[test]
    fn errors_back_off_and_keep_the_last_value_for_a_while() {
        let mut cache = HaCache::default();
        let id = vec!["sensor.a".to_string()];
        let t0 = Instant::now();
        cache.plan(&id, t0);
        cache.record("sensor.a", t0, Ok(Some(3.0)));
        let t1 = t0 + Duration::from_secs(61);
        cache.plan(&id, t1);
        cache.record("sensor.a", t1, Err(HaError::Transport));
        // First failure: wait two minutes
        assert!(cache.plan(&id, t1 + Duration::from_secs(61)).is_empty());
        assert_eq!(cache.value("sensor.a", t1), Some(3.0));
        let t2 = t1 + Duration::from_secs(121);
        assert_eq!(cache.plan(&id, t2), id);
        cache.record("sensor.a", t2, Err(HaError::Status(500)));
        // Second: four minutes
        assert!(cache.plan(&id, t2 + Duration::from_secs(200)).is_empty());
        // The last good value expires after ten minutes without success
        assert_eq!(cache.value("sensor.a", t0 + Duration::from_secs(601)), None);
        // A success resets the back-off
        let t3 = t2 + Duration::from_secs(241);
        assert_eq!(cache.plan(&id, t3), id);
        cache.record("sensor.a", t3, Ok(Some(5.0)));
        assert_eq!(cache.plan(&id, t3 + Duration::from_secs(61)), id);
    }
}
