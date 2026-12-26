//! The tools, as a table. A tool is one endpoint of the panel's API with
//! typed arguments: no command, no path, no address, no secret. Which token
//! may use it is decided by the API's own list (`kh-api/src/access.rs`).
//!
//! Left out on purpose: whatever needs the rights `configure` or `data`. A
//! model that reads logs, which strangers write into, must not also choose
//! what code runs, and values it sets or reads would pass through its
//! provider. `propose_plan` is there for the rest.

use kh_ai::StepRequest;
use kh_core::AppSlug;
use serde::Deserialize;
use serde_json::{Map, Value, json};

/// Lines of a log in one answer.
const MAX_LINES: u64 = 200;
const DEFAULT_LINES: u64 = 100;
const MAX_SUMMARY: usize = 300;

/// What using a tool does to the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    Read,
    /// Adds something, or starts something that does not disturb an app.
    Add,
    /// Can interrupt or replace what is running.
    Disturb,
}

/// How an answer is written down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Json,
    /// A list of samples with the same fields.
    Series,
    /// Something with the lines a program printed.
    Log,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Arg {
    App,
    /// A number from an earlier answer: its name, the placeholder in the
    /// path, and where to get it.
    Id(&'static str, &'static str, &'static str),
    Lines,
    Range,
    OpenOnly,
}

/// What stands behind a tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Behind {
    /// `METHOD /path/{with}/{placeholders}`, as in the API's own list.
    Api(&'static str),
    Propose,
    Plan,
}

#[derive(Debug, Clone, Copy)]
pub struct Tool {
    pub name: &'static str,
    title: &'static str,
    description: &'static str,
    pub effect: Effect,
    pub shape: Shape,
    args: &'static [Arg],
    behind: Behind,
}

const fn read(
    name: &'static str,
    title: &'static str,
    description: &'static str,
    args: &'static [Arg],
    endpoint: &'static str,
) -> Tool {
    Tool {
        name,
        title,
        description,
        effect: Effect::Read,
        shape: Shape::Json,
        args,
        behind: Behind::Api(endpoint),
    }
}

const fn act(
    effect: Effect,
    name: &'static str,
    title: &'static str,
    description: &'static str,
    args: &'static [Arg],
    endpoint: &'static str,
) -> Tool {
    Tool {
        effect,
        ..read(name, title, description, args, endpoint)
    }
}

const fn shaped(shape: Shape, tool: Tool) -> Tool {
    Tool { shape, ..tool }
}

const DEPLOYMENT: Arg = Arg::Id("deployment", "{id}", "Id of a deployment, from get_app");
const SCHEDULE: Arg = Arg::Id("schedule", "{id}", "Id of a schedule, from list_schedules");
const RUN: Arg = Arg::Id("run", "{run}", "Id of a run, from list_schedule_runs");
const JOB: Arg = Arg::Id("job", "{id}", "Id of a job");
const PLAN: Arg = Arg::Id("plan", "{id}", "Id of a plan, from propose_plan");

/// In the order they are listed.
pub const TOOLS: &[Tool] = &[
    read(
        "get_access",
        "What this connection may do",
        "The rights, apps and expiry date of the token this connection uses. Call it when a tool you expected is missing.",
        &[],
        "GET /api/token",
    ),
    read(
        "get_overview",
        "Server overview",
        "Load, memory and disk of the server, the state of every app, and open alerts. A good first look.",
        &[],
        "GET /api/overview",
    ),
    read(
        "list_apps",
        "List apps",
        "Every app with its source, domains, limits and live deployment.",
        &[],
        "GET /api/apps",
    ),
    read(
        "get_app",
        "Show an app",
        "One app: source, port, limits, domains, names (not values) of its environment variables, volume, database, and its latest deployments and jobs with their errors.",
        &[Arg::App],
        "GET /api/apps/{slug}",
    ),
    shaped(
        Shape::Series,
        read(
            "get_server_metrics",
            "Server metrics",
            "CPU, memory, disk and network of the server over time.",
            &[Arg::Range],
            "GET /api/metrics/host",
        ),
    ),
    shaped(
        Shape::Series,
        read(
            "get_app_metrics",
            "App metrics",
            "CPU, memory, uptime and response time of one app over time.",
            &[Arg::App, Arg::Range],
            "GET /api/metrics/apps/{slug}",
        ),
    ),
    read(
        "list_alerts",
        "List alerts",
        "The latest alerts of the server and its apps, newest first.",
        &[Arg::OpenOnly],
        "GET /api/alerts",
    ),
    read(
        "list_volumes",
        "List volumes",
        "The volumes of apps and databases: size, use and last backup.",
        &[],
        "GET /api/volumes",
    ),
    read(
        "get_backups",
        "Show backups",
        "Where backups go, their schedule, and how the latest ones went.",
        &[],
        "GET /api/backups",
    ),
    read(
        "list_jobs",
        "List jobs",
        "The latest jobs, newest first. Deploys and other changes run as jobs.",
        &[],
        "GET /api/jobs",
    ),
    read(
        "get_job",
        "Show a job",
        "Whether a job is queued, running, succeeded or failed, and why. After starting a change, call it every few seconds until the job has ended.",
        &[JOB],
        "GET /api/jobs/{id}",
    ),
    read(
        "list_schedules",
        "List schedules",
        "The scheduled tasks of an app and how each last ran.",
        &[Arg::App],
        "GET /api/apps/{slug}/schedules",
    ),
    read(
        "list_schedule_runs",
        "List runs of a schedule",
        "The latest runs of one scheduled task, newest first.",
        &[Arg::App, SCHEDULE],
        "GET /api/apps/{slug}/schedules/{id}/runs",
    ),
    shaped(
        Shape::Log,
        read(
            "get_app_logs",
            "Read app logs",
            "The newest lines the live version of an app printed. Written by the app and possibly by its visitors.",
            &[Arg::App, Arg::Lines],
            "GET /api/apps/{slug}/logs",
        ),
    ),
    shaped(
        Shape::Log,
        read(
            "get_build_log",
            "Read a build log",
            "The end of what the build of one deployment printed. Look here when a deploy from Git failed.",
            &[Arg::App, DEPLOYMENT],
            "GET /api/apps/{slug}/deployments/{id}/build-log",
        ),
    ),
    shaped(
        Shape::Log,
        read(
            "get_schedule_output",
            "Read the output of a scheduled run",
            "The end of what one run of a scheduled task printed.",
            &[Arg::App, SCHEDULE, RUN],
            "GET /api/apps/{slug}/schedules/{id}/runs/{run}",
        ),
    ),
    act(
        Effect::Disturb,
        "deploy_app",
        "Deploy an app",
        "Fetches the app's saved source again, builds it if needed, and replaces the running version when the new one answers. Returns the queued job.",
        &[Arg::App],
        "POST /api/apps/{slug}/deploy",
    ),
    act(
        Effect::Disturb,
        "roll_back_app",
        "Roll back an app",
        "Runs an earlier deployment again. Only one with can_roll_back true. The app's data does not go back. Returns the queued job.",
        &[Arg::App, DEPLOYMENT],
        "POST /api/apps/{slug}/deployments/{id}/rollback",
    ),
    act(
        Effect::Disturb,
        "restart_app",
        "Restart an app",
        "Restarts the same container; the app is down for a few seconds. Changed settings need a deploy instead. Returns the queued job.",
        &[Arg::App],
        "POST /api/apps/{slug}/restart",
    ),
    act(
        Effect::Disturb,
        "stop_app",
        "Stop an app",
        "Takes the app offline until it is started or deployed again. Visitors get an error meanwhile. Returns the queued job.",
        &[Arg::App],
        "POST /api/apps/{slug}/stop",
    ),
    act(
        Effect::Add,
        "start_app",
        "Start an app",
        "Starts an app that was stopped. Returns the queued job.",
        &[Arg::App],
        "POST /api/apps/{slug}/start",
    ),
    act(
        Effect::Disturb,
        "run_schedule",
        "Run a scheduled task now",
        "Runs the command that the owner saved for this schedule, once, with the app's data. Returns the run; follow it with list_schedule_runs.",
        &[Arg::App, SCHEDULE],
        "POST /api/apps/{slug}/schedules/{id}/run",
    ),
    act(
        Effect::Add,
        "run_backup",
        "Back up now",
        "Starts an off-site backup of the panel, databases and volumes. Follow it with get_backups.",
        &[],
        "POST /api/backups/run",
    ),
    Tool {
        name: "propose_plan",
        title: "Propose a plan to the owner",
        description: "Puts a plan in the panel under Assistant, where the owner approves or dismisses it within an hour. Nothing runs before that. Use it for a change the user did not ask for, or one this connection has no tool for, once you know what fixes the problem.",
        effect: Effect::Add,
        shape: Shape::Json,
        args: &[],
        behind: Behind::Propose,
    },
    Tool {
        name: "get_plan",
        title: "Show a proposed plan",
        description: "Whether the owner approved a plan of this connection, and how far it is.",
        effect: Effect::Read,
        shape: Shape::Json,
        args: &[PLAN],
        behind: Behind::Plan,
    },
];

pub fn find(name: &str) -> Option<&'static Tool> {
    TOOLS.iter().find(|t| t.name == name)
}

/// A request to the panel's API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub method: &'static str,
    pub uri: String,
}

/// What a call comes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Work {
    Ask(Request),
    Propose {
        summary: String,
        steps: Vec<StepRequest>,
    },
    Plan(i64),
}

/// A call with checked arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    pub app: Option<AppSlug>,
    pub work: Work,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Proposed {
    summary: String,
    steps: Vec<StepRequest>,
}

impl Arg {
    fn name(self) -> &'static str {
        match self {
            Arg::App => "app",
            Arg::Id(name, _, _) => name,
            Arg::Lines => "lines",
            Arg::Range => "range",
            Arg::OpenOnly => "open_only",
        }
    }

    fn required(self) -> bool {
        matches!(self, Arg::App | Arg::Id(..))
    }

    fn schema(self) -> Value {
        match self {
            Arg::App => json!({"type": "string", "description": "Name of the app, from list_apps"}),
            Arg::Id(_, _, from) => json!({"type": "integer", "minimum": 1, "description": from}),
            Arg::Lines => json!({"type": "integer", "minimum": 1, "maximum": MAX_LINES,
                "description": "How many of the newest lines. Default 100"}),
            Arg::Range => json!({"type": "string", "enum": ["1h", "6h", "24h", "7d"],
                "description": "How far back. Default 1h"}),
            Arg::OpenOnly => json!({"type": "boolean",
                "description": "Only alerts that are still open. Default false"}),
        }
    }

    /// Puts the checked value into the path or the query.
    fn place(
        self,
        given: Option<&Value>,
        path: &mut String,
        query: &mut Vec<String>,
    ) -> Result<(), String> {
        let wrong = |what: &str| format!("`{}` must be {what}", self.name());
        match self {
            Arg::App => {
                let app = app(given)?;
                *path = path.replace("{slug}", app.as_str());
            }
            Arg::Id(_, placeholder, _) => {
                *path = path.replace(
                    placeholder,
                    &id(given)
                        .ok_or_else(|| wrong("a positive whole number"))?
                        .to_string(),
                );
            }
            Arg::Lines => {
                let lines = match given {
                    None => DEFAULT_LINES,
                    Some(v) => v
                        .as_u64()
                        .filter(|n| *n > 0)
                        .ok_or_else(|| wrong("1 to 200"))?,
                };
                query.push(format!("lines={}", lines.min(MAX_LINES)));
            }
            Arg::Range => {
                let range = match given.map(Value::as_str) {
                    None => "1h",
                    Some(Some(r @ ("1h" | "6h" | "24h" | "7d"))) => r,
                    Some(_) => return Err(wrong("1h, 6h, 24h or 7d")),
                };
                query.push(format!("range={range}"));
            }
            Arg::OpenOnly => {
                let open = match given {
                    None => false,
                    Some(v) => v.as_bool().ok_or_else(|| wrong("true or false"))?,
                };
                query.push(format!("open={open}"));
            }
        }
        Ok(())
    }
}

fn app(given: Option<&Value>) -> Result<AppSlug, String> {
    given
        .and_then(Value::as_str)
        .and_then(|s| AppSlug::parse(s).ok())
        .ok_or_else(|| "`app` must be the name of an app, as list_apps shows it".to_owned())
}

fn id(given: Option<&Value>) -> Option<i64> {
    given.and_then(Value::as_i64).filter(|n| *n > 0)
}

impl Tool {
    /// The endpoint behind it, as method and path pattern. `None` for the
    /// two tools about plans, which have none.
    pub fn endpoint(&self) -> Option<(&'static str, &'static str)> {
        match self.behind {
            Behind::Api(endpoint) => endpoint.split_once(' '),
            Behind::Propose | Behind::Plan => None,
        }
    }

    /// As `tools/list` shows it.
    pub fn definition(&self) -> Value {
        let mut properties = Map::new();
        for a in self.args {
            properties.insert(a.name().into(), a.schema());
        }
        let mut required: Vec<&str> = (self.args.iter())
            .filter(|a| a.required())
            .map(|a| a.name())
            .collect();
        if self.behind == Behind::Propose {
            let summary = json!({"type": "string", "maxLength": MAX_SUMMARY,
                "description": "One sentence for the owner: what the plan does and why"});
            let steps = json!({"type": "array", "minItems": 1, "maxItems": 5,
                "items": StepRequest::schema()});
            properties.insert("summary".into(), summary);
            properties.insert("steps".into(), steps);
            required = vec!["summary", "steps"];
        }
        json!({
            "name": self.name,
            "title": self.title,
            "description": self.description,
            "inputSchema": {"type": "object", "properties": properties, "required": required,
                "additionalProperties": false},
            "annotations": {
                "readOnlyHint": self.effect == Effect::Read,
                "destructiveHint": self.effect == Effect::Disturb,
                "openWorldHint": false,
            },
        })
    }

    /// Checks the arguments. The error is for the model, so that it can
    /// correct the call.
    pub fn call(&self, arguments: &Value) -> Result<Call, String> {
        let nothing = Map::new();
        let given = match arguments {
            Value::Object(map) => map,
            Value::Null => &nothing,
            _ => return Err("the arguments must be an object".into()),
        };
        if self.behind == Behind::Propose {
            return propose(arguments);
        }
        if let Some(extra) = given
            .keys()
            .find(|k| !self.args.iter().any(|a| a.name() == *k))
        {
            let extra: String = extra.chars().take(40).collect();
            return Err(format!("{} has no argument {extra:?}", self.name));
        }
        let of = |a: Arg| given.get(a.name()).filter(|v| !v.is_null());
        let (method, pattern) = match self.behind {
            Behind::Api(_) => self.endpoint().unwrap_or_default(),
            _ => {
                let id = id(of(PLAN)).ok_or("`plan` must be a positive whole number")?;
                return Ok(Call {
                    app: None,
                    work: Work::Plan(id),
                });
            }
        };
        let (mut uri, mut query) = (pattern.to_owned(), Vec::new());
        for a in self.args {
            a.place(of(*a), &mut uri, &mut query)?;
        }
        if !query.is_empty() {
            uri = format!("{uri}?{}", query.join("&"));
        }
        let app = match self.args.contains(&Arg::App) {
            true => Some(app(of(Arg::App))?),
            false => None,
        };
        Ok(Call {
            app,
            work: Work::Ask(Request { method, uri }),
        })
    }
}

fn propose(arguments: &Value) -> Result<Call, String> {
    let Proposed { summary, steps } =
        Proposed::deserialize(arguments).map_err(|e| format!("wrong arguments: {e}"))?;
    let summary: String = crate::output::visible(&summary)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_SUMMARY)
        .collect();
    if summary.is_empty() {
        return Err("`summary` must say what the plan does and why".into());
    }
    Ok(Call {
        app: None,
        work: Work::Propose { summary, steps },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uri(name: &str, args: Value) -> Result<String, String> {
        match find(name).unwrap().call(&args)?.work {
            Work::Ask(r) => Ok(format!("{} {}", r.method, r.uri)),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_call_becomes_one_request() {
        for (name, args, expected) in [
            ("list_apps", json!({}), "GET /api/apps"),
            ("list_apps", Value::Null, "GET /api/apps"),
            ("get_app", json!({"app": "blog"}), "GET /api/apps/blog"),
            (
                "get_app_logs",
                json!({"app": "blog", "lines": 9999}),
                "GET /api/apps/blog/logs?lines=200",
            ),
            (
                "get_app_logs",
                json!({"app": "blog", "lines": null}),
                "GET /api/apps/blog/logs?lines=100",
            ),
            (
                "get_schedule_output",
                json!({"app": "blog", "schedule": 3, "run": 14}),
                "GET /api/apps/blog/schedules/3/runs/14",
            ),
            (
                "roll_back_app",
                json!({"app": "blog", "deployment": 7}),
                "POST /api/apps/blog/deployments/7/rollback",
            ),
            (
                "get_app_metrics",
                json!({"app": "blog", "range": "7d"}),
                "GET /api/metrics/apps/blog?range=7d",
            ),
            (
                "list_alerts",
                json!({"open_only": true}),
                "GET /api/alerts?open=true",
            ),
        ] {
            assert_eq!(uri(name, args).unwrap(), expected);
        }
    }

    #[test]
    fn arguments_cannot_reach_another_endpoint() {
        for (name, args) in [
            ("get_app", json!({})),
            ("get_app", json!("blog")),
            ("get_app", json!({"app": "../token"})),
            ("get_app", json!({"app": "blog/env"})),
            ("get_app", json!({"app": "blog?x=1"})),
            ("get_app", json!({"app": "blog", "path": "/etc/passwd"})),
            ("get_job", json!({"job": "1/../../apps"})),
            ("get_job", json!({"job": -1})),
            ("get_job", json!({"job": 1.5})),
            ("get_app_logs", json!({"app": "blog", "lines": "5&x"})),
            ("get_server_metrics", json!({"range": "1h&x=1"})),
            ("list_alerts", json!({"open_only": "yes"})),
            ("list_apps", json!({"command": "id"})),
        ] {
            assert!(uri(name, args.clone()).is_err(), "{name} {args}");
        }
    }

    #[test]
    fn a_plan_has_only_known_steps() {
        let propose = |args: Value| find("propose_plan").unwrap().call(&args);
        let ok = propose(json!({"summary": " Restart\n\u{202e}it ",
            "steps": [{"action": "restart", "app": "blog"}]}))
        .unwrap();
        let Work::Propose { summary, steps } = ok.work else {
            panic!("not a plan")
        };
        assert_eq!((summary.as_str(), steps.len()), ("Restart it", 1));
        for bad in [
            json!({"summary": "x", "steps": [{"action": "delete_app", "app": "blog"}]}),
            json!({"summary": "x", "steps": [{"action": "restart", "app": "../x"}]}),
            json!({"summary": " ", "steps": [{"action": "restart", "app": "blog"}]}),
            json!({"summary": "x", "steps": [], "approve": true}),
            json!({}),
        ] {
            assert!(propose(bad.clone()).is_err(), "{bad}");
        }
        assert_eq!(
            find("get_plan")
                .unwrap()
                .call(&json!({"plan": 4}))
                .unwrap()
                .work,
            Work::Plan(4)
        );
        assert!(find("get_plan").unwrap().call(&json!({})).is_err());
    }

    /// No tool takes a command, a path or a value (rule in CLAUDE.md): this
    /// is every argument there is.
    #[test]
    fn definitions_hold_only_known_arguments() {
        let mut names = std::collections::BTreeSet::new();
        let mut arguments = std::collections::BTreeSet::new();
        for t in TOOLS {
            let d = t.definition();
            assert!(names.insert(t.name), "{} is there twice", t.name);
            assert!(t.name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'));
            assert!(t.description.len() < 400, "{}", t.name);
            assert_eq!(d["inputSchema"]["additionalProperties"], false);
            let properties = d["inputSchema"]["properties"].as_object().unwrap();
            arguments.extend(properties.keys().cloned());
            if let Some((_, path)) = t.endpoint() {
                let places = path.matches('{').count();
                let in_path = t.args.iter().filter(|a| a.required()).count();
                assert_eq!(places, in_path, "{}", t.name);
            }
            let read_only = t
                .endpoint()
                .map_or(t.name == "get_plan", |(m, _)| m == "GET");
            assert_eq!(d["annotations"]["readOnlyHint"], read_only, "{}", t.name);
        }
        let known = [
            "app",
            "deployment",
            "job",
            "lines",
            "open_only",
            "plan",
            "range",
            "run",
            "schedule",
            "steps",
            "summary",
        ];
        assert_eq!(arguments.into_iter().collect::<Vec<_>>(), known);
    }
}
