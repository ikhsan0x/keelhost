//! Which images the server still needs, and removing the rest (ADR-0031).

use std::collections::BTreeSet;
use std::sync::Arc;

use kh_protocol::{CleanImages, ImageDigest, ImageRef, OkDetail, Operation};
use kh_store::apps::{DeploymentRow, state};
use kh_store::{Store, StoreError};
use thiserror::Error;

use crate::backup::BoxFuture;
use crate::{Helper, HelperError};

/// Setting: how many earlier versions of each app stay ready for a rollback.
pub const KEEP_VERSIONS: &str = "images.keep_versions";
pub const DEFAULT_KEEP_VERSIONS: u32 = 5;
pub const KEEP_VERSIONS_RANGE: std::ops::RangeInclusive<u32> = 1..=50;

#[derive(Debug, Error)]
pub enum ImageError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Helper(#[from] HelperError),
    #[error(
        "{0} images are kept for rollbacks, more than one cleanup can take care of; keep fewer versions per app"
    )]
    TooMany(usize),
}

/// The answer of `docker.clean_images`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ImageUsage {
    /// Images removed, or that would be.
    pub removed: u32,
    pub freed_bytes: u64,
    pub images: u32,
    pub total_bytes: u64,
}

/// Counts images for the API, which gets this and not a whole [`Helper`].
pub trait ImageCount: Send + Sync {
    fn count(&self) -> BoxFuture<'_, Result<ImageUsage, ImageError>>;
}

pub struct Images<H> {
    pub store: Arc<Store>,
    pub helper: Arc<H>,
}

impl<H> std::fmt::Debug for Images<H> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Images")
    }
}

/// How many versions to keep; a stored value that makes no sense counts as
/// none.
pub fn keep_versions(store: &Store) -> Result<u32, StoreError> {
    let stored = store.setting(KEEP_VERSIONS)?;
    Ok(stored
        .and_then(|v| v.parse().ok())
        .filter(|n| KEEP_VERSIONS_RANGE.contains(n))
        .unwrap_or(DEFAULT_KEEP_VERSIONS))
}

/// What a cleanup asks for, and the deployments whose image it gives up.
#[derive(Debug, Default, PartialEq, Eq)]
struct Verdict {
    keep: Vec<ImageDigest>,
    drop: Vec<ImageRef>,
    given_up: Vec<i64>,
}

/// The image a deployment ran, if it got that far and it is recorded with
/// its digest.
pub(crate) fn image_of(row: &DeploymentRow) -> Option<(ImageRef, ImageDigest)> {
    let image = ImageRef::parse(row.image.as_deref()?).ok()?;
    let digest = image.digest()?.clone();
    Some((image, digest))
}

/// Splits one app's deployments, newest first. What is live and the last
/// `versions` different images before it stay.
fn sort_out(
    rows: Vec<DeploymentRow>,
    versions: u32,
    keep: &mut BTreeSet<String>,
) -> Vec<DeploymentRow> {
    let mut mine = BTreeSet::new();
    let mut earlier = 0;
    let mut rest = Vec::new();
    // The live version may be older than one that failed after it.
    let (current, others): (Vec<_>, Vec<_>) = rows
        .into_iter()
        .partition(|r| r.state == state::LIVE || r.state == state::STARTING);
    for row in &current {
        mine.extend(image_of(row).map(|(_, d)| d.as_str().to_owned()));
    }
    for row in others {
        let digest = image_of(&row).map(|(_, d)| d.as_str().to_owned());
        match digest.filter(|_| row.can_roll_back()) {
            Some(d) if mine.contains(&d) => {}
            Some(d) if earlier < versions => {
                earlier += 1;
                mine.insert(d);
            }
            _ => rest.push(row),
        }
    }
    keep.extend(mine);
    rest
}

/// `gone` are images of an app that has just been deleted.
fn decide(store: &Store, gone: &[ImageRef]) -> Result<Verdict, ImageError> {
    let versions = keep_versions(store)?;
    let mut keep = BTreeSet::new();
    let mut rest = Vec::new();
    for slug in store.app_slugs()? {
        rest.extend(sort_out(
            store.deployments(&slug, u32::MAX)?,
            versions,
            &mut keep,
        ));
    }
    if keep.len() > CleanImages::MAX_KEEP {
        return Err(ImageError::TooMany(keep.len()));
    }
    let mut drop: Vec<ImageRef> = Vec::new();
    // Returns false if it has to wait for the next cleanup.
    let mut take = |image: &ImageRef| {
        let kept = image.digest().is_none_or(|d| keep.contains(d.as_str()));
        if image.is_built() || drop.contains(image) {
            return !kept;
        }
        if kept || drop.len() == CleanImages::MAX_DROP {
            return false;
        }
        drop.push(image.clone());
        true
    };
    for image in gone {
        take(image);
    }
    let mut given_up = Vec::new();
    for row in rest.iter().filter(|r| !r.image_cleaned) {
        let done = match image_of(row) {
            Some((image, _)) => take(&image),
            // A build that failed. What it left has no name.
            None => row.state == state::FAILED && row.source_commit.is_some(),
        };
        if done {
            given_up.push(row.id);
        }
    }
    Ok(Verdict {
        keep: keep
            .iter()
            .filter_map(|d| ImageDigest::parse(d).ok())
            .collect(),
        drop,
        given_up,
    })
}

impl<H: Helper> Images<H> {
    async fn ask(&self, verdict: &Verdict, dry_run: bool) -> Result<ImageUsage, ImageError> {
        let op = Operation::DockerCleanImages(CleanImages {
            keep: verdict.keep.clone(),
            drop: verdict.drop.clone(),
            dry_run,
        });
        match self.helper.call(op).await? {
            OkDetail::ImagesCleaned {
                removed,
                freed_bytes,
                images,
                total_bytes,
            } => Ok(ImageUsage {
                removed,
                freed_bytes,
                images,
                total_bytes,
            }),
            other => Err(HelperError::Protocol(format!(
                "unexpected answer to docker.clean_images: {other:?}"
            ))
            .into()),
        }
    }

    /// Removes what no app needs. Never runs next to a deploy: an image
    /// that was just built or pulled belongs to nothing yet.
    pub(crate) async fn clean(&self) -> Result<ImageUsage, ImageError> {
        self.carry_out(decide(&self.store, &[])?).await
    }

    /// The same after a deploy or after an app was deleted, if that left
    /// anything behind. `gone` are the images of the deleted app.
    pub(crate) async fn clean_after(&self, gone: &[ImageRef]) -> Result<(), ImageError> {
        let verdict = decide(&self.store, gone)?;
        if !verdict.given_up.is_empty() || !gone.is_empty() {
            self.carry_out(verdict).await?;
        }
        Ok(())
    }

    async fn carry_out(&self, verdict: Verdict) -> Result<ImageUsage, ImageError> {
        let done = self.ask(&verdict, false).await?;
        self.store.mark_images_cleaned(&verdict.given_up)?;
        if done.removed > 0 {
            tracing::info!(
                removed = done.removed,
                freed = done.freed_bytes,
                "old images removed"
            );
            let detail = format!("{} images, {} bytes", done.removed, done.freed_bytes);
            self.store.audit("system", "images.clean", "", &detail)?;
        }
        Ok(done)
    }
}

impl<H: Helper> ImageCount for Images<H> {
    fn count(&self) -> BoxFuture<'_, Result<ImageUsage, ImageError>> {
        Box::pin(async move { self.ask(&decide(&self.store, &[])?, true).await })
    }
}

#[cfg(test)]
mod tests;
