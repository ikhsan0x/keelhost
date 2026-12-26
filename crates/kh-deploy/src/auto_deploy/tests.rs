#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Mutex;

use kh_store::apps::{AppLimits, NewApp};

use super::*;
use crate::source::{FetchError, FetchRequest, Fetched, RepoAccess};

/// Answers with the commit it holds, or fails without one, and counts the
/// questions that came with a token.
struct Branch(Mutex<Option<&'static str>>, Mutex<usize>);

impl Fetcher for Arc<Branch> {
    async fn fetch(&self, _: FetchRequest) -> Result<Fetched, FetchError> {
        unreachable!("only the deploy itself clones")
    }

    async fn latest_commit(
        &self,
        url: &GitUrl,
        branch: &str,
        access: Option<&RepoAccess>,
    ) -> Result<String, FetchError> {
        *self.1.lock().unwrap() += usize::from(access.is_some());
        assert_eq!(
            (url.as_str(), branch),
            ("https://git.example.com/blog", "main")
        );
        let commit = *self.0.lock().unwrap();
        commit
            .map(str::to_owned)
            .ok_or_else(|| FetchError::Git("unreachable".into()))
    }
}

struct Setup {
    auto: AutoDeploy<Arc<Branch>>,
    store: Arc<Store>,
    branch: Arc<Branch>,
}

const GIT: &str = r#"{"kind":"static_site","url":"https://git.example.com/blog","branch":"main"}"#;
const IMAGE: &str = r#"{"kind":"oci_image","reference":"nginx:1.27"}"#;

fn setup(source_json: &str) -> Setup {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let app = NewApp {
        slug: "blog",
        source_json,
        internal_port: 8080,
        limits: AppLimits::default(),
        domains: &[],
        volume: None,
    };
    store.create_app(&app, 1).unwrap();
    store.set_auto_deploy("blog", true).unwrap();
    let branch = Arc::new(Branch(Mutex::new(Some("aaa")), Mutex::new(0)));
    let auto = AutoDeploy {
        store: store.clone(),
        key: Arc::new(MasterKey::generate().unwrap()),
        fetcher: branch.clone(),
        jobs: Arc::new(Notify::new()),
        pushes: Arc::new(Pushes::default()),
        clock: Arc::new(|| 100),
    };
    Setup {
        auto,
        store,
        branch,
    }
}

impl Setup {
    async fn check(&self) -> Checked {
        self.auto.check("blog", Reason::Round).await.unwrap()
    }

    /// Plays the worker: ends the queued job, as a deploy of `commit`.
    fn work(&self, commit: &str, ok: bool) -> i64 {
        let job = self.store.claim_job(100).unwrap().expect("a queued job");
        let id = self.store.create_deployment("blog", 100).unwrap();
        self.store.start_build(id, Some(commit)).unwrap();
        if !ok {
            self.store.fail_deployment(id, "broken", 100).unwrap();
        }
        let state = if ok { "succeeded" } else { "failed" };
        self.store.finish_job(job.id, state, None, 100).unwrap();
        id
    }
}

#[tokio::test]
async fn each_commit_is_deployed_once_even_if_it_fails() {
    let s = setup(GIT);
    assert_eq!(s.check().await, Checked::Queued);
    assert_eq!(s.check().await, Checked::Busy, "the deploy still waits");
    s.work("aaa", false);
    assert_eq!(s.check().await, Checked::Unchanged);
    *s.branch.0.lock().unwrap() = Some("bbb");
    assert_eq!(s.check().await, Checked::Queued);
    let events = s.store.audit_page(None, None, 10).unwrap();
    assert!(
        events
            .iter()
            .any(|e| e.action == "app.auto_deploy" && e.detail == "bbb" && e.actor == "system")
    );
}

#[tokio::test]
async fn a_rollback_is_not_undone() {
    let s = setup(GIT);
    s.check().await;
    let first = s.work("aaa", true);
    // The owner deploys the next commit by hand and goes back at once.
    *s.branch.0.lock().unwrap() = Some("bbb");
    let second = s.store.create_deployment("blog", 1).unwrap();
    s.store.start_build(second, Some("bbb")).unwrap();
    s.store.create_rollback("blog", first, 1).unwrap();
    assert_eq!(s.check().await, Checked::Unchanged);
    assert_eq!(s.check().await, Checked::Unchanged);
    // A branch that was moved back is a change like any other.
    *s.branch.0.lock().unwrap() = Some("aaa");
    assert_eq!(s.check().await, Checked::Queued);
}

#[tokio::test]
async fn stopped_images_and_switched_off_apps_are_left_alone() {
    let s = setup(IMAGE);
    assert_eq!(s.check().await, Checked::Skipped);
    let s = setup(GIT);
    s.store.set_app_stopped("blog", true, 1).unwrap();
    assert_eq!(s.check().await, Checked::Skipped);
    // Started again, it catches up.
    s.store.set_app_stopped("blog", false, 1).unwrap();
    assert_eq!(s.check().await, Checked::Queued);
    let s = setup(GIT);
    s.store.set_auto_deploy("blog", false).unwrap();
    assert_eq!(s.check().await, Checked::Skipped);
    assert!(s.store.recent_jobs(None, 5).unwrap().is_empty());
}

#[tokio::test]
async fn a_failed_look_is_reported_and_tried_again() {
    let s = setup(GIT);
    *s.branch.0.lock().unwrap() = None;
    assert_eq!(s.check().await, Checked::Failed);
    let row = s.store.auto_deploy("blog").unwrap();
    assert_eq!(row.error.as_deref(), Some("git failed: unreachable"));
    assert_eq!(row.seen_commit, None);
    *s.branch.0.lock().unwrap() = Some("aaa");
    assert_eq!(s.check().await, Checked::Queued);
    assert_eq!(s.store.auto_deploy("blog").unwrap().error, None);
}

#[tokio::test]
async fn a_private_repository_is_asked_with_its_token() {
    let s = setup(GIT);
    let (url, _) = git_source(GIT).unwrap();
    let token = RepoAccess::parse(&url, None, "a-good-token").unwrap();
    access::save(&s.store, &s.auto.key, "blog", &url, &token, 1).unwrap();
    assert_eq!(s.check().await, Checked::Queued);
    assert_eq!(*s.branch.1.lock().unwrap(), 1);
    s.work("aaa", true);

    // A token this server's key cannot open is trouble the owner sees, and
    // the host is not asked without it.
    s.store
        .put_secret("git:blog", "git.example.com:443", &[1; 80], 2)
        .unwrap();
    assert_eq!(s.check().await, Checked::Failed);
    let error = s.store.auto_deploy("blog").unwrap().error.unwrap();
    assert!(
        error.contains("access token could not be opened"),
        "{error}"
    );
}

/// Runs the whole loop while `during` acts, in made-up time.
async fn running(s: Setup, during: impl AsyncFnOnce(Arc<Store>, Arc<Branch>, Arc<Pushes>)) {
    let (store, branch, pushes) = (s.store, s.branch, s.auto.pushes.clone());
    s.auto.run(during(store, branch, pushes)).await;
}

fn open_deploys(store: &Store) -> usize {
    let jobs = store.recent_jobs(None, 50).unwrap();
    let open = |j: &&kh_store::jobs::JobRow| matches!(j.state.as_str(), "queued" | "running");
    jobs.iter().filter(open).count()
}

#[tokio::test(start_paused = true)]
async fn a_push_is_deployed_right_away() {
    let s = setup(GIT);
    running(s, async |store, _, pushes| {
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(open_deploys(&store), 0, "the first round is later");
        pushes.report("blog");
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(open_deploys(&store), 1);
        let events = store.audit_page(None, None, 10).unwrap();
        assert!(events.iter().any(|e| e.detail == "aaa (webhook)"));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn pushes_during_a_build_come_to_one_more_build() {
    let s = setup(GIT);
    running(s, async |store, branch, pushes| {
        pushes.report("blog");
        tokio::time::sleep(Duration::from_secs(1)).await;
        let job = store.claim_job(100).unwrap().expect("the first deploy");
        for commit in ["bbb", "ccc", "ddd"] {
            *branch.0.lock().unwrap() = Some(commit);
            pushes.report("blog");
            tokio::time::sleep(Duration::from_secs(20)).await;
        }
        assert_eq!(open_deploys(&store), 1, "only the one that runs");
        store.finish_job(job.id, "succeeded", None, 100).unwrap();
        tokio::time::sleep(BUSY_WAIT * 2).await;
        assert_eq!(open_deploys(&store), 1);
        assert_eq!(
            store.auto_deploy("blog").unwrap().seen_commit.as_deref(),
            Some("ddd")
        );
        assert_eq!(store.recent_jobs(None, 50).unwrap().len(), 2);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_report_without_a_new_commit_deploys_nothing() {
    let s = setup(GIT);
    let id = s.store.create_deployment("blog", 1).unwrap();
    s.store.start_build(id, Some("aaa")).unwrap();
    running(s, async |store, _, pushes| {
        // A replayed request, over and over.
        for _ in 0..100 {
            pushes.report("blog");
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        assert!(store.recent_jobs(None, 50).unwrap().is_empty());
        // Turned off, a push does nothing either.
        store.set_auto_deploy("blog", false).unwrap();
        pushes.report("blog");
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert!(pushes.waiting().is_empty());
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_push_that_no_webhook_told_of_is_found_by_the_next_round() {
    let s = setup(GIT);
    running(s, async |store, _, _| {
        tokio::time::sleep(FIRST_CHECK + Duration::from_secs(1)).await;
        assert_eq!(open_deploys(&store), 1);
    })
    .await;
}
