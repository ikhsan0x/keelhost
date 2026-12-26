//! Stop, start and restart of the live container (ADR-0016).

use kh_core::AppSlug;
use kh_jobs::Failure;
use kh_protocol::{AppDeployment, Operation};

use super::{Deployer, helper_fail, store_fail};
use crate::source::Fetcher;
use crate::{Dns, Helper, Probe, app_name};

impl<H: Helper, D: Dns, P: Probe, F: Fetcher> Deployer<H, D, P, F> {
    /// The live container and the port it is reached on.
    pub(super) fn live_container(&self, slug: &AppSlug) -> Result<(AppDeployment, u16), Failure> {
        let live = self
            .store
            .live_deployment(slug.as_str())
            .map_err(store_fail)?
            .ok_or_else(|| Failure::permanent("the app has no live deployment"))?;
        let port = live
            .host_port
            .ok_or_else(|| Failure::permanent("live deployment has no port"))?;
        let target = AppDeployment {
            app: app_name(slug).map_err(|e| Failure::permanent(e.to_string()))?,
            deployment: u64::try_from(live.id)
                .map_err(|_| Failure::permanent("bad deployment id"))?,
        };
        Ok((target, port))
    }

    fn mark_stopped(&self, slug: &AppSlug, stopped: bool) -> Result<(), Failure> {
        self.store
            .set_app_stopped(slug.as_str(), stopped, self.now())
            .map_err(store_fail)
            .map(|_| ())
    }

    /// Marked first, so the monitor never sees a container go down that it
    /// believes should run. Taken back if the container could not be stopped.
    pub(super) async fn stop(&self, slug: &AppSlug) -> Result<(), Failure> {
        let (target, _) = self.live_container(slug)?;
        self.mark_stopped(slug, true)?;
        match self.helper.call(Operation::DockerStopApp(target)).await {
            Ok(_) => Ok(()),
            Err(e) => {
                self.mark_stopped(slug, false)?;
                Err(helper_fail(e))
            }
        }
    }

    /// The app counts as wanted from the moment its container runs, so one
    /// that never answers fails the job and also raises the usual alert.
    pub(super) async fn start(&self, slug: &AppSlug) -> Result<(), Failure> {
        let (target, port) = self.live_container(slug)?;
        self.helper
            .call(Operation::DockerStartApp(target))
            .await
            .map_err(helper_fail)?;
        self.mark_stopped(slug, false)?;
        self.probe
            .wait_healthy(port, self.config.health_deadline)
            .await
            .map_err(|e| Failure::permanent(format!("the app did not answer on its port: {e}")))
    }

    /// Unlike a deploy this has a short downtime: the same container goes
    /// down and comes back, with the settings it was created with.
    pub(super) async fn restart(&self, slug: &AppSlug) -> Result<(), Failure> {
        let (target, _) = self.live_container(slug)?;
        self.helper
            .call(Operation::DockerStopApp(target))
            .await
            .map_err(helper_fail)?;
        self.start(slug).await
    }
}
