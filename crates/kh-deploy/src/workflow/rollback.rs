//! Rollback: runs the image of an earlier deployment again (ADR-0015).

use kh_core::{AppSlug, DeploymentId};
use kh_jobs::Failure;
use kh_protocol::{ImageRef, Operation, PullImage};
use kh_store::apps::DeploymentRow;

use super::{Deployer, helper_fail, store_fail};
use crate::source::Fetcher;
use crate::{Dns, Helper, HelperError, Probe, hostnames};

/// The image and container port `from` ran with.
fn recorded(from: &DeploymentRow) -> Result<(ImageRef, u16), Failure> {
    if !from.can_roll_back() {
        return Err(Failure::permanent(format!(
            "deployment {} cannot be rolled back to",
            from.id
        )));
    }
    Ok((
        recorded_image(from)?,
        from.container_port.unwrap_or_default(),
    ))
}

/// The image a deployment ran, by digest alone: a tag would not say what
/// really runs.
pub(crate) fn recorded_image(from: &DeploymentRow) -> Result<ImageRef, Failure> {
    let image = from
        .image
        .as_deref()
        .ok_or_else(|| Failure::permanent("its image was not recorded; deploy the app again"))?;
    let image = ImageRef::parse(image)
        .map_err(|e| Failure::permanent(format!("stored image is invalid: {e}")))?;
    let digest = image
        .digest()
        .cloned()
        .ok_or_else(|| Failure::permanent("the stored image has no digest"))?;
    Ok(image.pinned_to(&digest))
}

impl<H: Helper, D: Dns, P: Probe, F: Fetcher> Deployer<H, D, P, F> {
    /// Same path as a deploy, except that the image is already known: the
    /// new container has to answer before the route moves to it.
    pub(super) async fn roll_back(&self, slug: &AppSlug, to: DeploymentId) -> Result<(), Failure> {
        let t = self.target(slug)?;
        let from = i64::try_from(to.0)
            .ok()
            .map(|id| self.store.deployment(id))
            .transpose()
            .map_err(store_fail)?
            .flatten()
            .filter(|d| d.app_slug == slug.as_str())
            .ok_or_else(|| Failure::permanent("the app has no such deployment"))?;
        let (image, port) = recorded(&from)?;
        let hosts = hostnames(&t.row.domains).map_err(|e| Failure::permanent(e.to_string()))?;
        self.ensure_dns(&t.row.domains).await?;
        let id = self
            .store
            .create_rollback(slug.as_str(), from.id, self.now())
            .map_err(store_fail)?;
        let started = match self.fetch_recorded(&t.name, &image).await {
            Ok(()) => self.start_and_route(&t, id, image, port, hosts).await,
            Err(f) => Err(f),
        };
        self.settle(&t, id, started).await
    }

    /// Images built here exist only on this server. Pulled ones are asked
    /// for again in case Docker's copy was cleaned up, but a registry that
    /// refuses must not block going back to an image that is still here.
    async fn fetch_recorded(
        &self,
        app: &kh_protocol::AppName,
        image: &ImageRef,
    ) -> Result<(), Failure> {
        self.ensure_network(app).await?;
        if image.is_built() {
            return Ok(());
        }
        let pull = Operation::DockerPullImage(PullImage {
            image: image.clone(),
        });
        match self.helper.call(pull).await {
            Err(e @ HelperError::Refused { .. }) => {
                tracing::warn!(image = image.as_str(), error = %e, "could not pull; using the local copy");
                Ok(())
            }
            Err(e) => Err(helper_fail(e)),
            Ok(_) => Ok(()),
        }
    }
}
