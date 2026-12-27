//! Apps, deploys and per-app environment secrets.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use kh_core::source::BuildHints;
use kh_core::{AppSlug, JobKind, RiskLevel, Source, Template};
use kh_deploy::{env_scope, settings as keys};
use kh_protocol::{EnsureVolume, EnvName, EnvValue, Hostname, ImageRef, MountPath};
use kh_store::apps::{AppLimits, AppRow, AppVolume, DeploymentRow, NewApp};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::access::Caller;
use crate::databases::{CacheView, DatabaseView, cache_view, database_view};
use crate::error::ErrorBody;
use crate::git_access::{GitAccessBody, GitAccessView, git_access_view, save_token, try_token};
use crate::jobs::{JobView, enqueue, waiting};
use crate::schedules::{AutoDeployView, auto_deploy_view};
use crate::session::Authed;
use crate::web_protection::AppWebProtection;
use crate::{ApiError, ApiResult, AppState};

pub(crate) const MAX_DOMAINS: usize = 16;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Limits {
    /// Memory in MiB (64 to 16384). Swap is not allowed beyond this.
    pub(crate) memory_mib: u32,
    /// CPU in thousandths of a core (100 to 8000).
    pub(crate) cpu_millis: u32,
    /// Maximum processes (32 to 4096).
    pub(crate) pids: u32,
}

impl Default for Limits {
    fn default() -> Self {
        let d = AppLimits::default();
        Self {
            memory_mib: d.memory_mib,
            cpu_millis: d.cpu_millis,
            pids: d.pids,
        }
    }
}

impl Limits {
    pub(crate) fn validate(self) -> ApiResult<AppLimits> {
        let ok = (64..=16384).contains(&self.memory_mib)
            && (100..=8000).contains(&self.cpu_millis)
            && (32..=4096).contains(&self.pids);
        if !ok {
            return Err(ApiError::bad("limits are out of range"));
        }
        Ok(AppLimits {
            memory_mib: self.memory_mib,
            cpu_millis: self.cpu_millis,
            pids: self.pids,
        })
    }
}

/// A persistent volume for the app (ADR-0012). Its size is also the app's
/// disk quota, and can only grow once the volume exists.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct VolumeBody {
    /// Absolute path inside the container, e.g. `/data`. Not `/etc`, and
    /// not under `/proc`, `/sys`, `/dev` or `/tmp`.
    pub(crate) path: String,
    /// Size in MiB (64 to 1048576).
    pub(crate) size_mib: u32,
}

impl VolumeBody {
    pub(crate) fn validate(&self) -> ApiResult<AppVolume> {
        let path = MountPath::parse(self.path.trim()).map_err(ApiError::BadRequest)?;
        if path.is_reserved() {
            return Err(ApiError::bad(format!(
                "a volume cannot be mounted at {}",
                path.as_str()
            )));
        }
        if !EnsureVolume::SIZE_MIB.contains(&self.size_mib) {
            return Err(ApiError::bad(format!(
                "volume size must be {} to {} MiB",
                EnsureVolume::SIZE_MIB.start(),
                EnsureVolume::SIZE_MIB.end()
            )));
        }
        Ok(AppVolume {
            path: path.as_str().to_owned(),
            size_mib: self.size_mib,
        })
    }
}

/// An app's volume with its last known usage.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct VolumeView {
    pub(crate) path: String,
    pub(crate) size_mib: u32,
    /// Bytes in use at the last check, when the volume is mounted.
    pub(crate) used_bytes: Option<u64>,
    /// Whether the volume was mounted at the last check. Absent until the
    /// volume has been created and checked once.
    pub(crate) mounted: Option<bool>,
}

/// Where an app's code comes from.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum SourceBody {
    /// A pre-built image, e.g. `ghcr.io/acme/web:1.4` or pinned by `@sha256:...`.
    OciImage { image: String },
    /// A Git repository (https) built from its Dockerfile.
    GitDockerfile {
        url: String,
        branch: String,
        /// Path of the Dockerfile inside the repository.
        #[serde(default = "default_dockerfile")]
        dockerfile: String,
    },
    /// A Git repository whose files are served as a static site.
    StaticSite { url: String, branch: String },
    /// A Git repository that Keelhost builds by what it holds: with its
    /// Dockerfile, or as an app for Node, Bun, Python or Go, or as a site.
    GitAuto {
        url: String,
        branch: String,
        /// The app's folder in the repository; empty for the top one.
        #[serde(default)]
        folder: String,
        /// Replaces the build step: a program and its arguments, not a line
        /// for a shell. Empty to use what the repository says.
        #[serde(default)]
        build_command: Vec<String>,
        /// Replaces the command that starts the app, in the same form.
        #[serde(default)]
        start_command: Vec<String>,
        /// The port the app listens on, for one that ignores the `PORT`
        /// variable. Absent to use what is found.
        #[serde(default)]
        port: Option<u16>,
    },
    /// An app from a template, which has a way of its own to be created.
    Template { template: TemplateName },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TemplateName {
    Wordpress,
}

impl From<TemplateName> for Template {
    fn from(t: TemplateName) -> Self {
        match t {
            TemplateName::Wordpress => Template::Wordpress,
        }
    }
}

impl From<Template> for TemplateName {
    fn from(t: Template) -> Self {
        match t {
            Template::Wordpress => TemplateName::Wordpress,
        }
    }
}

fn default_dockerfile() -> String {
    "Dockerfile".to_owned()
}

impl SourceBody {
    /// Checks the fields and turns them into the stored form.
    pub(crate) fn into_source(self) -> ApiResult<Source> {
        let source = match self {
            SourceBody::OciImage { image } => {
                let image = ImageRef::parse(image.trim()).map_err(ApiError::BadRequest)?;
                if image.is_built() {
                    return Err(ApiError::bad("that image name is reserved for builds"));
                }
                Source::OciImage {
                    reference: image.as_str().to_owned(),
                }
            }
            SourceBody::GitDockerfile {
                url,
                branch,
                dockerfile,
            } => Source::GitDockerfile {
                url: url.trim().to_owned(),
                branch: branch.trim().to_owned(),
                dockerfile: dockerfile.trim().to_owned(),
            },
            SourceBody::StaticSite { url, branch } => Source::StaticSite {
                url: url.trim().to_owned(),
                branch: branch.trim().to_owned(),
            },
            SourceBody::GitAuto {
                url,
                branch,
                folder,
                build_command,
                start_command,
                port,
            } => Source::GitAuto {
                url: url.trim().to_owned(),
                branch: branch.trim().to_owned(),
                hints: BuildHints {
                    folder: folder.trim().trim_matches('/').to_owned(),
                    build_command,
                    start_command,
                    port,
                },
            },
            SourceBody::Template { template } => Source::Template {
                template: template.into(),
            },
        };
        source
            .validate()
            .map_err(|e| ApiError::bad(e.to_string()))?;
        Ok(source)
    }

    fn from_source(source: Source) -> Self {
        match source {
            Source::OciImage { reference } => SourceBody::OciImage { image: reference },
            Source::GitDockerfile {
                url,
                branch,
                dockerfile,
            } => SourceBody::GitDockerfile {
                url,
                branch,
                dockerfile,
            },
            Source::StaticSite { url, branch } => SourceBody::StaticSite { url, branch },
            Source::GitAuto { url, branch, hints } => SourceBody::GitAuto {
                url,
                branch,
                folder: hints.folder,
                build_command: hints.build_command,
                start_command: hints.start_command,
                port: hints.port,
            },
            Source::Template { template } => SourceBody::Template {
                template: template.into(),
            },
        }
    }

    /// Short text for the audit log.
    pub(crate) fn describe(&self) -> String {
        match self {
            SourceBody::OciImage { image } => image.clone(),
            SourceBody::GitDockerfile { url, branch, .. }
            | SourceBody::StaticSite { url, branch }
            | SourceBody::GitAuto { url, branch, .. } => format!("{url}#{branch}"),
            SourceBody::Template { template } => Template::from(*template).title().to_owned(),
        }
    }
}

/// The template an app was made from.
pub(crate) fn template_of(row: &AppRow) -> ApiResult<Option<Template>> {
    let source: Source = serde_json::from_str(&row.source_json)
        .map_err(|e| ApiError::Internal(format!("stored source of {}: {e}", row.slug)))?;
    Ok(source.template())
}

/// Port of an app before its first deploy finds out the right one.
const USUAL_PORT: u16 = 3000;

/// The port the app listens on; static sites and templates have a fixed one,
/// and an app that is built by what it holds brings its own.
pub(crate) fn container_port(source: &Source, asked: Option<u16>) -> ApiResult<u16> {
    match (source, asked) {
        (Source::StaticSite { .. }, _) => Ok(Source::STATIC_SITE_PORT),
        (Source::GitAuto { hints, .. }, _) => Ok(hints.port.unwrap_or(USUAL_PORT)),
        (Source::Template { template }, _) => Ok(template.port()),
        (_, Some(p)) if p != 0 => Ok(p),
        _ => Err(ApiError::bad("internal_port must be 1-65535")),
    }
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateApp {
    /// Lowercase letters, digits and single dashes; 1 to 32 characters.
    pub(crate) slug: String,
    pub(crate) source: SourceBody,
    /// Port the app listens on inside its container. Ignored for static
    /// sites, which use 8080, and for `git_auto`, which has a port of its own.
    #[serde(default)]
    pub(crate) internal_port: Option<u16>,
    pub(crate) domains: Vec<String>,
    #[serde(default)]
    pub(crate) limits: Option<Limits>,
    #[serde(default)]
    pub(crate) volume: Option<VolumeBody>,
    /// For a private repository. Needs a recent second factor.
    #[serde(default)]
    pub(crate) git_access: Option<GitAccessBody>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct DeploymentView {
    pub(crate) id: i64,
    /// pending, building, starting, live, failed or rolled_back.
    pub(crate) state: String,
    pub(crate) image_digest: Option<String>,
    /// Git commit that was built, for Git sources.
    pub(crate) source_commit: Option<String>,
    /// The deployment this one repeats, for a rollback.
    pub(crate) rollback_of: Option<i64>,
    /// Whether this version was live before and can be run again.
    pub(crate) can_roll_back: bool,
    pub(crate) error: Option<String>,
    pub(crate) created_at: i64,
    pub(crate) finished_at: Option<i64>,
}

impl From<DeploymentRow> for DeploymentView {
    fn from(d: DeploymentRow) -> Self {
        Self {
            can_roll_back: d.can_roll_back(),
            rollback_of: d.rollback_of,
            id: d.id,
            state: d.state,
            image_digest: d.image_digest,
            source_commit: d.source_commit,
            error: d.error,
            created_at: d.created_at,
            finished_at: d.finished_at,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct AppView {
    pub(crate) slug: String,
    pub(crate) source: SourceBody,
    pub(crate) internal_port: u16,
    pub(crate) domains: Vec<String>,
    pub(crate) limits: Limits,
    pub(crate) volume: Option<VolumeView>,
    /// The owner stopped the app; it stays down until started or deployed.
    pub(crate) stopped: bool,
    /// Absent unless the app comes from a Git repository.
    pub(crate) auto_deploy: Option<AutoDeployView>,
    pub(crate) live: Option<DeploymentView>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct AppDetail {
    #[serde(flatten)]
    pub(crate) app: AppView,
    /// Newest first.
    pub(crate) deployments: Vec<DeploymentView>,
    /// Names only; values are write-only.
    pub(crate) env: Vec<String>,
    /// The saved access token for the app's repository, if there is one.
    pub(crate) git_access: Option<GitAccessView>,
    /// The app's own database, if it has one.
    pub(crate) database: Option<DatabaseView>,
    pub(crate) web_protection: AppWebProtection,
    /// The app's own Redis, if it has one.
    pub(crate) cache: Option<CacheView>,
    /// Recent jobs for this app, newest first.
    pub(crate) jobs: Vec<JobView>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EnvValueBody {
    pub(crate) value: String,
}

pub(crate) fn slug(raw: &str) -> ApiResult<AppSlug> {
    AppSlug::parse(raw).map_err(|e| ApiError::bad(e.to_string()))
}

pub(crate) fn view(state: &AppState, row: AppRow) -> ApiResult<AppView> {
    let source = serde_json::from_str::<Source>(&row.source_json)
        .map_err(|e| ApiError::Internal(format!("stored source of {}: {e}", row.slug)))?;
    let live = state.store.live_deployment(&row.slug)?.map(Into::into);
    let volume = match row.volume {
        Some(v) => {
            let usage = latest_volumes(state)?
                .into_iter()
                .find(|u| u.app == row.slug && !u.database);
            Some(VolumeView {
                path: v.path,
                size_mib: v.size_mib,
                used_bytes: usage.as_ref().and_then(|u| u.used_bytes),
                mounted: usage.map(|u| u.mounted),
            })
        }
        None => None,
    };
    let auto_deploy = auto_deploy_view(state, &row.slug, &source)?;
    Ok(AppView {
        slug: row.slug,
        source: SourceBody::from_source(source),
        internal_port: row.internal_port,
        domains: row.domains,
        limits: Limits {
            memory_mib: row.limits.memory_mib,
            cpu_millis: row.limits.cpu_millis,
            pids: row.limits.pids,
        },
        volume,
        stopped: row.stopped,
        auto_deploy,
        live,
    })
}

/// A volume can outlive its app (deleting an app keeps the data), so a new
/// app with the same slug finds it again. Its size must match.
pub(crate) fn check_leftover(state: &AppState, slug: &str, volume: &AppVolume) -> ApiResult<()> {
    if let Some(found) = latest_volumes(state)?
        .into_iter()
        .find(|u| u.app == slug && !u.database)
        && found.size_bytes != u64::from(volume.size_mib) << 20
    {
        return Err(ApiError::Conflict(format!(
            "a {} MiB volume from an earlier app named {slug} is still on this server; \
             ask for that size to use its data again, or delete it on the Storage page",
            found.size_bytes >> 20
        )));
    }
    Ok(())
}

pub(crate) fn latest_volumes(state: &AppState) -> ApiResult<Vec<kh_metrics::VolumeUsage>> {
    Ok(state
        .metrics
        .latest_volumes()
        .map_err(|e| ApiError::Internal(e.to_string()))?
        .map(|(_, v)| v)
        .unwrap_or_default())
}

pub(crate) fn load(state: &AppState, raw: &str) -> ApiResult<AppRow> {
    let s = slug(raw)?;
    state.store.app(s.as_str())?.ok_or(ApiError::NotFound)
}

/// One name, no wildcard, in lower case.
pub(crate) fn valid_host(raw: &str) -> ApiResult<String> {
    let host = Hostname::parse(&raw.trim().to_ascii_lowercase()).map_err(ApiError::BadRequest)?;
    if host.is_wildcard() {
        return Err(ApiError::bad(
            "wildcard domains need DNS-01, which is not in this version",
        ));
    }
    Ok(host.as_str().to_owned())
}

pub(crate) fn validate_domains(state: &AppState, domains: &[String]) -> ApiResult<Vec<String>> {
    if domains.is_empty() || domains.len() > MAX_DOMAINS {
        return Err(ApiError::bad(format!("give 1 to {MAX_DOMAINS} domains")));
    }
    let mut out: Vec<String> = Vec::with_capacity(domains.len());
    for d in domains {
        let host = valid_host(d)?;
        if !out.contains(&host) {
            out.push(host);
        }
    }
    if let Some(host) = state.store.setting(keys::PUBLIC_API_HOST)?
        && out.contains(&host)
    {
        return Err(ApiError::Conflict(format!(
            "{host} is the public address in Settings"
        )));
    }
    Ok(out)
}

#[utoipa::path(get, path = "/api/apps", tag = "apps",
    responses((status = 200, body = Vec<AppView>), (status = 401, body = ErrorBody)))]
pub(crate) async fn list_apps(
    State(state): State<AppState>,
    auth: Caller,
) -> ApiResult<Json<Vec<AppView>>> {
    let mut out = Vec::new();
    for s in state.store.app_slugs()? {
        if !auth.sees(Some(&s)) {
            continue;
        }
        if let Some(row) = state.store.app(&s)? {
            out.push(view(&state, row)?);
        }
    }
    Ok(Json(out))
}

#[utoipa::path(post, path = "/api/apps", tag = "apps", request_body = CreateApp,
    responses((status = 201, body = AppView), (status = 400, body = ErrorBody),
        (status = 403, body = ErrorBody, description = "Step-up required for a private repository"),
        (status = 409, body = ErrorBody),
        (status = 502, body = ErrorBody, description = "The Git host did not answer")))]
pub(crate) async fn create_app(
    State(state): State<AppState>,
    auth: Caller,
    Json(req): Json<CreateApp>,
) -> ApiResult<(StatusCode, Json<AppView>)> {
    // Storing a secret asks for the same as an environment variable does.
    let risk = match &req.git_access {
        Some(_) => RiskLevel::Medium,
        None => RiskLevel::Low,
    };
    auth.require(risk, state.now())?;
    let s = slug(&req.slug)?;
    kh_deploy::app_name(&s).map_err(|e| ApiError::bad(e.to_string()))?;
    let described = req.source.describe();
    let source = req.source.into_source()?;
    if source.template().is_some() {
        return Err(ApiError::bad(
            "an app from a template is created with /api/templates",
        ));
    }
    let internal_port = container_port(&source, req.internal_port)?;
    let domains = validate_domains(&state, &req.domains)?;
    let limits = req.limits.unwrap_or_default().validate()?;
    let volume = req.volume.as_ref().map(VolumeBody::validate).transpose()?;
    if let Some(v) = &volume {
        check_leftover(&state, s.as_str(), v)?;
    }
    let token = match &req.git_access {
        Some(body) => Some(try_token(&state, &source, body).await?),
        None => None,
    };
    let source_json =
        serde_json::to_string(&source).map_err(|e| ApiError::Internal(e.to_string()))?;
    let new = NewApp {
        slug: s.as_str(),
        source_json: &source_json,
        internal_port,
        limits,
        domains: &domains,
        volume: volume.as_ref(),
    };
    state.store.create_app(&new, state.now())?;
    state.audit(auth.actor(), "app.create", s.as_str(), &described)?;
    if let Some((url, access)) = &token {
        save_token(&state, auth.actor(), s.as_str(), url, access)?;
    }
    let row = state.store.app(s.as_str())?.ok_or(ApiError::NotFound)?;
    Ok((StatusCode::CREATED, Json(view(&state, row)?)))
}

#[utoipa::path(get, path = "/api/apps/{slug}", tag = "apps",
    params(("slug" = String, Path, description = "App slug")),
    responses((status = 200, body = AppDetail), (status = 404, body = ErrorBody)))]
pub(crate) async fn get_app(
    State(state): State<AppState>,
    _auth: Caller,
    Path(raw): Path<String>,
) -> ApiResult<Json<AppDetail>> {
    Ok(Json(detail(&state, &raw)?))
}

pub(crate) fn detail(state: &AppState, raw: &str) -> ApiResult<AppDetail> {
    let row = load(state, raw)?;
    let slug = row.slug.clone();
    let deployments = state
        .store
        .deployments(&slug, 20)?
        .into_iter()
        .map(Into::into)
        .collect();
    let env = state
        .store
        .secrets(&env_scope(&slug))?
        .into_iter()
        .map(|(n, _)| n)
        .collect();
    let jobs = state
        .store
        .recent_jobs(Some(&slug), 10)?
        .into_iter()
        .map(JobView::from)
        .collect();
    let database = database_view(state, &slug)?;
    let cache = cache_view(state, &slug)?;
    let git_access = match serde_json::from_str(&row.source_json) {
        Ok(source) => git_access_view(state, &slug, &source)?,
        Err(_) => None,
    };
    let web_protection = state.store.web_protection(&row.slug)?.into();
    Ok(AppDetail {
        app: view(state, row)?,
        deployments,
        env,
        git_access,
        database,
        web_protection,
        cache,
        jobs,
    })
}

#[utoipa::path(delete, path = "/api/apps/{slug}", tag = "apps",
    params(("slug" = String, Path, description = "App slug")),
    responses((status = 202, body = JobView, description = "Removal queued"),
        (status = 403, body = ErrorBody, description = "Step-up required")))]
pub(crate) async fn delete_app(
    State(state): State<AppState>,
    auth: Authed,
    Path(raw): Path<String>,
) -> ApiResult<(StatusCode, Json<JobView>)> {
    auth.require(RiskLevel::High, state.now())?;
    let row = load(&state, &raw)?;
    let job = enqueue(
        &state,
        &auth.username,
        &JobKind::RemoveApp {
            app: slug(&row.slug)?,
        },
    )?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

#[utoipa::path(post, path = "/api/apps/{slug}/deploy", tag = "apps",
    params(("slug" = String, Path, description = "App slug")),
    responses((status = 202, body = JobView, description = "Deploy queued, or the one that is waiting already"),
        (status = 403, body = ErrorBody, description = "Step-up required")))]
pub(crate) async fn deploy_app(
    State(state): State<AppState>,
    auth: Caller,
    Path(raw): Path<String>,
) -> ApiResult<(StatusCode, Json<JobView>)> {
    auth.require(RiskLevel::Medium, state.now())?;
    let row = load(&state, &raw)?;
    let kind = JobKind::Deploy {
        app: slug(&row.slug)?,
    };
    // A deploy that has not begun will take whatever is newest when it does,
    // so a second one behind it would only repeat it.
    let job = match waiting(&state, &kind)? {
        Some(job) => job,
        None => enqueue(&state, auth.actor(), &kind)?,
    };
    Ok((StatusCode::ACCEPTED, Json(job)))
}

#[utoipa::path(put, path = "/api/apps/{slug}/volume", tag = "apps",
    params(("slug" = String, Path, description = "App slug")),
    request_body = VolumeBody,
    responses((status = 200, body = AppView, description = "Saved; applies on the next deploy"),
        (status = 400, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "An existing volume has another size")))]
pub(crate) async fn put_volume(
    State(state): State<AppState>,
    auth: Caller,
    Path(raw): Path<String>,
    Json(body): Json<VolumeBody>,
) -> ApiResult<Json<AppView>> {
    auth.require(RiskLevel::Medium, state.now())?;
    let row = load(&state, &raw)?;
    let volume = body.validate()?;
    if let Some(t) = template_of(&row)?
        && t.volume_path() != volume.path
    {
        return Err(ApiError::Conflict(format!(
            "{} keeps its files at {}",
            t.title(),
            t.volume_path()
        )));
    }
    if let Some(old) = &row.volume
        && old.size_mib != volume.size_mib
    {
        return Err(ApiError::Conflict(format!(
            "the volume has {} MiB; a volume that exists can only be made larger",
            old.size_mib
        )));
    }
    if row.volume.is_none() {
        check_leftover(&state, &row.slug, &volume)?;
    }
    state
        .store
        .set_app_volume(&row.slug, &volume, state.now())?;
    state.audit(
        auth.actor(),
        "app.volume.set",
        &row.slug,
        &format!("{} ({} MiB)", volume.path, volume.size_mib),
    )?;
    let row = load(&state, &raw)?;
    Ok(Json(view(&state, row)?))
}

/// A volume on this server, with or without an app.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct VolumeListItem {
    pub(crate) app: String,
    pub(crate) size_bytes: u64,
    pub(crate) mounted: bool,
    pub(crate) used_bytes: Option<u64>,
    /// The volume of the app's database, not the app's own.
    pub(crate) database: bool,
    /// False when the app or its database was deleted and the data kept.
    pub(crate) has_app: bool,
    /// An app or a database is set up to use it. Any other can be deleted.
    pub(crate) attached: bool,
    /// A job for this app waits or runs.
    pub(crate) busy: bool,
    /// When a backup last held it. Always absent for a database, which is
    /// backed up as a dump.
    pub(crate) backed_up_at: Option<i64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct VolumeList {
    /// When the volumes were last checked (Unix seconds); absent before the
    /// first check or when volumes are not set up on this server.
    pub(crate) checked_at: Option<i64>,
    pub(crate) volumes: Vec<VolumeListItem>,
}

#[utoipa::path(get, path = "/api/volumes", tag = "apps",
    responses((status = 200, body = VolumeList), (status = 401, body = ErrorBody)))]
pub(crate) async fn list_volumes(
    State(state): State<AppState>,
    auth: Caller,
) -> ApiResult<Json<VolumeList>> {
    let latest = state
        .metrics
        .latest_volumes()
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    let Some((at, usage)) = latest else {
        return Ok(Json(VolumeList {
            checked_at: None,
            volumes: Vec::new(),
        }));
    };
    let mut volumes = Vec::with_capacity(usage.len());
    for u in usage.into_iter().filter(|u| auth.sees(Some(&u.app))) {
        let (has_app, attached) = if u.database {
            let exists = state.store.database(&u.app)?.is_some();
            (exists, exists)
        } else {
            let app = state.store.app(&u.app)?;
            (app.is_some(), app.is_some_and(|a| a.volume.is_some()))
        };
        let backed_up_at = match u.database {
            true => None,
            false => state.store.volume_backed_up_at(&u.app)?,
        };
        volumes.push(VolumeListItem {
            has_app,
            attached,
            busy: state.store.has_open_job(&u.app)?,
            backed_up_at,
            app: u.app,
            database: u.database,
            size_bytes: u.size_bytes,
            mounted: u.mounted,
            used_bytes: u.used_bytes,
        });
    }
    Ok(Json(VolumeList {
        checked_at: Some(at),
        volumes,
    }))
}

#[utoipa::path(put, path = "/api/apps/{slug}/env/{name}", tag = "apps",
    params(("slug" = String, Path), ("name" = String, Path, description = "Variable name")),
    request_body = EnvValueBody,
    responses((status = 204, description = "Stored encrypted; applies on the next deploy"),
        (status = 403, body = ErrorBody)))]
pub(crate) async fn put_env(
    State(state): State<AppState>,
    auth: Caller,
    Path((raw, name)): Path<(String, String)>,
    Json(body): Json<EnvValueBody>,
) -> ApiResult<StatusCode> {
    auth.require(RiskLevel::Medium, state.now())?;
    let row = load(&state, &raw)?;
    let name = EnvName::parse(&name).map_err(ApiError::BadRequest)?;
    let value = EnvValue::parse(&body.value).map_err(ApiError::BadRequest)?;
    let scope = env_scope(&row.slug);
    let existing = state.store.secrets(&scope)?;
    if existing.len() >= kh_protocol::RunApp::MAX_ENV
        && !existing.iter().any(|(n, _)| n == name.as_str())
    {
        return Err(ApiError::bad("too many environment variables"));
    }
    let sealed = state
        .key
        .seal(&scope, name.as_str(), value.expose().as_bytes())?;
    state
        .store
        .put_secret(&scope, name.as_str(), &sealed, state.now())?;
    state.audit(auth.actor(), "app.env.set", &row.slug, name.as_str())?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(delete, path = "/api/apps/{slug}/env/{name}", tag = "apps",
    params(("slug" = String, Path), ("name" = String, Path)),
    responses((status = 204), (status = 404, body = ErrorBody)))]
pub(crate) async fn delete_env(
    State(state): State<AppState>,
    auth: Caller,
    Path((raw, name)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    auth.require(RiskLevel::Medium, state.now())?;
    let row = load(&state, &raw)?;
    if !state.store.delete_secret(&env_scope(&row.slug), &name)? {
        return Err(ApiError::NotFound);
    }
    state.audit(auth.actor(), "app.env.delete", &row.slug, &name)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct BuildLog {
    /// The last lines of the build output, as the image builder printed them.
    pub(crate) log: String,
}

#[utoipa::path(get, path = "/api/apps/{slug}/deployments/{id}/build-log", tag = "apps",
    params(("slug" = String, Path, description = "App slug"), ("id" = i64, Path, description = "Deployment id")),
    responses((status = 200, body = BuildLog), (status = 404, body = ErrorBody, description = "No such deployment, or it was not built here")))]
pub(crate) async fn build_log(
    State(state): State<AppState>,
    _auth: Caller,
    Path((raw, id)): Path<(String, i64)>,
) -> ApiResult<Json<BuildLog>> {
    let row = load(&state, &raw)?;
    let log = state
        .store
        .build_log(&row.slug, id)?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(BuildLog { log }))
}
