//! Which requests are let in, and the security headers of every answer.

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::{Config, apps, auth};

// WebAssembly decodes the terminal's Sixel images; it allows no eval
const PAGE_CSP: &str = "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; font-src 'self'; \
     img-src 'self' data:; connect-src 'self'; manifest-src 'self'; base-uri 'none'; \
     form-action 'none'; frame-ancestors 'none'";
/// What the daemon serves can come from a transcript (an SVG, say). Opened on
/// its own it must not run as our page.
const API_CSP: &str = "default-src 'none'; sandbox; frame-ancestors 'none'";

pub async fn check(State(config): State<Arc<Config>>, mut req: Request, next: Next) -> Response {
    let api = ["/v1/", "/term/", "/app/"]
        .iter()
        .any(|start| req.uri().path().starts_with(start));
    let mut response = match refusal(&config, req.method(), req.uri().path(), req.headers()) {
        Some(reason) => {
            tracing::warn!(method = %req.method(), path = req.uri().path(), reason, "refused");
            (StatusCode::FORBIDDEN, reason).into_response()
        }
        // A token is never looked at beside a session: it alone says who asks
        None if apps::bearer(req.headers()).is_some() => {
            let token = apps::bearer(req.headers()).unwrap_or_default().to_string();
            match apps::authenticate(&config, &token).await {
                Ok(app) if for_apps(&req) => {
                    req.extensions_mut().insert(app);
                    next.run(req).await
                }
                Ok(_) => StatusCode::NOT_FOUND.into_response(),
                Err(answer) => answer,
            }
        }
        None if req.uri().path() == PAIR => next.run(req).await,
        None if req.uri().path().starts_with("/app/") => {
            (StatusCode::UNAUTHORIZED, "This app is not connected.").into_response()
        }
        None if config.login.is_some()
            && !auth::public(req.uri().path())
            && auth::session(&config, req.headers()).is_none() =>
        {
            auth::challenge(&req)
        }
        None => next.run(req).await,
    };
    let headers = response.headers_mut();
    let mut set = |name: HeaderName, value| headers.insert(name, HeaderValue::from_static(value));
    set(
        header::CONTENT_SECURITY_POLICY,
        if api { API_CSP } else { PAGE_CSP },
    );
    set(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    set(header::REFERRER_POLICY, "no-referrer");
    set(
        HeaderName::from_static("cross-origin-resource-policy"),
        "same-origin",
    );
    response
}

/// Trades a code for a token, so it cannot ask for one.
const PAIR: &str = "/app/v1/pair";

/// The page, its sign-in and the terminals are not for apps. A connection that
/// stays open is made where it ends with the app's token.
fn for_apps(req: &Request) -> bool {
    let path = req.uri().path();
    let upgrade = req.headers().contains_key(header::UPGRADE);
    path.starts_with("/app/v1") && path != PAIR || path.starts_with("/v1/") && !upgrade
}

/// Why a request is refused, `None` when it is fine.
fn refusal(
    config: &Config,
    method: &Method,
    path: &str,
    headers: &HeaderMap,
) -> Option<&'static str> {
    let text = |name: HeaderName| {
        // Two of a kind would let us check one and a proxy mean the other
        let mut values = headers.get_all(name).iter();
        match (values.next(), values.next()) {
            (Some(value), None) => value.to_str().ok(),
            _ => None,
        }
    };
    let Some(host) = text(header::HOST) else {
        return Some("no host");
    };
    // A foreign name that resolves to us (DNS rebinding) is another origin's page
    if !serves(config, host) {
        return Some("unknown host");
    }
    // With a sign-in of our own the header is only what a client claims
    if config.login.is_none() && !config.users.is_empty() {
        let user = text(HeaderName::from_static("remote-user"));
        if !user.is_some_and(|user| config.users.iter().any(|u| u == user)) {
            return Some("user not allowed");
        }
    }
    // Browsers send Origin with each POST and WebSocket, and no page can forge it.
    // CORS does not cover WebSockets, so a foreign page could open one otherwise.
    let changes = method != Method::GET && method != Method::HEAD;
    // A browser adds no token by itself, so with one no foreign page is behind it
    let own = path == PAIR || apps::bearer(headers).is_some();
    if !own && (changes || headers.contains_key(header::UPGRADE)) {
        let origin = text(header::ORIGIN).and_then(|o| o.split_once("://"));
        if !origin.is_some_and(|(_, from)| from.eq_ignore_ascii_case(host)) {
            return Some("foreign origin");
        }
    }
    None
}

fn serves(config: &Config, host: &str) -> bool {
    let name = match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => host,
    };
    ["localhost", "127.0.0.1", "[::1]"].contains(&name)
        || config.hosts.iter().any(|h| h.eq_ignore_ascii_case(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(users: &[&str]) -> Config {
        Config {
            daemon: "/nonexistent".into(),
            tmux: None,
            hosts: vec!["agents.example.org".into()],
            users: users.iter().map(|u| u.to_string()).collect(),
            login: None,
            app_sign_in: false,
            apps: None,
            push: None,
            remotes: Vec::new(),
            font: Vec::new(),
            keys: None,
            speech: None,
            moves: None,
            name: None,
            unnamed: None,
            looks: Default::default(),
            peer: None,
        }
    }

    fn headers(list: &[(&'static str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in list {
            map.append(*name, value.parse().unwrap());
        }
        map
    }

    #[test]
    fn only_known_hosts() {
        let c = config(&[]);
        let get = |host| refusal(&c, &Method::GET, "/", &headers(&[("host", host)]));
        assert_eq!(get("agents.example.org"), None);
        assert_eq!(get("Agents.example.org:8443"), None);
        assert_eq!(get("localhost:8080"), None);
        assert_eq!(get("[::1]:8080"), None);
        assert_eq!(get("evil.example"), Some("unknown host"));
        assert_eq!(get("agents.example.org.evil.example"), Some("unknown host"));
        assert_eq!(
            refusal(&c, &Method::GET, "/", &HeaderMap::new()),
            Some("no host")
        );
    }

    #[test]
    fn changes_and_sockets_need_our_origin() {
        let c = config(&[]);
        let host = ("host", "agents.example.org");
        let ours = ("origin", "https://agents.example.org");
        let foreign = ("origin", "https://evil.example");
        let upgrade = ("upgrade", "websocket");
        let no = Some("foreign origin");
        assert_eq!(
            refusal(&c, &Method::POST, "/", &headers(&[host, ours])),
            None
        );
        assert_eq!(refusal(&c, &Method::POST, "/", &headers(&[host])), no);
        assert_eq!(
            refusal(&c, &Method::POST, "/", &headers(&[host, foreign])),
            no
        );
        assert_eq!(
            refusal(
                &c,
                &Method::POST,
                "/",
                &headers(&[host, ("origin", "null")])
            ),
            no
        );
        assert_eq!(
            refusal(&c, &Method::GET, "/", &headers(&[host, upgrade])),
            no
        );
        assert_eq!(
            refusal(&c, &Method::GET, "/", &headers(&[host, upgrade, foreign])),
            no
        );
        assert_eq!(
            refusal(&c, &Method::GET, "/", &headers(&[host, upgrade, ours])),
            None
        );
    }

    #[test]
    fn only_allowed_users() {
        let c = config(&["alice"]);
        let host = ("host", "localhost");
        let no = Some("user not allowed");
        let get = |list: &[_]| refusal(&c, &Method::GET, "/", &headers(list));
        assert_eq!(get(&[host, ("remote-user", "alice")]), None);
        assert_eq!(get(&[host]), no);
        assert_eq!(get(&[host, ("remote-user", "")]), no);
        assert_eq!(get(&[host, ("remote-user", "bob")]), no);
        assert_eq!(
            get(&[host, ("remote-user", "alice"), ("remote-user", "bob")]),
            no
        );
    }
}
