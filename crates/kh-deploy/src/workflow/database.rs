//! Jobs for an app's database and its Redis (ADR-0019, ADR-0027).

use std::time::Duration;

use kh_core::AppSlug;
use kh_jobs::Failure;
use kh_protocol::{
    AppName, AppRef, EnsureVolume, ImageRef, OkDetail, Operation, PullImage, RunCache, RunDatabase,
    VolumeKind,
};

use super::{Deployer, helper_fail, store_fail, unexpected};
use crate::source::Fetcher;
use crate::{Dns, Helper, Probe, app_name, database};

const POLL_EVERY: Duration = Duration::from_secs(1);

impl<H: Helper, D: Dns, P: Probe, F: Fetcher> Deployer<H, D, P, F> {
    fn database_app(
        &self,
        slug: &AppSlug,
    ) -> Result<(AppName, kh_store::databases::DatabaseRow), Failure> {
        let row = self
            .store
            .database(slug.as_str())
            .map_err(store_fail)?
            .ok_or_else(|| Failure::permanent("the app has no database"))?;
        let app = app_name(slug).map_err(|e| Failure::permanent(e.to_string()))?;
        Ok((app, row))
    }

    /// Creates the database, or starts it again with the newest minor
    /// version and the current settings. Its data stays.
    pub(super) async fn apply_database(&self, slug: &AppSlug) -> Result<(), Failure> {
        let (app, row) = self.database_app(slug)?;
        self.ensure_network(&app).await?;
        let volume = EnsureVolume {
            app: app.clone(),
            kind: VolumeKind::Database,
            size_mib: row.size_mib,
        };
        self.helper
            .call(Operation::VolumeEnsure(volume))
            .await
            .map_err(helper_fail)?;
        let engine = database::engine(&row)?;
        let run = RunDatabase {
            app: app.clone(),
            engine,
            image: self.pull_official(engine.image()).await?,
            password: database::password(&self.store, &self.key, slug.as_str(), self.now())?,
            memory_mib: row.memory_mib,
        };
        self.helper
            .call(Operation::DatabaseRun(run))
            .await
            .map_err(helper_fail)?;
        let status = Operation::DatabaseStatus(AppRef { app });
        self.wait_ready("database", status).await?;
        self.store
            .set_database_started(slug.as_str(), self.now())
            .map_err(store_fail)
    }

    /// The newest image under a tag, pinned to its digest.
    async fn pull_official(&self, tag: &str) -> Result<ImageRef, Failure> {
        let image = ImageRef::parse(tag).map_err(Failure::permanent)?;
        let pull = Operation::DockerPullImage(PullImage {
            image: image.clone(),
        });
        match self.helper.call(pull).await.map_err(helper_fail)? {
            OkDetail::ImagePulled { digest } => Ok(image.pinned_to(&digest)),
            other => Err(unexpected("pull", &other)),
        }
    }

    /// Asks `status` until the server answers.
    async fn wait_ready(&self, what: &str, status: Operation) -> Result<(), Failure> {
        let deadline = tokio::time::Instant::now() + self.config.database_deadline;
        loop {
            let op = status.clone();
            let lines = match self.helper.call(op).await.map_err(helper_fail)? {
                OkDetail::DatabaseStatus { ready: true, .. } => return Ok(()),
                OkDetail::DatabaseStatus { lines, .. } => lines,
                other => return Err(unexpected(status.name(), &other)),
            };
            if tokio::time::Instant::now() >= deadline {
                let last = lines.last().map_or("", |l| l.text.as_str());
                return Err(Failure::permanent(format!(
                    "the {what} did not start within {} seconds: {last}",
                    self.config.database_deadline.as_secs()
                )));
            }
            tokio::time::sleep(POLL_EVERY).await;
        }
    }

    pub(super) async fn dump_database(&self, slug: &AppSlug) -> Result<(), Failure> {
        let (app, _) = self.database_app(slug)?;
        let made = database::dump(&*self.helper, &self.store, &app, self.now()).await;
        made.map(|_| ())
            .map_err(|e| Failure::permanent(e.to_string()))
    }

    /// The volume and the password stay: a new database finds the data.
    pub(super) async fn remove_database(&self, slug: &AppSlug) -> Result<(), Failure> {
        let (app, _) = self.database_app(slug)?;
        self.helper
            .call(Operation::DatabaseRemove(AppRef { app }))
            .await
            .map_err(helper_fail)?;
        self.store
            .delete_database(slug.as_str())
            .map_err(store_fail)
            .map(|_| ())
    }

    fn cache_app(&self, slug: &AppSlug) -> Result<(AppName, u32), Failure> {
        let row = self
            .store
            .cache(slug.as_str())
            .map_err(store_fail)?
            .ok_or_else(|| Failure::permanent("the app has no Redis"))?;
        let app = app_name(slug).map_err(|e| Failure::permanent(e.to_string()))?;
        Ok((app, row.memory_mib))
    }

    /// Creates the app's Redis, or starts it again, empty, with the newest
    /// version and the current settings.
    pub(super) async fn apply_cache(&self, slug: &AppSlug) -> Result<(), Failure> {
        let (app, memory_mib) = self.cache_app(slug)?;
        self.ensure_network(&app).await?;
        let run = RunCache {
            app: app.clone(),
            image: self.pull_official(RunCache::IMAGE).await?,
            password: database::cache_password(&self.store, &self.key, slug.as_str(), self.now())?,
            memory_mib,
        };
        self.helper
            .call(Operation::CacheRun(run))
            .await
            .map_err(helper_fail)?;
        let status = Operation::CacheStatus(AppRef { app });
        self.wait_ready("Redis", status).await?;
        self.store
            .set_cache_started(slug.as_str(), self.now())
            .map_err(store_fail)
    }

    pub(super) async fn remove_cache(&self, slug: &AppSlug) -> Result<(), Failure> {
        let (app, _) = self.cache_app(slug)?;
        self.helper
            .call(Operation::CacheRemove(AppRef { app }))
            .await
            .map_err(helper_fail)?;
        self.store
            .delete_cache(slug.as_str())
            .map_err(store_fail)
            .map(|_| ())
    }
}
