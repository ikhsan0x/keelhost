//! Apps from a template (ADR-0026): one request creates the app, its
//! volume, its database and what its first start needs, and deploys it.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use kh_core::{JobKind, RiskLevel, Source, Template};
use kh_deploy::{WORDPRESS_SETUP, env_scope};
use kh_protocol::EnvValue;
use kh_store::apps::NewApp;
use serde::Deserialize;
use utoipa::ToSchema;

use crate::access::Caller;
use crate::apps::{AppView, Limits, VolumeBody, check_leftover, slug, validate_domains, view};
use crate::databases::{self, DatabaseBody, Engine};
use crate::error::ErrorBody;
use crate::jobs::enqueue;
use crate::{ApiError, ApiResult, AppState};

/// WordPress itself takes about 80 MiB, a few plugins as much again.
const MIN_SITE_MIB: u32 = 512;
const MIN_PASSWORD: usize = 12;

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateWordpress {
    /// Name of the app: lowercase letters, digits and single dashes.
    pub(crate) slug: String,
    /// The first one becomes the address of the site.
    pub(crate) domains: Vec<String>,
    pub(crate) title: String,
    /// Login name of the administrator: 3 to 60 letters, digits and `._@-`.
    pub(crate) admin_user: String,
    pub(crate) admin_email: String,
    /// At least 12 characters. Kept, encrypted, only until the site is live.
    pub(crate) admin_password: String,
    #[serde(default)]
    pub(crate) limits: Option<Limits>,
    /// Size of the volume with the site's files, at least 512 MiB.
    pub(crate) volume_mib: u32,
    /// Size of the database's volume, at least 512 MiB.
    pub(crate) database_mib: u32,
    /// Memory limit of the database.
    pub(crate) database_memory_mib: u32,
}

impl std::fmt::Debug for CreateWordpress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CreateWordpress")
            .field("slug", &self.slug)
            .finish_non_exhaustive()
    }
}

/// A plain address, as WordPress accepts it: it drops others silently.
fn is_email(raw: &str) -> bool {
    let Some((name, host)) = raw.split_once('@') else {
        return false;
    };
    let name_ok = !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+/=?^_`{|}~.-".contains(&b));
    name_ok
        && raw.len() <= 100
        && host.contains('.')
        && host.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

impl CreateWordpress {
    /// The set-up values in the order of [`WORDPRESS_SETUP`].
    fn setup(&self, domain: &str) -> ApiResult<[EnvValue; 5]> {
        let (title, user) = (self.title.trim(), self.admin_user.trim());
        let email = self.admin_email.trim();
        let password = self.admin_password.as_str();
        if title.is_empty() || title.chars().count() > 200 || title.contains(char::is_control) {
            return Err(ApiError::bad("the title must be 1 to 200 characters"));
        }
        let user_ok = (3..=60).contains(&user.len())
            && user
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._@-".contains(&b));
        if !user_ok {
            return Err(ApiError::bad(
                "the administrator's name must be 3 to 60 letters, digits or ._@-",
            ));
        }
        if !is_email(email) {
            return Err(ApiError::bad("the email address is not valid"));
        }
        let length = password.chars().count();
        // WordPress drops spaces around a password when someone logs in.
        if !(MIN_PASSWORD..=128).contains(&length)
            || password.contains(char::is_control)
            || password.trim() != password
        {
            return Err(ApiError::bad(format!(
                "the password must be {MIN_PASSWORD} to 128 characters, without spaces around it"
            )));
        }
        let url = format!("https://{domain}");
        let value = |raw: &str| EnvValue::parse(raw).map_err(ApiError::BadRequest);
        Ok([
            value(&url)?,
            value(title)?,
            value(user)?,
            value(email)?,
            value(password)?,
        ])
    }
}

#[utoipa::path(post, path = "/api/templates/wordpress", tag = "apps",
    request_body = CreateWordpress,
    responses((status = 201, body = AppView, description = "Created; its database and first deploy are queued"),
        (status = 400, body = ErrorBody),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 409, body = ErrorBody)))]
pub(crate) async fn create_wordpress(
    State(state): State<AppState>,
    auth: Caller,
    Json(req): Json<CreateWordpress>,
) -> ApiResult<(StatusCode, Json<AppView>)> {
    auth.require(RiskLevel::Medium, state.now())?;
    let app = slug(&req.slug)?;
    kh_deploy::app_name(&app).map_err(|e| ApiError::bad(e.to_string()))?;
    let template = Template::Wordpress;
    let domains = validate_domains(&state, &req.domains)?;
    let site = domains
        .first()
        .ok_or_else(|| ApiError::bad("give a domain"))?;
    let setup = req.setup(site)?;
    let limits = req.limits.unwrap_or(Limits {
        memory_mib: 512,
        cpu_millis: 1000,
        pids: 256,
    });
    let limits = limits.validate()?;
    if req.volume_mib < MIN_SITE_MIB {
        return Err(ApiError::bad(format!(
            "the site needs a volume of at least {MIN_SITE_MIB} MiB"
        )));
    }
    let volume = VolumeBody {
        path: template.volume_path().to_owned(),
        size_mib: req.volume_mib,
    }
    .validate()?;
    let database = DatabaseBody {
        engine: Engine::Mariadb,
        size_mib: req.database_mib,
        memory_mib: req.database_memory_mib,
    };
    database.check()?;
    check_leftover(&state, app.as_str(), &volume)?;
    databases::check_size(&state, app.as_str(), database.size_mib)?;

    let source = Source::Template { template };
    let source_json =
        serde_json::to_string(&source).map_err(|e| ApiError::Internal(e.to_string()))?;
    let new = NewApp {
        slug: app.as_str(),
        source_json: &source_json,
        internal_port: template.port(),
        limits,
        domains: &domains,
        volume: Some(&volume),
    };
    state.store.create_app(&new, state.now())?;
    state.audit(auth.actor(), "app.create", app.as_str(), template.title())?;
    let scope = env_scope(app.as_str());
    for (name, value) in WORDPRESS_SETUP.iter().zip(&setup) {
        let sealed = state.key.seal(&scope, name, value.expose().as_bytes())?;
        state.store.put_secret(&scope, name, &sealed, state.now())?;
    }
    databases::apply(&state, &auth, app.as_str(), &database)?;
    enqueue(&state, auth.actor(), &JobKind::Deploy { app: app.clone() })?;
    let row = state.store.app(app.as_str())?.ok_or(ApiError::NotFound)?;
    Ok((StatusCode::CREATED, Json(view(&state, row)?)))
}

#[cfg(test)]
mod tests {
    use super::is_email;

    #[test]
    fn email_addresses() {
        for ok in ["a@example.com", "first.last+wp@mail.example.co.id"] {
            assert!(is_email(ok), "{ok}");
        }
        for bad in [
            "",
            "a",
            "a@b",
            "@example.com",
            "a b@example.com",
            "a@-x.com",
            "a@x..com",
            "a@b@c.d",
        ] {
            assert!(!is_email(bad), "{bad}");
        }
    }
}
