//! The assistant through the real router: checks, questions to a mock
//! provider, and plans that run only after approval.

use kh_metrics::{ContainerSample, HostSample, ProbeResult};
use wiremock::matchers::body_string_contains;

use super::*;

/// Values that must never reach the provider.
const CANARY_ENV: &str = "canary-env-5d1f0c";
const CANARY_KEY: &str = "canary-key-77aa21";

fn host(at: i64) -> HostSample {
    HostSample {
        at,
        cpu_pct: 5.0,
        load1: 0.1,
        mem_used: 1 << 30,
        mem_total: 4 << 30,
        swap_used: 0,
        disk_used: 10,
        disk_total: 100,
        net_rx_bytes: 0,
        net_tx_bytes: 0,
    }
}

fn container(app: &str, oom_killed: bool) -> ContainerSample {
    ContainerSample {
        app: app.into(),
        deployment: 1,
        state: "running".into(),
        restart_count: 0,
        oom_killed,
        cpu_pct: 1.0,
        mem_bytes: 1,
        mem_limit_bytes: 2,
        net_rx_bytes: 0,
        net_tx_bytes: 0,
        blk_read_bytes: 0,
        blk_write_bytes: 0,
        pids: 1,
    }
}

/// A server with one live app that ran out of memory, or does not answer.
async fn sick(oom: bool) -> Harness {
    let mut h = two_apps().await;
    go_live(&h, "blog");
    h.metrics.insert_host(&host(h.now())).unwrap();
    h.metrics
        .insert_containers(h.now(), &[container("blog", oom)])
        .unwrap();
    let probe = ProbeResult {
        app: "blog".into(),
        ok: false,
        status: None,
        latency_ms: 1,
        error: Some("connect: connection refused".into()),
    };
    h.metrics.insert_probes(h.now(), &[probe]).unwrap();
    h.step_up().await;
    h
}

impl Harness {
    async fn step_up(&mut self) {
        let code = self.code();
        let r = self
            .call("POST", "/api/auth/step-up", Some(json!({"code": code})))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    }

    async fn sign_in_owner(&mut self) {
        let code = self.code();
        let body = json!({"username": "kevin", "password": PASSWORD, "code": code});
        let r = self.call("POST", "/api/auth/login", Some(body)).await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    }

    async fn use_provider(&mut self, url: &str, share_logs: bool) {
        let body = json!({"base_url": url, "model": "test-model", "api_key": CANARY_KEY,
            "share_logs": share_logs, "daily_tokens": 200_000});
        let r = self
            .call("PUT", "/api/assistant/provider", Some(body))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
        assert!(!r.body.to_string().contains(CANARY_KEY));
    }

    /// Starts a run and waits for its end.
    async fn assistant(&mut self, body: Value) -> Value {
        let r = self.call("POST", "/api/assistant/runs", Some(body)).await;
        assert_eq!(r.status, StatusCode::ACCEPTED, "{:?}", r.body);
        let uri = format!("/api/assistant/runs/{}", r.body["id"]);
        for _ in 0..200 {
            let r = self.call("GET", &uri, None).await;
            if r.body["state"] != "running" {
                return r.body;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("the run did not end")
    }

    async fn approve(&mut self, plan: &Value) -> Reply {
        let uri = format!("/api/assistant/plans/{}/approve", plan["id"]);
        let body = json!({"plan_hash": plan["plan_hash"]});
        self.call("POST", &uri, Some(body)).await
    }
}

fn tool_call(name: &str, args: &Value) -> Value {
    json!({"choices": [{"message": {"role": "assistant", "content": null, "tool_calls": [{
        "id": format!("call_{name}"), "type": "function",
        "function": {"name": name, "arguments": args.to_string()}}]}}],
        "usage": {"total_tokens": 100}})
}

fn text(content: &str) -> Value {
    json!({"choices": [{"message": {"role": "assistant", "content": content},
        "finish_reason": "stop"}], "usage": {"total_tokens": 50}})
}

/// Answers with one tool call after the other, then with text.
async fn provider(calls: &[(&str, Value)], answer: &str) -> MockServer {
    let server = MockServer::start().await;
    let steps = calls.len();
    for (i, (name, args)) in calls.iter().enumerate() {
        // The next call comes once the result of the one before is there.
        let mock = Mock::given(method("POST")).and(bearer_token(CANARY_KEY));
        let mock = match i {
            0 => mock,
            _ => mock.and(body_string_contains(format!("call_{}", calls[i - 1].0))),
        };
        mock.respond_with(ResponseTemplate::new(200).set_body_json(tool_call(name, args)))
            .with_priority(u8::try_from(100 - i).unwrap())
            .mount(&server)
            .await;
    }
    let mock = Mock::given(method("POST")).and(bearer_token(CANARY_KEY));
    let mock = match steps {
        0 => mock,
        _ => mock.and(body_string_contains(format!("call_{}", calls[steps - 1].0))),
    };
    mock.respond_with(ResponseTemplate::new(200).set_body_json(text(answer)))
        .with_priority(1)
        .mount(&server)
        .await;
    server
}

async fn sent(server: &MockServer) -> String {
    let requests = server.received_requests().await.unwrap();
    requests
        .iter()
        .map(|r| String::from_utf8_lossy(&r.body).into_owned())
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn a_check_proposes_and_approval_starts_it() {
    let mut h = sick(true).await;
    let run = h.assistant(json!({})).await;
    assert_eq!(run["state"], "done", "{run}");
    assert_eq!(run["findings"][0]["runbook"], "out_of_memory");
    assert_eq!(run["answer"], Value::Null);
    let plan = run["plans"][0].clone();
    assert_eq!(plan["origin"], "runbook");
    assert_eq!(plan["finding"], 0);
    assert_eq!(plan["steps"][0], "Set the memory limit of blog to 512 MiB.");
    assert!(h.store.running_plans().unwrap().is_empty());

    // Another hash than the one shown.
    let mut other = plan.clone();
    other["plan_hash"] = json!("0".repeat(64));
    assert_eq!(h.approve(&other).await.status, StatusCode::CONFLICT);

    // A step-up older than five minutes is not enough.
    h.advance(301);
    let r = h.approve(&plan).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(r.body["error"], "step_up_required");
    h.step_up().await;
    let r = h.approve(&plan).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{:?}", r.body);
    assert_eq!(r.body["state"], "running");
    assert_eq!(r.body["approved_by"], "kevin");
    let row = &h.store.running_plans().unwrap()[0];
    let approval: kh_policy::Approval =
        serde_json::from_str(row.approval_json.as_deref().unwrap()).unwrap();
    assert_eq!(approval.plan_hash, row.plan_hash);
    // Twice is once.
    assert_eq!(h.approve(&plan).await.status, StatusCode::CONFLICT);
    let audit = h.store.recent_audit(20).unwrap();
    assert!(
        audit
            .iter()
            .any(|e| e.action == "plan.approve" && e.detail.contains("512 MiB"))
    );
}

#[tokio::test]
async fn a_plan_that_no_longer_fits_does_not_start() {
    let mut h = sick(false).await;
    let run = h.assistant(json!({"app": "blog"})).await;
    let plan = run["plans"][0].clone();
    assert_eq!(
        plan["steps"][0],
        "Restart blog. It is down for a few seconds."
    );
    // Too old.
    h.advance(3601);
    let uri = format!("/api/assistant/runs/{}", run["id"]);
    // The session is idle for too long by now; sign in again.
    h.sign_in_owner().await;
    let r = h.call("GET", &uri, None).await;
    assert_eq!(r.body["plans"][0]["state"], "expired");
    h.step_up().await;
    assert_eq!(h.approve(&plan).await.status, StatusCode::CONFLICT);

    // The owner stopped the app meanwhile.
    let run = h.assistant(json!({"app": "blog"})).await;
    let plan = run["plans"][0].clone();
    h.store.set_app_stopped("blog", true, h.now()).unwrap();
    let r = h.approve(&plan).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{:?}", r.body);

    let uri = format!("/api/assistant/plans/{}/dismiss", plan["id"]);
    let r = h.call("POST", &uri, None).await;
    assert_eq!(r.body["state"], "dismissed");
    assert_eq!(
        h.call("POST", &uri, None).await.status,
        StatusCode::CONFLICT
    );
    assert!(h.store.recent_jobs(None, 5).unwrap().is_empty());
}

#[tokio::test]
async fn a_question_reads_and_proposes_without_leaking_secrets() {
    let mut h = sick(false).await;
    for (name, value) in [
        ("API_TOKEN", CANARY_ENV.to_owned()),
        (
            "DATABASE_URL",
            format!("postgres://app:{CANARY_ENV}-db@db:5432/x"),
        ),
    ] {
        let uri = format!("/api/apps/blog/env/{name}");
        let r = h.call("PUT", &uri, Some(json!({"value": value}))).await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
    }
    // A failed job whose error quotes a password alone.
    let id = h.store.create_deployment("blog", h.now()).unwrap();
    let error = format!("login as app with {CANARY_ENV}-db was refused");
    h.store.fail_deployment(id, &error, h.now()).unwrap();

    let restart = json!({"summary": "Restart it", "steps": [{"action": "restart", "app": "blog"}]});
    let server = provider(
        &[
            ("server_overview", json!({})),
            ("app_details", json!({"app": "blog"})),
            ("app_logs", json!({"app": "blog", "lines": 7})),
            ("propose_plan", restart),
        ],
        "It is stuck. <img src=x>",
    )
    .await;
    h.use_provider(&server.uri(), true).await;
    let question = format!("Why is blog down? I use {CANARY_ENV}");
    let run = h
        .assistant(json!({"question": question, "app": "blog"}))
        .await;
    assert_eq!(run["state"], "done", "{run}");
    assert_eq!(run["answer"], "It is stuck. <img src=x>");
    assert_eq!(run["model"], "test-model");
    let ai: Vec<&Value> = run["plans"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["origin"] == "ai")
        .collect();
    assert_eq!(ai.len(), 1);
    assert_eq!(
        ai[0]["steps"][0],
        "Restart blog. It is down for a few seconds."
    );
    assert!(h.store.recent_jobs(None, 5).unwrap().is_empty());

    let sent = sent(&server).await;
    // What was meant to be read did arrive.
    assert!(sent.contains("blog asked for 7"), "{sent}");
    assert!(sent.contains("DATABASE_URL"));
    for secret in [CANARY_ENV, CANARY_KEY] {
        assert!(!sent.contains(secret), "{secret} was sent");
    }
    let r = h.call("GET", "/api/assistant", None).await;
    assert_eq!(r.body["tokens_today"], 450);
    assert!(!r.body.to_string().contains(CANARY_KEY));
    let audit = format!("{:?}", h.store.recent_audit(50).unwrap());
    assert!(audit.contains("assistant.ask") && !audit.contains(CANARY_ENV));

    // Off: its open plan cannot start, and no further question is taken.
    let r = h
        .call(
            "PUT",
            "/api/assistant/enabled",
            Some(json!({"enabled": false})),
        )
        .await;
    assert_eq!(r.body["enabled"], false);
    assert_eq!(h.approve(ai[0]).await.status, StatusCode::CONFLICT);
    let ask = json!({"question": "still there?"});
    let r = h.call("POST", "/api/assistant/runs", Some(ask)).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    // Its own checks do not need the AI.
    assert_eq!(h.assistant(json!({})).await["state"], "done");
}

#[tokio::test]
async fn logs_are_not_offered_unless_the_owner_shares_them() {
    let mut h = sick(false).await;
    let server = provider(
        &[("app_logs", json!({"app": "blog", "lines": 7}))],
        "No idea.",
    )
    .await;
    h.use_provider(&server.uri(), false).await;
    let run = h.assistant(json!({"question": "why?"})).await;
    assert_eq!(run["answer"], "No idea.");
    assert!(!sent(&server).await.contains("asked for"));
}

#[tokio::test]
async fn a_failing_provider_leaves_the_checks_result() {
    let mut h = sick(true).await;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({"error": CANARY_KEY})))
        .mount(&server)
        .await;
    h.use_provider(&server.uri(), false).await;
    let run = h.assistant(json!({"question": "why?"})).await;
    assert_eq!(run["state"], "failed");
    assert_eq!(run["error"], "the provider refused the API key");
    assert_eq!(run["findings"][0]["runbook"], "out_of_memory");
    let r = h.call("POST", "/api/assistant/provider/test", None).await;
    assert_eq!(r.status, StatusCode::BAD_GATEWAY);
}

#[tokio::test]
async fn provider_settings_are_guarded() {
    let mut h = sick(false).await;
    let body = |url: &str, key: Option<&str>| {
        json!({"base_url": url, "model": "m", "api_key": key, "share_logs": false,
            "daily_tokens": 50_000})
    };
    let put = "/api/assistant/provider";
    // Another host needs its own key: the old one is never sent there.
    let r = h
        .call("PUT", put, Some(body("http://one.test/v1", Some("k-one"))))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let r = h
        .call("PUT", put, Some(body("http://two.test/v1", None)))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = h
        .call("PUT", put, Some(body("http://one.test/v2", None)))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = h
        .call("PUT", put, Some(body("http://two.test/v1", Some("k-two"))))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(h.store.secrets("ai").unwrap().len(), 1);

    let mut wrong = body("http://two.test/v1", None);
    wrong["daily_tokens"] = json!(5);
    assert_eq!(
        h.call("PUT", put, Some(wrong)).await.status,
        StatusCode::BAD_REQUEST
    );

    h.advance(301);
    for (method, uri, body) in [
        ("PUT", put, Some(body("http://two.test/v1", None))),
        ("DELETE", put, None),
        (
            "PUT",
            "/api/assistant/enabled",
            Some(json!({"enabled": true})),
        ),
    ] {
        let r = h.call(method, uri, body).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{method} {uri}");
    }
    // Turning it off is always possible.
    let off = Some(json!({"enabled": false}));
    let r = h.call("PUT", "/api/assistant/enabled", off).await;
    assert_eq!(r.status, StatusCode::OK);
    h.step_up().await;
    assert_eq!(
        h.call("DELETE", put, None).await.status,
        StatusCode::NO_CONTENT
    );
    assert!(h.store.secrets("ai").unwrap().is_empty());
}

#[tokio::test]
async fn questions_are_bounded_and_need_a_provider() {
    let mut h = sick(false).await;
    let ask = "/api/assistant/runs";
    let r = h.call("POST", ask, Some(json!({"question": "why?"}))).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    let r = h
        .call("POST", ask, Some(json!({"question": "x".repeat(2001)})))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = h.call("POST", ask, Some(json!({"app": "ghost"}))).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    h.store.start_assistant_run(None, None, 1).unwrap().unwrap();
    let r = h.call("POST", ask, Some(json!({}))).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
}
