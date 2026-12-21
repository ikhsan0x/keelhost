#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, Ordering};

use kh_protocol::{ErrorCode, LogLine, LogStream};
use kh_store::apps::{AppLimits, NewApp, Placement};
use kh_store::schedules::ScheduleSettings;

use super::*;
use crate::{HelperError, env_scope};

/// Answers each task with the next outcome; waits while `hold` is locked.
struct TaskHelper {
    seen: Mutex<Vec<RunTask>>,
    outcomes: Mutex<Vec<(i32, bool, bool)>>,
    hold: tokio::sync::Mutex<()>,
}

impl Helper for TaskHelper {
    async fn call(&self, op: Operation) -> Result<OkDetail, HelperError> {
        let Operation::DockerRunTask(task) = op else {
            panic!("tasks use one operation, not {}", op.name());
        };
        self.seen.lock().unwrap().push(task);
        let _held = self.hold.lock().await;
        let Some((exit_code, timed_out, oom_killed)) = self.outcomes.lock().unwrap().pop() else {
            return Err(HelperError::Refused {
                op: "docker.run_task",
                code: ErrorCode::Conflict,
                message: "2 tasks are running already".into(),
            });
        };
        Ok(OkDetail::TaskFinished {
            exit_code,
            timed_out,
            oom_killed,
            lines: vec![LogLine {
                stream: LogStream::Stdout,
                at: String::new(),
                text: "done".into(),
            }],
            truncated: false,
        })
    }
}

#[derive(Default)]
struct Recorder(Mutex<Vec<(String, bool)>>);

impl Notifier for Recorder {
    async fn notify(&self, s: &Signal, _: i64) {
        self.0.lock().unwrap().push((s.key.clone(), s.firing));
    }
}

struct Setup {
    tasks: Tasks<TaskHelper, Recorder>,
    store: Arc<Store>,
    helper: Arc<TaskHelper>,
    notes: Arc<Recorder>,
    now: Arc<AtomicI64>,
}

/// An app that is live, with one schedule for every minute, due at 60.
fn setup() -> (Setup, i64) {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let key = Arc::new(MasterKey::generate().unwrap());
    let app = NewApp {
        slug: "blog",
        source_json: "{}",
        internal_port: 8080,
        limits: AppLimits::default(),
        domains: &[],
        volume: None,
    };
    store.create_app(&app, 1).unwrap();
    let digest = format!("sha256:{}", "1".repeat(64));
    let place = Placement {
        image: &format!("nginx:1.27@{digest}"),
        digest: &digest,
        container_port: 8080,
    };
    let d = store.create_deployment("blog", 1).unwrap();
    store.assign_port(d, &place, &(20000..=20009)).unwrap();
    store.promote_deployment("blog", d, 1).unwrap();
    let sealed = key.seal(&env_scope("blog"), "TOKEN", b"abc").unwrap();
    store
        .put_secret(&env_scope("blog"), "TOKEN", &sealed, 1)
        .unwrap();
    let id = store
        .create_schedule("blog", &settings("cleanup", Some(60)), 1)
        .unwrap();
    let helper = Arc::new(TaskHelper {
        seen: Mutex::default(),
        outcomes: Mutex::default(),
        hold: tokio::sync::Mutex::new(()),
    });
    let notes = Arc::new(Recorder::default());
    let now = Arc::new(AtomicI64::new(60));
    let clock = now.clone();
    let tasks = Tasks::new(
        store.clone(),
        key,
        helper.clone(),
        notes.clone(),
        Arc::new(move || clock.load(Ordering::SeqCst)),
    );
    let setup = Setup {
        tasks,
        store,
        helper,
        notes,
        now,
    };
    (setup, id)
}

fn settings(name: &str, next_run_at: Option<i64>) -> ScheduleSettings<'_> {
    static COMMAND: std::sync::LazyLock<Vec<String>> =
        std::sync::LazyLock::new(|| vec!["php".into(), "a b".into()]);
    ScheduleSettings {
        name,
        cron: "* * * * *",
        command: &COMMAND,
        timeout_secs: 90,
        next_run_at,
    }
}

impl Setup {
    fn outcome(&self, exit: i32, timed_out: bool, oom: bool) {
        let mut next = self.helper.outcomes.lock().unwrap();
        next.insert(0, (exit, timed_out, oom));
    }

    async fn ended(&self, run: i64) -> kh_store::schedules::RunRow {
        for _ in 0..500 {
            let (row, _) = self.store.run_output(run).unwrap().unwrap();
            if row.state != "running" {
                return row;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("run {run} did not end");
    }

    /// Lets the alert that follows a run's end be written.
    async fn noted(&self, count: usize) -> Vec<(String, bool)> {
        for _ in 0..200 {
            if self.notes.0.lock().unwrap().len() >= count {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        self.notes.0.lock().unwrap().clone()
    }
}

#[tokio::test]
async fn a_due_schedule_runs_the_live_image_once() {
    let (s, id) = setup();
    s.outcome(0, false, false);
    let runs = s.tasks.tick().unwrap();
    assert_eq!(runs.len(), 1);
    assert!(s.tasks.tick().unwrap().is_empty(), "not due again yet");
    let row = s.ended(runs[0]).await;
    assert_eq!((row.state.as_str(), row.exit_code), ("succeeded", Some(0)));
    let (_, output) = s.store.run_output(runs[0]).unwrap().unwrap();
    assert!(output.unwrap().contains("done"));
    assert_eq!(
        s.store.schedule(id).unwrap().unwrap().next_run_at,
        Some(120)
    );

    let seen = s.helper.seen.lock().unwrap();
    let digest = "1".repeat(64);
    assert_eq!(seen[0].image.as_str(), format!("nginx@sha256:{digest}"));
    assert_eq!(seen[0].command.args(), ["php", "a b"]);
    assert_eq!(seen[0].env[0].value.expose(), "abc");
    assert_eq!(seen[0].timeout_secs, 90);
    assert_eq!(seen[0].schedule, u64::try_from(id).unwrap());
}

#[tokio::test]
async fn failures_raise_one_alert_until_a_success() {
    let (s, id) = setup();
    for (exit, timed_out, oom, want) in [
        (3, false, false, "exit code 3"),
        (143, true, false, "90 seconds"),
        (137, false, true, "256 MiB"),
    ] {
        s.outcome(exit, timed_out, oom);
        let run = s.tasks.tick().unwrap()[0];
        let error = s.ended(run).await.error.unwrap();
        assert!(error.contains(want), "{error}");
        s.now.fetch_add(60, Ordering::SeqCst);
    }
    // The helper itself refusing is a failure too.
    let run = s.tasks.tick().unwrap()[0];
    assert!(
        s.ended(run)
            .await
            .error
            .unwrap()
            .contains("running already")
    );
    let key = format!("task:{id}");
    assert_eq!(s.noted(1).await, [(key.clone(), true)]);
    s.now.fetch_add(60, Ordering::SeqCst);
    s.outcome(0, false, false);
    let run = s.tasks.tick().unwrap()[0];
    s.ended(run).await;
    assert_eq!(s.noted(2).await[1], (key, false));
}

#[tokio::test]
async fn an_alert_goes_with_its_schedule() {
    for delete in [true, false] {
        let (s, id) = setup();
        s.outcome(1, false, false);
        let run = s.tasks.tick().unwrap()[0];
        s.ended(run).await;
        assert_eq!(s.noted(1).await.len(), 1);
        s.tasks.settle_alerts().await.unwrap();
        assert_eq!(s.store.open_alert_keys().unwrap().len(), 1);
        if delete {
            s.store.delete_schedule(id).unwrap();
        } else {
            s.store
                .update_schedule(id, &settings("cleanup", None), 1)
                .unwrap();
        }
        s.tasks.settle_alerts().await.unwrap();
        assert!(s.store.open_alert_keys().unwrap().is_empty());
    }
}

#[tokio::test]
async fn the_same_schedule_never_overlaps() {
    let (s, id) = setup();
    let held = s.helper.hold.lock().await;
    let run = s.tasks.tick().unwrap()[0];
    s.now.fetch_add(60, Ordering::SeqCst);
    assert!(s.tasks.tick().unwrap().is_empty());
    assert!(matches!(
        s.tasks.start_now(id),
        Err(TaskError::AlreadyRunning)
    ));
    s.outcome(0, false, false);
    drop(held);
    s.ended(run).await;
    s.now.fetch_add(60, Ordering::SeqCst);
    s.outcome(0, false, false);
    assert_eq!(s.tasks.tick().unwrap().len(), 1);
}

#[tokio::test]
async fn no_more_tasks_at_once_than_the_helper_takes() {
    let (s, _) = setup();
    for name in ["b", "c"] {
        s.store
            .create_schedule("blog", &settings(name, Some(60)), 1)
            .unwrap();
    }
    for _ in 0..3 {
        s.outcome(0, false, false);
    }
    let held = s.helper.hold.lock().await;
    let runs = s.tasks.tick().unwrap();
    assert_eq!(runs.len(), 3);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(s.helper.seen.lock().unwrap().len(), RunTask::MAX_RUNNING);
    drop(held);
    for run in runs {
        assert_eq!(s.ended(run).await.state, "succeeded");
    }
}

#[tokio::test]
async fn stopped_apps_and_missed_hours_are_left_out() {
    let (s, id) = setup();
    s.store.set_app_stopped("blog", true, 1).unwrap();
    assert!(s.tasks.tick().unwrap().is_empty());
    s.store.set_app_stopped("blog", false, 1).unwrap();
    // The panel was down for an hour.
    s.now.store(3700, Ordering::SeqCst);
    assert!(s.tasks.tick().unwrap().is_empty());
    let next = s.store.schedule(id).unwrap().unwrap().next_run_at;
    assert_eq!(next, Some(3720));
    assert!(s.store.runs(id, 10).unwrap().is_empty());
}

#[tokio::test]
async fn a_run_by_hand_raises_no_alert_and_needs_a_live_app() {
    let (s, id) = setup();
    s.outcome(1, false, false);
    let run = s.tasks.start_now(id).unwrap();
    assert_eq!(s.ended(run).await.trigger, "manual");
    assert!(s.store.open_alert_keys().unwrap().is_empty());
    assert!(matches!(s.tasks.start_now(99), Err(TaskError::NotFound)));

    let app = NewApp {
        slug: "new",
        source_json: "{}",
        internal_port: 8080,
        limits: AppLimits::default(),
        domains: &[],
        volume: None,
    };
    s.store.create_app(&app, 1).unwrap();
    let other = s
        .store
        .create_schedule("new", &settings("x", None), 1)
        .unwrap();
    assert!(matches!(
        s.tasks.start_now(other),
        Err(TaskError::NothingLive)
    ));
}
