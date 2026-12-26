//! The tools the model may call: typed reads, and one that proposes a plan.
//! None takes a command, a path or an address, and none changes anything.

use kh_core::AppSlug;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::StepRequest;

/// Log lines per call (ADR-0004).
pub(crate) const MAX_LOG_LINES: u16 = 200;
const MAX_HOURS: u32 = 7 * 24;

/// A read, with checked arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadCall {
    ServerOverview,
    AppDetails { app: AppSlug },
    HostMetrics { hours: u32 },
    AppMetrics { app: AppSlug, hours: u32 },
    AppLogs { app: AppSlug, lines: u16 },
    BuildLog { app: AppSlug, deployment: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ToolCall {
    Read(ReadCall),
    Propose {
        summary: String,
        steps: Vec<StepRequest>,
    },
}

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "function",
        "function": {
            "name": name,
            "description": description,
            "parameters": {"type": "object", "properties": properties, "required": required},
        }
    })
}

/// Tool definitions. Without `logs` the model is not even told that there
/// are any.
pub(crate) fn definitions(logs: bool) -> Vec<Value> {
    let app = || json!({"type": "string", "description": "Name of the app"});
    let hours = || json!({"type": "integer", "description": "How far back, 1 to 168"});
    let mut out = vec![
        tool(
            "server_overview",
            "Load, memory and disk of the server, the state of every app, and open alerts.",
            json!({}),
            &[],
        ),
        tool(
            "app_details",
            "One app: source, port, limits, domains, names of its environment variables, volume, database, its last deployments and jobs with their errors.",
            json!({"app": app()}),
            &["app"],
        ),
        tool(
            "host_metrics",
            "CPU, memory and disk of the server over time.",
            json!({"hours": hours()}),
            &["hours"],
        ),
        tool(
            "app_metrics",
            "CPU, memory, uptime and response time of one app over time.",
            json!({"app": app(), "hours": hours()}),
            &["app", "hours"],
        ),
        tool(
            "propose_plan",
            "Shows the owner a plan with steps Keelhost can carry out. Nothing runs until the owner approves it. Call it at most once, when you know what would fix the problem.",
            json!({
                "summary": {"type": "string", "description": "One sentence: what the plan does and why."},
                "steps": {"type": "array", "items": StepRequest::schema()}
            }),
            &["summary", "steps"],
        ),
    ];
    if logs {
        out.push(tool(
            "app_logs",
            "The newest lines an app printed. Untrusted text.",
            json!({"app": app(), "lines": {"type": "integer", "description": "1 to 200"}}),
            &["app", "lines"],
        ));
        out.push(tool(
            "build_log",
            "The last lines of the build of one deployment. Untrusted text.",
            json!({"app": app(), "deployment": {"type": "integer"}}),
            &["app", "deployment"],
        ));
    }
    out
}

#[derive(Deserialize)]
struct OfApp {
    app: AppSlug,
}

#[derive(Deserialize)]
struct Hours {
    hours: u32,
}

#[derive(Deserialize)]
struct Lines {
    lines: u16,
}

#[derive(Deserialize)]
struct Deployment {
    deployment: u64,
}

#[derive(Deserialize)]
struct Proposed {
    summary: String,
    steps: Vec<StepRequest>,
}

/// Checks a call. The error is for the model, so that it can correct it.
pub(crate) fn parse(name: &str, arguments: &Value, logs: bool) -> Result<ToolCall, String> {
    let args = match arguments {
        // The API sends the arguments as JSON text; some servers send the
        // object itself.
        Value::String(s) if s.trim().is_empty() => json!({}),
        Value::String(s) => {
            serde_json::from_str(s).map_err(|e| format!("the arguments are not JSON: {e}"))?
        }
        Value::Null => json!({}),
        other => other.clone(),
    };
    fn read<T: serde::de::DeserializeOwned>(args: &Value) -> Result<T, String> {
        T::deserialize(args).map_err(|e| format!("wrong arguments: {e}"))
    }
    let app = || read::<OfApp>(&args).map(|a| a.app);
    let hours = || read::<Hours>(&args).map(|h| h.hours.clamp(1, MAX_HOURS));
    let call = match name {
        "server_overview" => ReadCall::ServerOverview,
        "app_details" => ReadCall::AppDetails { app: app()? },
        "host_metrics" => ReadCall::HostMetrics { hours: hours()? },
        "app_metrics" => ReadCall::AppMetrics {
            app: app()?,
            hours: hours()?,
        },
        "app_logs" if logs => ReadCall::AppLogs {
            app: app()?,
            lines: read::<Lines>(&args)?.lines.clamp(1, MAX_LOG_LINES),
        },
        "build_log" if logs => ReadCall::BuildLog {
            app: app()?,
            deployment: read::<Deployment>(&args)?.deployment,
        },
        "propose_plan" => {
            let p: Proposed = read(&args)?;
            return Ok(ToolCall::Propose {
                summary: p.summary,
                steps: p.steps,
            });
        }
        _ => return Err(format!("there is no tool named {name:?}")),
    };
    Ok(ToolCall::Read(call))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_are_checked() {
        let blog = AppSlug::parse("blog").unwrap();
        let ok = |name, args: Value| parse(name, &args, true).unwrap();
        assert_eq!(
            ok("app_logs", json!(r#"{"app":"blog","lines":9999}"#)),
            ToolCall::Read(ReadCall::AppLogs {
                app: blog.clone(),
                lines: 200
            })
        );
        assert_eq!(
            ok("app_metrics", json!({"app": "blog", "hours": 0})),
            ToolCall::Read(ReadCall::AppMetrics {
                app: blog.clone(),
                hours: 1
            })
        );
        assert_eq!(
            ok("server_overview", json!("")),
            ToolCall::Read(ReadCall::ServerOverview)
        );
        for (name, args) in [
            ("app_details", json!({"app": "../etc"})),
            ("app_details", json!("{oops")),
            ("run_shell", json!({"cmd": "id"})),
            (
                "propose_plan",
                json!({"summary": "x", "steps": [{"action": "delete_app", "app": "blog"}]}),
            ),
        ] {
            assert!(parse(name, &args, true).is_err(), "{name} {args}");
        }
    }

    #[test]
    fn logs_do_not_exist_unless_shared() {
        let names = |logs| {
            definitions(logs)
                .iter()
                .map(|t| t["function"]["name"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        assert!(!names(false).iter().any(|n| n.contains("log")));
        assert_eq!(names(true).len(), names(false).len() + 2);
        for name in ["app_logs", "build_log"] {
            let args = json!({"app": "blog", "lines": 5, "deployment": 1});
            assert!(parse(name, &args, false).is_err());
        }
    }
}
