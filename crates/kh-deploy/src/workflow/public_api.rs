//! The panel's public address: its DNS record and its route (ADR-0035).

use kh_jobs::Failure;
use kh_protocol::{Hostname, OkDetail, Operation, SetPublicApi};
use kh_store::Store;

use super::{Deployer, helper_fail, settings, store_fail, unexpected};
use crate::source::Fetcher;
use crate::{Dns, Helper, Probe};

fn stored_host(store: &Store) -> Result<Option<String>, Failure> {
    store.setting(settings::PUBLIC_API_HOST).map_err(store_fail)
}

async fn set_route(helper: &impl Helper, host: Option<&str>) -> Result<(), Failure> {
    let host = host.map(Hostname::parse).transpose();
    let host = host.map_err(|e| Failure::permanent(format!("public address: {e}")))?;
    let op = Operation::CaddySetPublicApi(SetPublicApi { host });
    match helper.call(op).await.map_err(helper_fail)? {
        OkDetail::RouteApplied { .. } | OkDetail::RouteRemoved { .. } => Ok(()),
        other => Err(unexpected("caddy.set_public_api", &other)),
    }
}

impl<H: Helper, D: Dns, P: Probe, F: Fetcher> Deployer<H, D, P, F> {
    /// Makes Caddy do what the settings say. DNS records of an earlier
    /// address stay, as those of an app's earlier domains do.
    pub(super) async fn apply_public_api(&self) -> Result<(), Failure> {
        let host = stored_host(&self.store)?;
        if let Some(host) = &host {
            self.ensure_dns(std::slice::from_ref(host)).await?;
        }
        set_route(&*self.helper, host.as_deref()).await
    }
}

/// Run once when the panel starts, if there is a public address. After an
/// update or on a restored server, Caddy may have an older route or none.
/// Without the panel's own listener behind it the route goes: another
/// program that took the port would get what is meant for the panel.
pub async fn settle_public_api(store: &Store, helper: &impl Helper, listening: bool) {
    let settled = match stored_host(store) {
        Ok(None) => return,
        Ok(Some(host)) => set_route(helper, listening.then_some(host.as_str())).await,
        Err(e) => Err(e),
    };
    if let Err(e) = settled {
        tracing::warn!(error = %e.message, "could not settle the public address");
    }
}
