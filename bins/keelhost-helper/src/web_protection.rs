//! What Caddy does with a request before it reaches an app (ADR-0029).

use kh_protocol::{IpNet, WebProtection};
use serde_json::{Value, json};

/// Files that end up in a site's folder by accident and give away
/// passwords or the whole source. Matching ignores case, after Caddy has
/// decoded the path and resolved `..`. `/.well-known/` stays reachable.
pub const HIDDEN: &[&str] = &[
    "*/.env",
    "*/.env.*",
    "*/.git",
    "*/.git/*",
    "*/.svn/*",
    "*/.hg/*",
    "*/.aws/*",
    "*/.ssh/*",
    "*/.docker/*",
    "*/.htpasswd",
    "*/.npmrc",
    "*/.DS_Store",
];

/// Half a year. Browsers then ask for this host over HTTPS only.
const HSTS: &str = "max-age=15552000";

/// Limits of the whole Caddy server, for clients that open many connections
/// and send almost nothing. Uploads and downloads may take as long as they
/// need: only the request's head has to arrive in time.
pub const SERVER_LIMITS: &[(&str, &str)] = &[
    ("read_header_timeout", "10s"),
    ("idle_timeout", "2m"),
    ("max_header_bytes", "65536"),
];

/// Puts the owner's protections in front of `proxy`, the handler that
/// passes requests to the app.
pub fn handlers(protection: &WebProtection, proxy: Value) -> Value {
    let mut routes = Vec::new();
    if !protection.allow_from.is_empty() {
        let ranges: Vec<String> = protection.allow_from.iter().map(IpNet::to_string).collect();
        routes.push(json!({
            "match": [{ "not": [{ "remote_ip": { "ranges": ranges } }] }],
            "handle": [refuse(403)],
            "terminal": true
        }));
    }
    if protection.enabled {
        routes.push(json!({
            "match": [{ "path": HIDDEN }],
            "handle": [refuse(404)],
            "terminal": true
        }));
    }
    if routes.is_empty() {
        return json!([proxy]);
    }
    let mut last = if protection.enabled {
        headers()
    } else {
        Vec::new()
    };
    last.push(proxy);
    routes.push(json!({ "handle": last }));
    json!([{ "handler": "subroute", "routes": routes }])
}

fn refuse(status: u16) -> Value {
    json!({ "handler": "static_response", "status_code": status })
}

/// Each header is added only when the app did not send it, so an app that
/// decides for itself is left alone.
fn headers() -> Vec<Value> {
    let missing = |name: &str, value: &str| {
        json!({
            "handler": "headers",
            "response": {
                "set": { name: [value] },
                "require": { "headers": { name: null } }
            }
        })
    };
    vec![
        missing("Strict-Transport-Security", HSTS),
        missing("X-Content-Type-Options", "nosniff"),
        json!({
            "handler": "headers",
            "response": { "delete": ["Server", "X-Powered-By"], "deferred": true }
        }),
    ]
}

/// The value as Caddy's JSON wants it: durations are text, sizes numbers.
pub fn limit_json(value: &str) -> Value {
    value
        .parse::<u64>()
        .map_or_else(|_| json!(value), |n| json!(n))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn protection(enabled: bool, from: &[&str]) -> WebProtection {
        WebProtection {
            enabled,
            allow_from: from.iter().map(|n| IpNet::parse(n).unwrap()).collect(),
        }
    }

    #[test]
    fn without_protection_the_route_is_only_the_proxy() {
        let proxy = json!({"handler": "reverse_proxy"});
        assert_eq!(
            handlers(&protection(false, &[]), proxy.clone()),
            json!([proxy])
        );
    }

    #[test]
    fn strangers_are_refused_before_anything_else() {
        let got = handlers(
            &protection(true, &["203.0.113.7", "2001:db8::/32"]),
            json!({"handler": "reverse_proxy"}),
        );
        let routes = got[0]["routes"].as_array().unwrap();
        assert_eq!(routes.len(), 3);
        assert_eq!(
            routes[0]["match"][0]["not"][0]["remote_ip"]["ranges"],
            json!(["203.0.113.7", "2001:db8::/32"])
        );
        assert_eq!(routes[0]["handle"][0]["status_code"], 403);
        assert_eq!(routes[1]["handle"][0]["status_code"], 404);
        let last = routes[2]["handle"].as_array().unwrap();
        assert_eq!(last.last().unwrap()["handler"], "reverse_proxy");
        // Only the addresses, without touching the app's answers.
        let got = handlers(&protection(false, &["203.0.113.7"]), json!({}));
        assert_eq!(got[0]["routes"].as_array().unwrap().len(), 2);
        assert_eq!(got[0]["routes"][1]["handle"], json!([{}]));
    }

    #[test]
    fn new_servers_start_with_the_same_limits() {
        let bootstrap: Value =
            serde_json::from_str(include_str!("../../../packaging/caddy/bootstrap.json")).unwrap();
        let server = &bootstrap["apps"]["http"]["servers"]["keelhost"];
        for (name, value) in SERVER_LIMITS {
            assert_eq!(server[*name], limit_json(value), "{name}");
        }
    }
}
