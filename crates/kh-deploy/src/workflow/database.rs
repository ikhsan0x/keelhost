//! Jobs for an app's database (ADR-0019).

use std::time::Duration;

use kh_core::AppSlug;
use kh_jobs::Failure;
use kh_protocol::{
    AppName, AppRef, EnsureVolume, ImageRef, OkDetail, Operation, PullImage, RunDatabase,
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
        let image = ImageRef::parse(RunDatabase::IMAGE).map_err(Failure::permanent)?;
        let pull = Operation::DockerPullImage(PullImage {
            image: image.clone(),
        });
        let image = match self.helper.call(pull).await.map_err(helper_fail)? {
            OkDetail::ImagePulled { digest } => image.pinned_to(&digest),
            other => return Err(unexpected("pull", &other)),
        };
        let run = RunDatabase {
            app: app.clone(),
            image,
            password: database::password(&self.store, &self.key, slug.as_str(), self.now())?,
            memory_mib: row.memory_mib,
        };
        self.helper
            .call(Operation::DatabaseRun(run))
            .await
            .map_err(helper_fail)?;
        self.wait_ready(&app).await?;
        self.store
            .set_database_started(slug.as_str(), self.now())
            .map_err(store_fail)
    }

    async fn wait_ready(&self, app: &AppName) -> Result<(), Failure> {
        let deadline = tokio::time::Instant::now() + self.config.database_deadline;
        loop {
            let op = Operation::DatabaseStatus(AppRef { app: app.clone() });
            let lines = match self.helper.call(op).await.map_err(helper_fail)? {
                OkDetail::DatabaseStatus { ready: true, .. } => return Ok(()),
                OkDetail::DatabaseStatus { lines, .. } => lines,
                other => return Err(unexpected("database.status", &other)),
            };
            if tokio::time::Instant::now() >= deadline {
                let last = lines.last().map_or("", |l| l.text.as_str());
                return Err(Failure::permanent(format!(
                    "the database did not start within {} seconds: {last}",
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
}
