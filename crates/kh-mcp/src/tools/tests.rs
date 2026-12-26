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
