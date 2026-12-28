//! Saved resets of a usage limit: how many an account has, until when, and what they refill, as
//! far as the agent's own server says it. What the source leaves out stays out.
//!
//! Codex and agy tell through their servers. OpenCode has none. Claude has some (`/limit-reset`),
//! but no channel whose shape is known; see "Saved resets" in `docs/design.md`.

use serde::Serialize;
use serde_json::Value;

use crate::pace::{format_iso, parse_reset};

/// The saved resets of an account.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Resets {
    /// How many can still be used, all kinds together.
    pub available: u32,
    /// Each kind, where the source lists them; it may list fewer than there are.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub list: Vec<Reset>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reset {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// How many of this kind are left.
    pub left: u32,
    /// ISO 8601 UTC.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    /// The limits it refills, and those it does not, by the agent's names for them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub refills: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keeps: Vec<String>,
    /// Whether it can be used now, where the source says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usable: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why_not: Option<String>,
}

/// What became of using one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    /// The limits are refilled.
    Reset,
    /// No limit that it could refill; none was used.
    NothingToReset,
    /// There is none left.
    NoneLeft,
}

fn text(v: &Value, key: &str) -> Option<String> {
    let s = v.get(key)?.as_str()?.trim();
    (!s.is_empty()).then(|| s.to_string())
}

/// `rateLimitResetCredits` of Codex's `account/rateLimits/read`.
pub fn codex(credits: &Value) -> Option<Resets> {
    let available = u32::try_from(credits.get("availableCount")?.as_u64()?).ok()?;
    let list = credits.get("credits").and_then(Value::as_array);
    let list = list.into_iter().flatten().filter_map(|c| {
        (c.get("status")? == "available").then_some(())?;
        Some(Reset {
            id: text(c, "id")?,
            title: text(c, "title"),
            description: text(c, "description"),
            left: 1,
            expires_at: c.get("expiresAt").and_then(Value::as_i64).map(format_iso),
            ..Reset::default()
        })
    });
    Some(Resets {
        available,
        list: soonest_first(list.collect()),
    })
}

/// The `outcome` of Codex's `account/rateLimitResetCredit/consume`.
pub fn codex_outcome(answer: &Value) -> Option<Outcome> {
    match answer.get("outcome")?.as_str()? {
        // The same key again: the first time did it
        "reset" | "alreadyRedeemed" => Some(Outcome::Reset),
        "nothingToReset" => Some(Outcome::NothingToReset),
        "noCredit" => Some(Outcome::NoneLeft),
        _ => None,
    }
}

/// `RetrieveUserQuotaSummary` of agy's server, or the `response` of `ClaimBankedQuotaReset`
/// with its `quotaSummary`. `None` when it says nothing of resets (proto JSON leaves an empty
/// list out, and so does a version that has none).
pub fn agy(answer: &Value) -> Option<Resets> {
    let summary = answer.get("response")?;
    let summary = summary.get("quotaSummary").unwrap_or(summary);
    // Group and name of each limit: two groups have a weekly one
    let limits: Vec<(&str, String)> = summary
        .get("groups")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .flat_map(|g| {
            let group = text(g, "displayName").unwrap_or_default();
            let buckets = g.get("buckets").and_then(Value::as_array);
            buckets.into_iter().flatten().filter_map(move |b| {
                let window = match b.get("window").and_then(Value::as_str) {
                    Some("5h") => "5 hours".to_string(),
                    Some("weekly") => "week".to_string(),
                    _ => text(b, "displayName")?,
                };
                let id = b.get("bucketId")?.as_str()?;
                Some((id, format!("{group}: {window}")))
            })
        })
        .collect();
    let list = summary.get("bankedResets")?.as_array()?;
    let list: Vec<Reset> = list
        .iter()
        .filter_map(|r| {
            let of: Vec<&str> = r
                .get("bucketIds")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let names = |refilled: bool| -> Vec<String> {
                let these = limits.iter().filter(|(id, _)| of.contains(id) == refilled);
                these.map(|(_, name)| name.clone()).collect()
            };
            let usable = r.get("claimable").and_then(Value::as_bool).unwrap_or(false);
            let left = r
                .get("remainingCount")
                .map_or(Some(0), |n| n.as_u64().or_else(|| n.as_str()?.parse().ok()))?;
            Some(Reset {
                id: text(r, "resetId")?,
                title: text(r, "displayLabel"),
                description: None,
                left: u32::try_from(left).ok()?,
                expires_at: text(r, "expireTime")
                    .and_then(|t| parse_reset(&t, 0, None))
                    .map(|t| format_iso(t.epoch)),
                refills: names(true),
                // Without a list of what it refills nothing is known of the others either
                keeps: if of.is_empty() {
                    Vec::new()
                } else {
                    names(false)
                },
                usable: Some(usable),
                why_not: (!usable).then(|| ineligible(r)),
            })
        })
        .filter(|r| r.left > 0)
        .collect();
    Some(Resets {
        available: list.iter().map(|r| r.left).sum(),
        list: soonest_first(list),
    })
}

fn ineligible(reset: &Value) -> String {
    let reason = reset.get("ineligibleReason").and_then(Value::as_str);
    match reason {
        Some(r) if r.ends_with("USAGE_BELOW_THRESHOLD") => "Not enough of the limit is used up yet",
        Some(r) if r.ends_with("PLAN_MANAGER_ONLY") => "Only the manager of the plan can use it",
        _ => "Antigravity does not allow it now",
    }
    .into()
}

/// The one that is lost first comes first; those that stay come last.
fn soonest_first(mut list: Vec<Reset>) -> Vec<Reset> {
    list.sort_by(|a, b| match (&a.expires_at, &b.expires_at) {
        (Some(a), Some(b)) => a.cmp(b),
        (a, b) => b.is_some().cmp(&a.is_some()),
    });
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture(name: &str) -> Value {
        let text = match name {
            "codex" => include_str!("../tests/fixtures/codex_appserver/reset-credits-0.180.json"),
            "agy" => include_str!("../tests/fixtures/agy/quota-banked-resets-1.6.4.json"),
            "agy-none" => include_str!("../tests/fixtures/agy/quota-summary-1.6.4.json"),
            _ => unreachable!(),
        };
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn codex_tells_count_and_details() {
        let r = codex(&fixture("codex")["rateLimitResetCredits"]).unwrap();
        assert_eq!(r.available, 2);
        // Only those that can be used, the first to expire first
        let ids: Vec<_> = r.list.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["credit-soon", "credit-later"]);
        assert_eq!(
            r.list[0].expires_at.as_deref(),
            Some("2027-01-05T00:00:00Z")
        );
        assert_eq!(r.list[0].usable, None);
        // Only the count is known, or nothing at all
        let r = codex(&json!({"availableCount": 3, "credits": null})).unwrap();
        assert_eq!((r.available, r.list.len()), (3, 0));
        assert_eq!(codex(&Value::Null), None);
    }

    #[test]
    fn codex_outcomes() {
        let of = |o: &str| codex_outcome(&json!({"outcome": o}));
        assert_eq!(of("reset"), Some(Outcome::Reset));
        assert_eq!(of("alreadyRedeemed"), Some(Outcome::Reset));
        assert_eq!(of("nothingToReset"), Some(Outcome::NothingToReset));
        assert_eq!(of("noCredit"), Some(Outcome::NoneLeft));
        assert_eq!(of("later"), None);
    }

    #[test]
    fn agy_tells_what_each_refills_and_why_not() {
        let r = agy(&fixture("agy")).unwrap();
        assert_eq!(r.available, 3);
        let (first, second) = (&r.list[0], &r.list[1]);
        assert_eq!(first.id, "reset-5h");
        assert_eq!((first.left, first.usable), (2, Some(true)));
        assert_eq!(first.refills, ["Gemini Models: 5 hours"]);
        assert!(first.keeps.contains(&"Gemini Models: week".to_string()));
        assert_eq!(second.usable, Some(false));
        assert_eq!(
            second.why_not.as_deref(),
            Some("Not enough of the limit is used up yet")
        );
        assert_eq!(second.expires_at, None);
        // The answer to using one has the same summary, one level deeper
        let inner = fixture("agy")["response"].clone();
        assert_eq!(agy(&json!({"response": {"quotaSummary": inner}})), Some(r));
    }

    #[test]
    fn an_account_without_any_says_nothing() {
        assert_eq!(agy(&fixture("agy-none")), None);
    }
}
