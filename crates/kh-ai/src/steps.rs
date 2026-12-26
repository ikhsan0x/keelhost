//! What a runbook or the model may ask for. The panel resolves a request
//! against its own data before it becomes a `kh_core::PlanStep`, so nothing
//! in here is trusted: not the app, not the deployment, not the size.

use kh_core::AppSlug;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum StepRequest {
    Restart {
        app: AppSlug,
    },
    Redeploy {
        app: AppSlug,
    },
    Rollback {
        app: AppSlug,
        to_deployment: u64,
    },
    /// Sets the app's domains up again as they are. There is no way to ask
    /// for other domains.
    ReapplyRoute {
        app: AppSlug,
    },
    SetMemory {
        app: AppSlug,
        memory_mib: u32,
    },
}

impl StepRequest {
    pub fn app(&self) -> &AppSlug {
        match self {
            StepRequest::Restart { app }
            | StepRequest::Redeploy { app }
            | StepRequest::Rollback { app, .. }
            | StepRequest::ReapplyRoute { app }
            | StepRequest::SetMemory { app, .. } => app,
        }
    }

    /// One flat object instead of a union: many models and
    /// OpenAI-compatible servers handle `anyOf` badly.
    pub(crate) fn schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["restart", "redeploy", "rollback", "reapply_route", "set_memory"],
                    "description": "restart: same container again. redeploy: fetch the source again and replace the container; needed for changed settings. rollback: run an earlier version. reapply_route: set up DNS and HTTPS for the current domains again. set_memory: new memory limit, must be followed by redeploy."
                },
                "app": {"type": "string"},
                "to_deployment": {"type": "integer", "description": "Only for rollback: a deployment with can_roll_back true."},
                "memory_mib": {"type": "integer", "description": "Only for set_memory: 64 to 16384."}
            },
            "required": ["action", "app"]
        })
    }
}
