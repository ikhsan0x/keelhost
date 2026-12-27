//! Response headers and cross-site request protection.

use axum::extract::{Request, State};
use axum::http::header::{self, HeaderMap, HeaderName, HeaderValue};
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use data_encoding::BASE64;
use sha2::{Digest, Sha256};

use crate::ApiError;
use crate::access::bearer;

/// The inline style SvelteKit puts on its route announcer, the hidden live
/// region that tells screen readers about a navigation. It is the only
/// inline style the UI may use; `apps/web/scripts/check-csp-styles.ts`
/// fails CI when the built bundle has any other or this one changes.
pub(crate) const SVELTEKIT_ANNOUNCER_STYLE: &str = "position: absolute; left: 0; top: 0; clip: rect(0 0 0 0); clip-path: inset(50%); overflow: hidden; white-space: nowrap; width: 1px; height: 1px";

fn sha256_source(text: &str) -> String {
    format!(
        "'sha256-{}'",
        BASE64.encode(&Sha256::digest(text.as_bytes()))
    )
}

/// Builds the Content-Security-Policy. Inline scripts in the SPA shell are
/// allowed by hash only, and the one inline style attribute SvelteKit sets
/// (`'unsafe-hashes'` limits it to that exact style); nothing else may run
/// inline.
pub(crate) fn content_security_policy(shell_html: Option<&str>) -> String {
    let hashes: Vec<String> = shell_html
        .map(inline_scripts)
        .unwrap_or_default()
        .iter()
        .map(|s| sha256_source(s))
        .collect();
    let script_src = std::iter::once("'self'".to_owned())
        .chain(hashes)
        .collect::<Vec<_>>()
        .join(" ");
    [
        "default-src 'self'".to_owned(),
        format!("script-src {script_src}"),
        format!(
            "style-src 'self' 'unsafe-hashes' {}",
            sha256_source(SVELTEKIT_ANNOUNCER_STYLE)
        ),
        "img-src 'self' data:".to_owned(),
        "connect-src 'self'".to_owned(),
        "object-src 'none'".to_owned(),
        "base-uri 'none'".to_owned(),
        "form-action 'self'".to_owned(),
        "frame-ancestors 'none'".to_owned(),
    ]
    .join("; ")
}

/// Bodies of `<script>` elements without a `src` attribute.
fn inline_scripts(html: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = html;
    while let Some(start) = rest.find("<script") {
        rest = &rest[start..];
        let Some(open_end) = rest.find('>') else {
            break;
        };
        let tag = &rest[..open_end];
        let body_start = open_end + 1;
        let Some(close) = rest[body_start..].find("</script>") else {
            break;
        };
        if !tag.contains(" src=") {
            out.push(rest[body_start..body_start + close].to_owned());
        }
        rest = &rest[body_start + close..];
    }
    out
}

fn set(headers: &mut HeaderMap, name: HeaderName, value: &'static str) {
    headers.insert(name, HeaderValue::from_static(value));
}

/// Adds security headers to every response.
pub(crate) async fn headers(State(csp): State<HeaderValue>, req: Request, next: Next) -> Response {
    let api = req.uri().path().starts_with("/api/");
    let mut resp = next.run(req).await;
    let h = resp.headers_mut();
    h.insert(header::CONTENT_SECURITY_POLICY, csp);
    set(h, header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    set(h, header::REFERRER_POLICY, "no-referrer");
    set(h, header::X_FRAME_OPTIONS, "DENY");
    set(
        h,
        HeaderName::from_static("cross-origin-opener-policy"),
        "same-origin",
    );
    set(
        h,
        HeaderName::from_static("cross-origin-resource-policy"),
        "same-origin",
    );
    set(
        h,
        HeaderName::from_static("permissions-policy"),
        "camera=(), microphone=(), geolocation=(), payment=()",
    );
    if api {
        set(h, header::CACHE_CONTROL, "no-store");
    }
    resp
}

/// True when a state-changing request plainly comes from our own pages.
///
/// Browsers send `Origin` on every cross-site and same-site POST and
/// `Sec-Fetch-Site` on all modern requests. The cookie is also
/// `SameSite=Strict`; this check is the second layer.
pub(crate) fn same_origin(headers: &HeaderMap) -> bool {
    let get = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    if let Some(origin) = get("origin") {
        let Some(host) = get("host") else {
            return false;
        };
        return origin == format!("https://{host}") || origin == format!("http://{host}");
    }
    get("sec-fetch-site") == Some("same-origin")
}

/// True when a script sends an API token. A browser never adds one by
/// itself, so there is nothing to forge; but no page may use one either,
/// whichever site it comes from, so requests a browser marks as sent by a
/// page still go through [`same_origin`].
fn from_a_script(headers: &HeaderMap) -> bool {
    bearer(headers).is_some()
        && !headers.contains_key(header::ORIGIN)
        && !headers.contains_key("sec-fetch-site")
}

/// Rejects cross-site state-changing requests to the API.
pub(crate) async fn origin_guard(req: Request, next: Next) -> Response {
    let safe = matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);
    let trusted = same_origin(req.headers()) || from_a_script(req.headers());
    if !safe && req.uri().path().starts_with("/api/") && !trusted {
        return ApiError::Forbidden("cross-site request refused").into_response();
    }
    next.run(req).await
}

/// JSON 404 for unknown API paths, so they never fall through to the SPA.
pub(crate) async fn api_not_found() -> Response {
    (StatusCode::NOT_FOUND, ApiError::NotFound).into_response()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn csp_hashes_only_inline_scripts() {
        let html = r#"<script src="/a.js"></script><script>alert(1)</script>"#;
        let csp = content_security_policy(Some(html));
        let expected = BASE64.encode(&Sha256::digest(b"alert(1)"));
        assert!(csp.contains(&format!("script-src 'self' 'sha256-{expected}';")));
        assert_eq!(csp.matches("sha256-").count(), 2);
        assert!(csp.contains("frame-ancestors 'none'"));
        assert!(!content_security_policy(None).contains("script-src 'self' 'sha256"));
    }

    #[test]
    fn style_src_allows_only_the_announcer_style() {
        let csp = content_security_policy(None);
        // The hash Chromium reported for the refused announcer style on a
        // real server (Vultr e2e run, 2026-12-19).
        assert!(csp.contains(
            "style-src 'self' 'unsafe-hashes' 'sha256-S8qMpvofolR8Mpjy4kQvEm7m1q8clzU4dfDH0AmvZjo=';"
        ));
        assert!(!csp.contains("'unsafe-inline'"));
    }

    #[test]
    fn a_token_does_not_open_the_api_to_pages() {
        let mut h = HeaderMap::new();
        h.insert("host", HeaderValue::from_static("panel.example.com"));
        assert!(!from_a_script(&h));
        h.insert(
            "authorization",
            HeaderValue::from_static("Bearer keelhost_abc"),
        );
        assert!(from_a_script(&h));
        for (name, value) in [
            ("origin", "https://evil.example"),
            ("sec-fetch-site", "cross-site"),
        ] {
            let mut page = h.clone();
            page.insert(name, HeaderValue::from_static(value));
            assert!(!from_a_script(&page) && !same_origin(&page), "{name}");
        }
    }

    #[test]
    fn origin_rules() {
        let mut h = HeaderMap::new();
        h.insert("host", HeaderValue::from_static("panel.example.com"));
        assert!(!same_origin(&h), "no Origin and no Sec-Fetch-Site");
        h.insert("origin", HeaderValue::from_static("https://evil.example"));
        assert!(!same_origin(&h));
        h.insert(
            "origin",
            HeaderValue::from_static("https://panel.example.com"),
        );
        assert!(same_origin(&h));
        let mut h = HeaderMap::new();
        h.insert("sec-fetch-site", HeaderValue::from_static("same-origin"));
        assert!(same_origin(&h));
        h.insert("sec-fetch-site", HeaderValue::from_static("cross-site"));
        assert!(!same_origin(&h));
    }
}
