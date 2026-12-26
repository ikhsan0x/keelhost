use std::sync::atomic::{AtomicI64, Ordering};

use kh_store::apps::NewApp;
use kh_store::assistant::NewPlan;

use super::*;

const START: i64 = 1_800_000_000;

struct Fixture {
    runner: PlanRunner,
    store: Arc<Store>,
    time: Arc<AtomicI64>,
}

fn blog() -> AppSlug {
    AppSlug::parse("blog").unwrap()
}

fn fixture() -> Fixture {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let app = NewApp {
        slug: "blog",
        source_json: "{}",
        internal_port: 8080,
        limits: AppLimits::default(),
        domains: &["blog.example.com".to_owned()],
        volume: None,
    };
    store.create_app(&app, 1).unwrap();
    let time = Arc::new(AtomicI64::new(START));
    let t = time.clone();
    Fixture {
        runner: PlanRunner {
            store: store.clone(),
            jobs: Arc::new(Notify::new()),
            approved: Arc::new(Notify::new()),
            clock: Arc::new(move || t.load(Ordering::SeqCst)),
        },
        store,
        time,
    }
}

impl Fixture {
    fn approve(&self, origin: Origin, steps: Vec<PlanStep>) -> i64 {
        let plan = Plan::new("test", steps).unwrap();
        let approval = Approval::grant(&plan, "1", START as u64).unwrap();
        self.add(origin, &plan, &approval)
    }

    fn add(&self, origin: Origin, plan: &Plan, approval: &Approval) -> i64 {
        let run_id = self
            .store
            .start_assistant_run(None, None, 1)
            .unwrap()
            .unwrap();
        self.store
            .finish_assistant_run(run_id, &Default::default(), 1)
            .unwrap();
        let new = NewPlan {
            run_id,
            origin,
            finding: None,
            plan_json: &serde_json::to_string(plan).unwrap(),
            plan_hash: &kh_policy::plan_hash(plan).unwrap(),
        };
        let id = self.store.add_plan(&new, START).unwrap();
        let approval = serde_json::to_string(approval).unwrap();
        assert!(
            self.store
                .approve_plan(id, &approval, "kevin", START)
                .unwrap()
        );
        id
    }

    /// Ends the oldest runnable job and returns what it was.
    fn finish_job(&self, state: &str, error: Option<&str>) -> serde_json::Value {
        let job = self.store.claim_job(START).unwrap().expect("a job");
        self.store.finish_job(job.id, state, error, START).unwrap();
        serde_json::from_str(&job.kind_json).unwrap()
    }

    fn state(&self, id: i64) -> (String, Option<String>) {
        let row = self.store.plan(id).unwrap().unwrap();
        (row.state, row.error)
    }
}

#[test]
fn steps_run_one_after_the_other() {
    let f = fixture();
    let id = f.approve(
        Origin::Runbook,
        vec![
            PlanStep::ScaleMemory {
                app: blog(),
                limit_mib: 1024,
            },
            PlanStep::Redeploy { app: blog() },
            PlanStep::RestartApp { app: blog() },
        ],
    );
    assert!(f.runner.tick().unwrap());
    let app = f.store.app("blog").unwrap().unwrap();
    assert_eq!(app.limits.memory_mib, 1024);
    assert_eq!(app.limits.pids, AppLimits::default().pids);
    // Looking again queues nothing twice.
    assert!(f.runner.tick().unwrap());
    assert_eq!(f.store.recent_jobs(None, 10).unwrap().len(), 1);
    // The build took longer than an approval is good for.
    f.time.fetch_add(3600, Ordering::SeqCst);
    assert_eq!(f.finish_job(state::SUCCEEDED, None)["kind"], "deploy");
    assert!(f.runner.tick().unwrap());
    assert_eq!(f.finish_job(state::SUCCEEDED, None)["kind"], "restart");
    assert!(!f.runner.tick().unwrap());
    assert_eq!(f.state(id), ("succeeded".into(), None));
    let audit = f.store.recent_audit(10).unwrap();
    assert!(
        audit
            .iter()
            .any(|e| e.actor == "kevin" && e.action == "job.enqueue")
    );
}

#[test]
fn a_failed_step_ends_the_plan() {
    let f = fixture();
    let id = f.approve(
        Origin::Runbook,
        vec![
            PlanStep::Redeploy { app: blog() },
            PlanStep::RestartApp { app: blog() },
        ],
    );
    f.runner.tick().unwrap();
    f.finish_job(state::FAILED, Some("no such image"));
    assert!(!f.runner.tick().unwrap());
    assert_eq!(f.state(id), ("failed".into(), Some("no such image".into())));
    assert_eq!(f.store.recent_jobs(None, 10).unwrap().len(), 1);
}

#[test]
fn an_approval_for_something_else_or_too_old_runs_nothing() {
    let f = fixture();
    let restart = Plan::new("a", vec![PlanStep::RestartApp { app: blog() }]).unwrap();
    let other = Plan::new("b", vec![PlanStep::Redeploy { app: blog() }]).unwrap();
    let approval = Approval::grant(&other, "1", START as u64).unwrap();
    let swapped = f.add(Origin::Runbook, &restart, &approval);
    f.runner.tick().unwrap();
    assert_eq!(f.state(swapped).0, "failed");

    let late = f.approve(Origin::Runbook, restart.steps.clone());
    f.time.fetch_add(3600, Ordering::SeqCst);
    f.runner.tick().unwrap();
    assert_eq!(f.state(late).1.as_deref(), Some("approval expired"));
    assert!(f.store.recent_jobs(None, 10).unwrap().is_empty());
}

#[test]
fn ai_off_stops_the_ais_plans_only() {
    let f = fixture();
    let steps = || vec![PlanStep::RestartApp { app: blog() }];
    let ai = f.approve(Origin::Ai, steps());
    let own = f.approve(Origin::Runbook, steps());
    f.store.set_ai_enabled(false).unwrap();
    assert!(f.runner.tick().unwrap());
    assert_eq!(f.state(ai).1.as_deref(), Some("the AI was turned off"));
    assert_eq!(f.state(own).0, "running");
}

#[test]
fn a_route_is_only_applied_as_it_was_shown() {
    let f = fixture();
    let route = |d: &str| {
        vec![PlanStep::ApplyRoute {
            app: blog(),
            domains: vec![d.to_owned()],
        }]
    };
    let same = f.approve(Origin::Ai, route("blog.example.com"));
    let other = f.approve(Origin::Ai, route("evil.example.com"));
    f.runner.tick().unwrap();
    assert_eq!(f.state(same).0, "running");
    assert_eq!(f.state(other).0, "failed");
}
