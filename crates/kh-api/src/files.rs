//! File manager for an app's volume (ADR-0017). Looking needs a session;
//! every change also needs a recent second factor. Reading a file's
//! contents and every change are written to the audit log, a change before
//! it runs: if the browser goes away while the helper works, the request
//! ends here but the change still happens. So failed attempts are listed too.

use std::sync::Arc;

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::header::{
    CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_TYPE, HeaderMap, HeaderValue,
};
use axum::http::{HeaderName, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::{StreamExt, stream};
use kh_core::RiskLevel;
use kh_deploy::{FileAccess, FileOp, HelperError};
use kh_protocol::{
    AppName, ErrorCode, FileKind, FileVersion, ListDir, MakeDir, OkDetail, ReadFile, RemovePath,
    RenamePath, VolumePath, WriteFile, WriteMode,
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::apps::{load, slug};
use crate::error::ErrorBody;
use crate::session::Authed;
use crate::uploads::{Uploads, too_large};
use crate::{ApiError, ApiResult, AppState};

/// Largest file the text editor opens and saves.
pub(crate) const MAX_TEXT: usize = 1024 * 1024;
/// JSON escapes can make 1 MiB of text up to six times as long.
pub(crate) const TEXT_BODY_LIMIT: usize = 7 * MAX_TEXT;

/// What the file manager needs besides the database.
pub(crate) struct Files {
    pub(crate) access: Arc<dyn FileAccess>,
    pub(crate) uploads: Uploads,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct ListQuery {
    /// Directory in the volume; empty or missing for the top.
    #[serde(default)]
    pub(crate) path: String,
    /// Where to continue: `next` of the page before.
    #[serde(default)]
    pub(crate) offset: u32,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct FileQuery {
    /// File in the volume, such as `uploads/logo.png`.
    pub(crate) path: String,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct UploadQuery {
    /// Where to put the file.
    pub(crate) path: String,
    /// Replace a file that is already there. Default false.
    #[serde(default)]
    pub(crate) replace: bool,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct RemoveQuery {
    pub(crate) path: String,
    /// Needed for a folder that is not empty. Default false.
    #[serde(default)]
    pub(crate) recursive: bool,
}

#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FileKindView {
    File,
    Dir,
    Symlink,
    Other,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct FileEntryView {
    pub(crate) name: String,
    pub(crate) kind: FileKindView,
    pub(crate) size: u64,
    /// Unix time of the last change.
    pub(crate) modified: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct FileList {
    /// Folders first, then by name.
    pub(crate) entries: Vec<FileEntryView>,
    /// `offset` of the next page, if there is one.
    pub(crate) next: Option<u32>,
    /// True when some entries cannot be shown, because of unusual names or
    /// because the folder holds too many.
    pub(crate) incomplete: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct TextFile {
    pub(crate) text: String,
    /// Send it back when saving, so newer changes are not overwritten.
    pub(crate) version: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SaveText {
    pub(crate) path: String,
    pub(crate) text: String,
    /// Version the edit is based on; null makes a new file.
    pub(crate) version: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct SavedFile {
    pub(crate) version: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct NewFolder {
    pub(crate) path: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RenameFile {
    pub(crate) from: String,
    pub(crate) to: String,
}

/// The bytes of a file; only describes the body in the OpenAPI document.
#[derive(ToSchema)]
#[schema(value_type = String, format = Binary)]
pub(crate) struct FileBytes(#[allow(dead_code)] Vec<u8>);

/// An app whose volume can be asked for files.
struct Target<'a> {
    files: &'a Files,
    app: AppName,
}

fn target<'a>(state: &'a AppState, raw: &str) -> ApiResult<Target<'a>> {
    let row = load(state, raw)?;
    if row.volume.is_none() {
        return Err(ApiError::Conflict("the app has no volume".into()));
    }
    let app = kh_deploy::app_name(&slug(&row.slug)?).map_err(|e| ApiError::bad(e.to_string()))?;
    let files = state
        .files
        .as_ref()
        .ok_or_else(|| ApiError::Upstream("the file manager is not available".into()))?;
    Ok(Target { files, app })
}

/// Like [`target`], for a change.
fn writable<'a>(state: &'a AppState, auth: &Authed, raw: &str) -> ApiResult<Target<'a>> {
    auth.require(RiskLevel::Medium, state.now())?;
    target(state, raw)
}

fn path(raw: &str) -> ApiResult<VolumePath> {
    VolumePath::parse(raw).map_err(ApiError::BadRequest)
}

/// A path that names something, not the volume itself.
fn file_path(raw: &str) -> ApiResult<VolumePath> {
    match path(raw)? {
        p if p.is_root() => Err(ApiError::bad("the path is empty")),
        p => Ok(p),
    }
}

async fn run(access: &dyn FileAccess, op: FileOp) -> ApiResult<OkDetail> {
    access.run(op).await.map_err(|e| match e {
        HelperError::Refused {
            code: ErrorCode::NotFound,
            ..
        } => ApiError::NotFound,
        HelperError::Refused {
            code: ErrorCode::Conflict,
            message,
            ..
        } => ApiError::Conflict(message),
        e => ApiError::Upstream(e.to_string()),
    })
}

fn unexpected() -> ApiError {
    ApiError::Upstream("unexpected answer from the helper".into())
}

struct Chunk {
    data: Vec<u8>,
    size: u64,
    version: FileVersion,
}

async fn chunk(
    access: &dyn FileAccess,
    app: &AppName,
    path: &VolumePath,
    offset: u64,
) -> ApiResult<Chunk> {
    ask(access, read_op(app, path, offset)).await
}

fn read_op(app: &AppName, path: &VolumePath, offset: u64) -> FileOp {
    FileOp::Read(ReadFile {
        app: app.clone(),
        path: path.clone(),
        offset,
    })
}

async fn ask(access: &dyn FileAccess, op: FileOp) -> ApiResult<Chunk> {
    match run(access, op).await? {
        OkDetail::FileChunk {
            data,
            size,
            version,
        } => Ok(Chunk {
            data: data.0,
            size,
            version,
        }),
        _ => Err(unexpected()),
    }
}

/// The file after `first`, piece by piece. Fails if it changes meanwhile,
/// so nobody gets a mix of two versions.
fn rest(
    access: Arc<dyn FileAccess>,
    op: impl Fn(u64) -> FileOp + Clone + Send + 'static,
    first: &Chunk,
) -> impl futures_util::Stream<Item = ApiResult<Bytes>> + Send + 'static {
    let (size, version) = (first.size, first.version.clone());
    stream::try_unfold(first.data.len() as u64, move |offset| {
        let (access, version) = (access.clone(), version.clone());
        let op = op(offset);
        async move {
            if offset >= size {
                return Ok(None);
            }
            let next = ask(&*access, op).await?;
            if next.version != version || next.data.is_empty() {
                return Err(ApiError::Conflict(
                    "the file changed while it was read; try again".into(),
                ));
            }
            let end = offset + next.data.len() as u64;
            Ok(Some((Bytes::from(next.data), end)))
        }
    })
}

/// Answers with a file as a download. `op` asks for the piece at an
/// offset; `begun` runs once the first piece is there.
pub(crate) async fn download(
    access: Arc<dyn FileAccess>,
    name: &str,
    op: impl Fn(u64) -> FileOp + Clone + Send + Sync + 'static,
    begun: impl FnOnce() -> ApiResult<()>,
) -> ApiResult<Response> {
    let first = ask(&*access, op(0)).await?;
    begun()?;
    // Files come from the app: always saved, never shown by the browser.
    let headers: [(HeaderName, HeaderValue); 4] = [
        (
            CONTENT_TYPE,
            HeaderValue::from_static("application/octet-stream"),
        ),
        (CONTENT_DISPOSITION, attachment(name)),
        (CONTENT_LENGTH, HeaderValue::from(first.size)),
        (CACHE_CONTROL, HeaderValue::from_static("no-store")),
    ];
    let more = rest(access, op, &first);
    let start = stream::iter([Ok(Bytes::from(first.data))]);
    let body = Body::from_stream(start.chain(more));
    Ok((HeaderMap::from_iter(headers), body).into_response())
}

#[utoipa::path(get, path = "/api/apps/{slug}/files", tag = "files",
    params(("slug" = String, Path, description = "App slug"), ListQuery),
    responses((status = 200, body = FileList),
        (status = 400, body = ErrorBody),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "No volume, or not a folder"),
        (status = 502, body = ErrorBody, description = "The volume is not mounted or the helper did not answer")))]
pub(crate) async fn list_files(
    State(state): State<AppState>,
    _auth: Authed,
    Path(raw): Path<String>,
    Query(q): Query<ListQuery>,
) -> ApiResult<Json<FileList>> {
    let t = target(&state, &raw)?;
    let op = FileOp::List(ListDir {
        app: t.app,
        path: path(&q.path)?,
        offset: q.offset,
    });
    let OkDetail::DirListed {
        entries,
        next,
        incomplete,
    } = run(&*t.files.access, op).await?
    else {
        return Err(unexpected());
    };
    let entries = entries
        .into_iter()
        .map(|e| FileEntryView {
            name: e.name,
            kind: match e.kind {
                FileKind::File => FileKindView::File,
                FileKind::Dir => FileKindView::Dir,
                FileKind::Symlink => FileKindView::Symlink,
                FileKind::Other => FileKindView::Other,
            },
            size: e.size,
            modified: e.modified,
        })
        .collect();
    Ok(Json(FileList {
        entries,
        next,
        incomplete,
    }))
}

/// `attachment` with the file's name, ASCII letters kept and the rest
/// percent-encoded (RFC 8187).
fn attachment(name: &str) -> HeaderValue {
    let mut out = String::from("attachment; filename*=UTF-8''");
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    HeaderValue::from_str(&out).unwrap_or(HeaderValue::from_static("attachment"))
}

#[utoipa::path(get, path = "/api/apps/{slug}/files/content", tag = "files",
    params(("slug" = String, Path, description = "App slug"), FileQuery),
    responses((status = 200, body = FileBytes, content_type = "application/octet-stream"),
        (status = 400, body = ErrorBody),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "Not a regular file"),
        (status = 502, body = ErrorBody)))]
pub(crate) async fn download_file(
    State(state): State<AppState>,
    auth: Authed,
    Path(raw): Path<String>,
    Query(q): Query<FileQuery>,
) -> ApiResult<Response> {
    let t = target(&state, &raw)?;
    let file = file_path(&q.path)?;
    let name = file.split_last().map_or("", |(_, name)| name).to_owned();
    let (app, wanted) = (t.app.clone(), file.clone());
    let op = move |offset| read_op(&app, &wanted, offset);
    download(t.files.access.clone(), &name, op, || {
        state.audit(
            &auth.username,
            "app.file.read",
            t.app.as_str(),
            file.as_str(),
        )
    })
    .await
}

/// Sends the spooled upload to the helper.
async fn store_upload(
    t: &Target<'_>,
    file: &VolumePath,
    upload: u64,
    write: WriteMode,
) -> ApiResult<String> {
    let op = FileOp::Write(WriteFile {
        app: t.app.clone(),
        path: file.clone(),
        upload,
        write,
    });
    match run(&*t.files.access, op).await? {
        OkDetail::FileWritten { version } => Ok(version.into()),
        _ => Err(unexpected()),
    }
}

#[utoipa::path(put, path = "/api/apps/{slug}/files/content", tag = "files",
    params(("slug" = String, Path, description = "App slug"), UploadQuery),
    request_body(content = FileBytes, content_type = "application/octet-stream",
        description = "The file, at most 100 MiB"),
    responses((status = 204, description = "Stored"),
        (status = 400, body = ErrorBody),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 404, body = ErrorBody, description = "No such app or folder"),
        (status = 409, body = ErrorBody, description = "The name is taken or the volume is full"),
        (status = 502, body = ErrorBody)))]
pub(crate) async fn upload_file(
    State(state): State<AppState>,
    auth: Authed,
    Path(raw): Path<String>,
    Query(q): Query<UploadQuery>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<StatusCode> {
    let t = writable(&state, &auth, &raw)?;
    let file = file_path(&q.path)?;
    let announced = headers
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
    if announced.is_some_and(|n| n > WriteFile::MAX_BYTES) {
        return Err(too_large());
    }
    let mut upload = t.files.uploads.begin().await?;
    let mut body = body.into_data_stream();
    while let Some(part) = body.next().await {
        let part = part.map_err(|e| ApiError::bad(format!("the upload broke off: {e}")))?;
        upload.write(&part).await?;
    }
    upload.finish().await?;
    let mode = if q.replace {
        WriteMode::Replace
    } else {
        WriteMode::Create
    };
    state.audit(
        &auth.username,
        "app.file.write",
        t.app.as_str(),
        file.as_str(),
    )?;
    store_upload(&t, &file, upload.number, mode).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(get, path = "/api/apps/{slug}/files/text", tag = "files",
    params(("slug" = String, Path, description = "App slug"), FileQuery),
    responses((status = 200, body = TextFile),
        (status = 400, body = ErrorBody),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "Too large or not text"),
        (status = 502, body = ErrorBody)))]
pub(crate) async fn read_text(
    State(state): State<AppState>,
    auth: Authed,
    Path(raw): Path<String>,
    Query(q): Query<FileQuery>,
) -> ApiResult<Json<TextFile>> {
    let t = target(&state, &raw)?;
    let file = file_path(&q.path)?;
    let first = chunk(&*t.files.access, &t.app, &file, 0).await?;
    if first.size > MAX_TEXT as u64 {
        return Err(ApiError::Conflict(
            "the editor opens files up to 1 MiB; download it instead".into(),
        ));
    }
    let version = String::from(first.version.clone());
    let (app, wanted) = (t.app.clone(), file.clone());
    let op = move |offset| read_op(&app, &wanted, offset);
    let more = rest(t.files.access.clone(), op, &first);
    let mut more = std::pin::pin!(more);
    let mut bytes = first.data;
    while let Some(part) = more.next().await {
        bytes.extend_from_slice(&part?);
    }
    let text = String::from_utf8(bytes)
        .ok()
        .filter(|t| !t.contains('\0'))
        .ok_or_else(|| ApiError::Conflict("this is not a text file; download it instead".into()))?;
    state.audit(
        &auth.username,
        "app.file.read",
        t.app.as_str(),
        file.as_str(),
    )?;
    Ok(Json(TextFile { text, version }))
}

#[utoipa::path(put, path = "/api/apps/{slug}/files/text", tag = "files",
    params(("slug" = String, Path, description = "App slug")),
    request_body = SaveText,
    responses((status = 200, body = SavedFile),
        (status = 400, body = ErrorBody),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "The file changed since it was opened"),
        (status = 502, body = ErrorBody)))]
pub(crate) async fn save_text(
    State(state): State<AppState>,
    auth: Authed,
    Path(raw): Path<String>,
    Json(body): Json<SaveText>,
) -> ApiResult<Json<SavedFile>> {
    let t = writable(&state, &auth, &raw)?;
    let file = file_path(&body.path)?;
    if body.text.len() > MAX_TEXT {
        return Err(ApiError::bad("the editor saves files up to 1 MiB"));
    }
    let mode = match &body.version {
        Some(v) => WriteMode::Update {
            version: FileVersion::parse(v).map_err(ApiError::BadRequest)?,
        },
        None => WriteMode::Create,
    };
    let mut upload = t.files.uploads.begin().await?;
    upload.write(body.text.as_bytes()).await?;
    upload.finish().await?;
    state.audit(
        &auth.username,
        "app.file.write",
        t.app.as_str(),
        file.as_str(),
    )?;
    let version = store_upload(&t, &file, upload.number, mode).await?;
    Ok(Json(SavedFile { version }))
}

/// Records a change that has no answer besides success, then runs it.
async fn change(
    state: &AppState,
    auth: &Authed,
    t: &Target<'_>,
    op: FileOp,
    action: &str,
    detail: &str,
) -> ApiResult<StatusCode> {
    state.audit(&auth.username, action, t.app.as_str(), detail)?;
    match run(&*t.files.access, op).await? {
        OkDetail::PathChanged => Ok(StatusCode::NO_CONTENT),
        _ => Err(unexpected()),
    }
}

#[utoipa::path(post, path = "/api/apps/{slug}/files/folder", tag = "files",
    params(("slug" = String, Path, description = "App slug")),
    request_body = NewFolder,
    responses((status = 204, description = "Created"),
        (status = 400, body = ErrorBody),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "The name is taken"),
        (status = 502, body = ErrorBody)))]
pub(crate) async fn make_folder(
    State(state): State<AppState>,
    auth: Authed,
    Path(raw): Path<String>,
    Json(body): Json<NewFolder>,
) -> ApiResult<StatusCode> {
    let t = writable(&state, &auth, &raw)?;
    let path = file_path(&body.path)?;
    let detail = path.as_str().to_owned();
    let op = FileOp::MakeDir(MakeDir {
        app: t.app.clone(),
        path,
    });
    change(&state, &auth, &t, op, "app.file.mkdir", &detail).await
}

#[utoipa::path(post, path = "/api/apps/{slug}/files/rename", tag = "files",
    params(("slug" = String, Path, description = "App slug")),
    request_body = RenameFile,
    responses((status = 204, description = "Renamed or moved"),
        (status = 400, body = ErrorBody),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "The new name is taken"),
        (status = 502, body = ErrorBody)))]
pub(crate) async fn rename_file(
    State(state): State<AppState>,
    auth: Authed,
    Path(raw): Path<String>,
    Json(body): Json<RenameFile>,
) -> ApiResult<StatusCode> {
    let t = writable(&state, &auth, &raw)?;
    let (from, to) = (file_path(&body.from)?, file_path(&body.to)?);
    let detail = format!("{} -> {}", from.as_str(), to.as_str());
    let op = FileOp::Rename(RenamePath {
        app: t.app.clone(),
        from,
        to,
    });
    change(&state, &auth, &t, op, "app.file.rename", &detail).await
}

#[utoipa::path(delete, path = "/api/apps/{slug}/files", tag = "files",
    params(("slug" = String, Path, description = "App slug"), RemoveQuery),
    responses((status = 204, description = "Deleted"),
        (status = 400, body = ErrorBody),
        (status = 403, body = ErrorBody, description = "Step-up required"),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "The folder is not empty"),
        (status = 502, body = ErrorBody)))]
pub(crate) async fn remove_file(
    State(state): State<AppState>,
    auth: Authed,
    Path(raw): Path<String>,
    Query(q): Query<RemoveQuery>,
) -> ApiResult<StatusCode> {
    let t = writable(&state, &auth, &raw)?;
    let path = file_path(&q.path)?;
    let detail = path.as_str().to_owned();
    let op = FileOp::Remove(RemovePath {
        app: t.app.clone(),
        path,
        recursive: q.recursive,
    });
    change(&state, &auth, &t, op, "app.file.remove", &detail).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_names_cannot_break_the_header() {
        assert_eq!(
            attachment("a b\"é;.txt"),
            "attachment; filename*=UTF-8''a%20b%22%C3%A9%3B.txt"
        );
    }
}
