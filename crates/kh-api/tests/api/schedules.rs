//! Scheduled tasks and the auto-deploy switch.

use std::time::Duration;

use kh_deploy::{Helper, HelperError, Notifier, TaskStarter, Tasks};
use kh_protocol::{LogLine, LogStream, OkDetail, Operation};

use super::*;

/// Runs every task at once; `fail` as the program ends with code 2.
struct TaskHelper;

impl Helper for TaskHelper {
    async fn call(&self, op: Operation) -> Result<OkDetail, HelperError> {
        let Operation::DockerRunTask(task) = op else {
            panic!("only tasks run here, not {}", op.name())
        };
        let args = task.command.args();
        Ok(OkDetail::TaskFinished {
            exit_code: if args[0] == "fail" { 2 } else { 0 },
            timed_out: false,
            oom_killed: false,
            lines: vec![LogLine {
                stream: LogStream::Stderr,
                at: "2026-12-21T10:00:00Z".into(),
                text: args.join("|"),
            }],
            truncated: true,
        })
    }
}

struct Quiet;

impl Notifier for Quiet {
    async fn notify(&self, _: &kh_metrics::Signal, _: i64) {}
}

pub(super) fn tasks(
    store: &Arc<Store>,
    key: &Arc<MasterKey>,
    clock: &kh_api::Clock,
) -> Arc<dyn TaskStarter> {
    Arc::new(Tasks::new(
        store.clone(),
        key.clone(),
        Arc::new(TaskHelper),
        Arc::new(Quiet),
        clock.clone(),
    ))
}

const URI: &str = "/api/apps/blog/schedules";

fn body(name: &str, command: &Value) -> Value {
    json!({"name": name, "cron": " 0  3 * * * ", "command": command,
        "timeout_secs": 60, "enabled": true})
}

#[tokio::test]
async fn schedules_are_created_changed_and_deleted() {
    let mut h = two_apps().await;
    let command = json!(["php", "artisan", "secret-looking"]);
    let r = h.call("POST", URI, Some(body("nightly", &command))).await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    assert_eq!(r.body["cron"], "0 3 * * *");
    assert_eq!(r.body["command"], command);
    assert_eq!(r.body["last_run"], Value::Null);
    let next = r.body["next_run_at"].as_i64().unwrap();
    assert!(next > h.now() && next % 86_400 == 3 * 3600, "{next}");
    let id = r.body["id"].as_i64().unwrap();
    let r = h.call("POST", URI, Some(body("nightly", &command))).await;
    assert_eq!(r.status, StatusCode::CONFLICT);

    let one = format!("{URI}/{id}");
    let mut off = body("nightly", &command);
    off["enabled"] = json!(false);
    let r = h.call("PUT", &one, Some(off)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["enabled"], false);
    assert_eq!(r.body["next_run_at"], Value::Null);
    let r = h.call("GET", URI, None).await;
    assert_eq!(r.body.as_array().unwrap().len(), 1);

    // Another app's path does not reach it.
    let foreign = format!("/api/apps/other/schedules/{id}");
    for (method, uri) in [
        ("DELETE", foreign.clone()),
        ("POST", format!("{foreign}/run")),
        ("GET", format!("{foreign}/runs")),
        ("GET", format!("{foreign}/runs/1")),
    ] {
        let r = h.call(method, &uri, None).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{method} {uri}");
    }
    let r = h.call("DELETE", &one, None).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = h.call("DELETE", &one, None).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    // The program is in the audit log, its arguments are not.
    let audit = h.call("GET", "/api/audit", None).await.body.to_string();
    assert!(audit.contains("schedule.create") && audit.contains("php with 2 argument(s)"));
    assert!(!audit.contains("secret-looking"));
}

#[tokio::test]
async fn bad_schedules_are_refused() {
    let mut h = two_apps().await;
    let good = body("x", &json!(["php"]));
    for (field, value) in [
        ("name", json!(" ")),
        ("name", json!("a\nb")),
        ("name", json!("x".repeat(65))),
        ("cron", json!("@daily")),
        ("cron", json!("0 0 30 2 *")),
        ("command", json!([])),
        ("command", json!(["php artisan schedule:run"])),
        ("command", json!(["php", "a\u{0}"])),
        ("timeout_secs", json!(9)),
        ("timeout_secs", json!(3601)),
    ] {
        let mut b = good.clone();
        b[field] = value;
        let r = h.call("POST", URI, Some(b)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{field}: {:?}", r.body);
    }
    // A shell line is not a command.
    let r = h.call("POST", URI, Some(body("x", &json!("php a")))).await;
    assert!(r.status.is_client_error());
    for i in 0..20 {
        let r = h
            .call("POST", URI, Some(body(&format!("s{i}"), &json!(["a"]))))
            .await;
        assert_eq!(r.status, StatusCode::CREATED);
    }
    let r = h.call("POST", URI, Some(good)).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn a_schedule_can_be_run_by_hand() {
    let mut h = two_apps().await;
    let r = h
        .call("POST", URI, Some(body("x", &json!(["fail", "a b"]))))
        .await;
    let one = format!("{URI}/{}", r.body["id"]);
    let r = h.call("POST", &format!("{one}/run"), None).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "nothing is live");

    go_live(&h, "blog");
    h.store
        .assign_port(
            1,
            &kh_store::apps::Placement {
                image: &format!("ghcr.io/acme/blog@sha256:{}", "a".repeat(64)),
                digest: "sha256:a",
                container_port: 8080,
            },
            &(20000..=20009),
        )
        .unwrap();
    h.store.promote_deployment("blog", 1, h.now()).unwrap();
    let r = h.call("POST", &format!("{one}/run"), None).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{:?}", r.body);
    let run = format!("{one}/runs/{}", r.body["id"]);
    let mut r = h.call("GET", &run, None).await;
    for _ in 0..200 {
        if r.body["state"] != "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
        r = h.call("GET", &run, None).await;
    }
    assert_eq!(r.body["state"], "failed", "{:?}", r.body);
    assert_eq!(r.body["trigger"], "manual");
    assert_eq!(r.body["exit_code"], 2);
    assert_eq!(r.body["error"], "ended with exit code 2");
    assert_eq!(r.body["lines"][0]["text"], "fail|a b");
    assert_eq!(r.body["truncated"], true);
    let runs = h.call("GET", &format!("{one}/runs"), None).await;
    assert_eq!(runs.body.as_array().unwrap().len(), 1);
    assert_eq!(runs.body[0].get("lines"), None);
    let list = h.call("GET", URI, None).await;
    assert_eq!(list.body[0]["last_run"]["state"], "failed");
}

#[tokio::test]
async fn auto_deploy_is_a_switch_for_git_apps() {
    let mut h = two_apps().await;
    let uri = "/api/apps/blog/auto-deploy";
    let on = json!({"enabled": true});
    let r = h.call("GET", "/api/apps/blog", None).await;
    assert_eq!(r.body["auto_deploy"], Value::Null);
    let r = h.call("PUT", uri, Some(on.clone())).await;
    assert_eq!(r.status, StatusCode::CONFLICT);

    let mut git = settings_body();
    git["source"] = json!({"kind": "static_site", "url": "https://github.com/acme/blog",
        "branch": "main"});
    h.call("PUT", "/api/apps/blog", Some(git)).await;
    let r = h.call("PUT", uri, Some(on)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(
        r.body["auto_deploy"],
        json!({"enabled": true, "checked_at": null, "error": null, "webhook": null})
    );
    assert_eq!(h.store.auto_deploy_apps().unwrap(), ["blog"]);
}

#[tokio::test]
async fn changes_need_a_recent_second_factor() {
    let mut h = two_apps().await;
    let r = h.call("POST", URI, Some(body("x", &json!(["php"])))).await;
    let one = format!("{URI}/{}", r.body["id"]);
    h.advance(10 * 60);
    let b = body("y", &json!(["php"]));
    for (method, uri, body) in [
        ("POST", URI.to_owned(), Some(b.clone())),
        ("PUT", one.clone(), Some(b)),
        ("DELETE", one.clone(), None),
        ("POST", format!("{one}/run"), None),
        (
            "PUT",
            "/api/apps/blog/auto-deploy".to_owned(),
            Some(json!({"enabled": false})),
        ),
    ] {
        let r = h.call(method, &uri, body).await;
        assert_eq!(r.body["error"], "step_up_required", "{method} {uri}");
    }
    assert_eq!(h.call("GET", URI, None).await.status, StatusCode::OK);
}
