//! The OpenAPI document: who may call what is filled in from
//! [`crate::access`], so it cannot differ from what the panel does.

use axum::Json;
use utoipa::openapi::path::{Operation, PathItem};
use utoipa::openapi::security::{
    ApiKey, ApiKeyValue, HttpAuthScheme, HttpBuilder, SecurityRequirement, SecurityScheme,
};
use utoipa::openapi::{Components, OpenApi};

use crate::access::{Caller, Opening, Reach, opening};
use crate::error::ErrorBody;
use crate::{ApiResult, COOKIE_NAME};

/// Endpoints that answer before anyone has signed in.
const PUBLIC: &[&str] = &[
    "GET /api/healthz",
    "GET /api/setup",
    "POST /api/setup/begin",
    "POST /api/setup/complete",
    "POST /api/recover/begin",
    "POST /api/recover/complete",
    "POST /api/auth/login",
    "POST /api/auth/login/passkey",
];

const SESSION: &str = "session";
const TOKEN: &str = "token";

/// Writes into each operation how it can be called.
pub(crate) fn add_access(doc: &mut OpenApi) {
    let components = doc.components.get_or_insert_with(Components::new);
    components.add_security_scheme(
        SESSION,
        SecurityScheme::ApiKey(ApiKey::Cookie(ApiKeyValue::with_description(
            COOKIE_NAME,
            "Set by signing in to the panel in a browser.",
        ))),
    );
    components.add_security_scheme(
        TOKEN,
        SecurityScheme::Http(
            HttpBuilder::new()
                .scheme(HttpAuthScheme::Bearer)
                .description(Some(
                    "An API token from Settings (ADR-0034). The names after it are the \
                     rights the token needs.",
                ))
                .build(),
        ),
    );
    for (path, item) in &mut doc.paths.paths {
        for (method, operation) in operations(item) {
            describe(method, path, operation);
        }
    }
}

fn operations(item: &mut PathItem) -> impl Iterator<Item = (&'static str, &mut Operation)> {
    [
        ("GET", item.get.as_mut()),
        ("PUT", item.put.as_mut()),
        ("POST", item.post.as_mut()),
        ("DELETE", item.delete.as_mut()),
    ]
    .into_iter()
    .filter_map(|(method, operation)| Some((method, operation?)))
}

fn describe(method: &str, path: &str, operation: &mut Operation) {
    if PUBLIC.contains(&format!("{method} {path}").as_str()) {
        operation.security = Some(vec![SecurityRequirement::default()]);
        return;
    }
    let mut allowed = vec![SecurityRequirement::new(SESSION, [""; 0])];
    let note = match opening(method, path) {
        Some(open) => {
            let rights = open.right.iter().map(|r| r.as_str());
            allowed.push(SecurityRequirement::new(TOKEN, rights));
            token_note(open)
        }
        None => "API tokens cannot use this.".to_owned(),
    };
    operation.security = Some(allowed);
    operation.description = Some(match operation.description.take() {
        Some(text) if !text.is_empty() => format!("{text}\n\n{note}"),
        _ => note,
    });
}

fn token_note(open: &Opening) -> String {
    let right = match open.right {
        Some(r) => format!("API tokens need the right `{}`", r.as_str()),
        None => "Every API token can use this".to_owned(),
    };
    match open.reach {
        Reach::App => format!("{right} on this app."),
        Reach::Server => format!("{right} on every app."),
        Reach::Listed => {
            format!("{right}. One that is limited to some apps gets only what belongs to them.")
        }
    }
}

/// The description of this API that you are reading, as this version of
/// the panel answers it.
#[utoipa::path(get, path = "/api/openapi.json", tag = "system",
    responses((status = 200, body = Object, description = "OpenAPI 3.1"),
        (status = 401, body = ErrorBody)))]
pub(crate) async fn openapi_document(_auth: Caller) -> ApiResult<Json<OpenApi>> {
    Ok(Json(crate::openapi()))
}
