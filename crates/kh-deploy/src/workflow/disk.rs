//! Growing and deleting volumes, and cleaning up images (ADR-0030,
//! ADR-0031).

use kh_core::AppSlug;
use kh_jobs::Failure;
use kh_protocol::{
    AppName, DestroyVolume, EnsureVolume, ErrorCode, ImageRef, OkDetail, Operation, VolumeKind,
};
use kh_store::apps::AppRow;

use super::{Deployer, helper_fail, store_fail, unexpected};
use crate::images::{ImageError, Images};
use crate::source::Fetcher;
use crate::{Dns, Helper, HelperError, Probe, app_name};

fn kind(database: bool) -> VolumeKind {
    if database {
        VolumeKind::Database
    } else {
        VolumeKind::App
    }
}

fn mib(bytes: u64) -> u32 {
    u32::try_from(bytes >> 20).unwrap_or(u32::MAX)
}

fn image_fail(e: ImageError) -> Failure {
    match e {
        ImageError::Store(e) => store_fail(e),
        ImageError::Helper(e) => helper_fail(e),
        e @ ImageError::TooMany(_) => Failure::permanent(e.to_string()),
    }
}

impl<H: Helper, D: Dns, P: Probe, F: Fetcher> Deployer<H, D, P, F> {
    fn name_of(slug: &AppSlug) -> Result<AppName, Failure> {
        app_name(slug).map_err(|e| Failure::permanent(e.to_string()))
    }

    /// A growth that was cut off can leave the volume larger than the panel
    /// believes. What is on the disk is right.
    pub(super) fn record_volume_size(&self, app: &AppRow, size_bytes: u64) -> Result<(), Failure> {
        let known = app.volume.as_ref().map(|v| v.size_mib);
        if known.is_some_and(|known| known < mib(size_bytes)) {
            self.store
                .set_volume_size(&app.slug, mib(size_bytes), self.now())
                .map_err(store_fail)?;
        }
        Ok(())
    }

    /// The app keeps running. A volume that does not exist yet is made with
    /// the new size on the next deploy.
    pub(super) async fn grow_volume(
        &self,
        slug: &AppSlug,
        database: bool,
        size_mib: u32,
    ) -> Result<(), Failure> {
        let op = Operation::VolumeGrow(EnsureVolume {
            app: Self::name_of(slug)?,
            kind: kind(database),
            size_mib,
        });
        let size_mib = match self.helper.call(op).await {
            Ok(OkDetail::VolumeReady { size_bytes, .. }) => mib(size_bytes),
            Ok(other) => return Err(unexpected("volume.grow", &other)),
            Err(HelperError::Refused {
                code: ErrorCode::NotFound,
                ..
            }) => size_mib,
            Err(e) => return Err(helper_fail(e)),
        };
        let slug = slug.as_str();
        if database {
            self.store.set_database_size(slug, size_mib)
        } else {
            self.store.set_volume_size(slug, size_mib, self.now())
        }
        .map_err(store_fail)?;
        self.volumes_changed.notify_one();
        Ok(())
    }

    /// Looks again whether anything still has the volume: that may have
    /// changed since the job was queued.
    pub(super) async fn destroy_volume(
        &self,
        slug: &AppSlug,
        database: bool,
    ) -> Result<(), Failure> {
        let app = Self::name_of(slug)?;
        if self.volume_owner(slug.as_str(), database)? {
            return Err(Failure::permanent(
                "the volume is in use again, so it was not deleted",
            ));
        }
        let op = Operation::VolumeDestroy(DestroyVolume {
            app,
            kind: kind(database),
        });
        let existed = match self.helper.call(op).await.map_err(helper_fail)? {
            OkDetail::VolumeDestroyed { existed } => existed,
            other => return Err(unexpected("volume.destroy", &other)),
        };
        self.volumes_changed.notify_one();
        let detail = match (database, existed) {
            (_, false) => "it was gone already",
            (true, true) => "database",
            (false, true) => "",
        };
        self.store
            .audit("system", "volume.destroyed", slug.as_str(), detail)
            .map_err(store_fail)
            .map(|_| ())
    }

    /// Whether an app or a database is set up to use the volume.
    fn volume_owner(&self, slug: &str, database: bool) -> Result<bool, Failure> {
        if database {
            return Ok(self.store.database(slug).map_err(store_fail)?.is_some());
        }
        let app = self.store.app(slug).map_err(store_fail)?;
        Ok(app.is_some_and(|a| a.volume.is_some()))
    }

    fn images(&self) -> Images<H> {
        Images {
            store: self.store.clone(),
            helper: self.helper.clone(),
        }
    }

    pub(super) async fn clean_images(&self) -> Result<(), Failure> {
        self.images().clean().await.map(|_| ()).map_err(image_fail)
    }

    /// Best effort: what stays is found again after the next deploy.
    pub(super) async fn clean_up(&self, gone: &[ImageRef]) {
        if let Err(e) = self.images().clean_after(gone).await {
            tracing::warn!(error = %e, "could not clean up old images");
        }
    }
}
