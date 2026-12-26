#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, Ordering};

use super::*;
use kh_store::jobs::state;

struct Scripted(Mutex<Vec<Result<(), Failure>>>);

impl Runner for Scripted {
    async fn run(&self, _job: &JobRow) -> Result<(), Failure> {
        self.0.lock().unwrap().remove(0)
    }
}

fn worker(results: Vec<Result<(), Failure>>) -> (Worker<Scripted>, Arc<Store>, Arc<AtomicI64>) {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let now = Arc::new(AtomicI64::new(1000));
    let t = now.clone();
    let clock: Clock = Arc::new(move || t.load(Ordering::SeqCst));
    let w = Worker::new(
        store.clone(),
        Arc::new(Scripted(Mutex::new(results))),
        Arc::new(Notify::new()),
        clock,
    );
    (w, store, now)
}

#[tokio::test]
async fn transient_failures_retry_with_backoff_then_give_up() {
    let fail = || Err(Failure::transient("helper unavailable"));
    let (w, store, now) = worker(vec![fail(), fail(), fail()]);
    let id = store.enqueue_job("{}", Some("blog"), 1000).unwrap();

    assert!(w.run_once().await.unwrap());
    assert!(!w.run_once().await.unwrap(), "waits for the backoff");
    now.fetch_add(backoff_secs(1), Ordering::SeqCst);
    assert!(w.run_once().await.unwrap());
    now.fetch_add(backoff_secs(2), Ordering::SeqCst);
    assert!(w.run_once().await.unwrap());

    let job = store.job(id).unwrap().unwrap();
    assert_eq!(job.state, state::FAILED);
    assert_eq!(job.attempts, MAX_ATTEMPTS);
}

#[tokio::test]
async fn permanent_failure_and_success_are_recorded() {
    let (w, store, _) = worker(vec![Err(Failure::permanent("no such image")), Ok(())]);
    let a = store.enqueue_job("{}", Some("a"), 1000).unwrap();
    let b = store.enqueue_job("{}", Some("b"), 1000).unwrap();
    w.run_once().await.unwrap();
    w.run_once().await.unwrap();
    let a = store.job(a).unwrap().unwrap();
    assert_eq!(
        (a.state.as_str(), a.last_error.as_deref()),
        (state::FAILED, Some("no such image"))
    );
    assert_eq!(store.job(b).unwrap().unwrap().state, state::SUCCEEDED);
}

#[test]
fn backoff_grows() {
    assert_eq!(
        (1..=4).map(backoff_secs).collect::<Vec<_>>(),
        [10, 40, 160, 640]
    );
}

/// Jobs of kind `"long"` wait for `gate`; the others end at once.
struct Mixed {
    gate: tokio::sync::Semaphore,
}

impl Runner for Mixed {
    async fn run(&self, job: &JobRow) -> Result<(), Failure> {
        if self.is_long(job) {
            self.gate.acquire().await.unwrap().forget();
        }
        Ok(())
    }

    fn is_long(&self, job: &JobRow) -> bool {
        job.kind_json == "\"long\""
    }
}

#[tokio::test(start_paused = true)]
async fn a_long_job_holds_up_only_its_own_app() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let runner = Arc::new(Mixed {
        gate: tokio::sync::Semaphore::new(0),
    });
    let clock: Clock = Arc::new(|| 1000);
    let start = || {
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let notify = Arc::new(Notify::new());
        let w = Worker::new(store.clone(), runner.clone(), notify, clock.clone());
        let done = tokio::spawn(w.run(async move {
            let _ = stopped.await;
        }));
        (stop, done)
    };
    let state = |id| store.job(id).unwrap().unwrap().state;
    let settle = || tokio::time::sleep(IDLE_POLL * 3);
    let long = store.enqueue_job("\"long\"", Some("blog"), 1000).unwrap();
    let same = store.enqueue_job("{}", Some("blog"), 1000).unwrap();
    let other = store.enqueue_job("{}", Some("shop"), 1000).unwrap();

    let (stop, done) = start();
    settle().await;
    assert_eq!(state(long), state::RUNNING);
    assert_eq!(state(same), state::QUEUED);
    assert_eq!(state(other), state::SUCCEEDED);

    // Stopping the panel does not wait for it, and it runs again later.
    stop.send(()).unwrap();
    done.await.unwrap().unwrap();
    assert_eq!(state(long), state::RUNNING);
    let (_stop, _done) = start();
    settle().await;
    assert_eq!(store.job(long).unwrap().unwrap().attempts, 2);
    runner.gate.add_permits(1);
    settle().await;
    assert_eq!(state(long), state::SUCCEEDED);
    assert_eq!(state(same), state::SUCCEEDED);
}
