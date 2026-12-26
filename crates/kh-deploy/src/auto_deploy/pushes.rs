//! Pushes that Git hosts reported and nobody has looked at yet.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::Instant;

/// Reports about one app lead to at most one look in this time, however
/// many come. The first one is looked at right away.
const GAP: Duration = Duration::from_secs(10);
/// When an app that had another job open is looked at again.
pub(super) const BUSY_WAIT: Duration = Duration::from_secs(3);

#[derive(Debug, Default)]
struct Queue {
    /// When to look at an app. One entry for each, so a flood of reports
    /// takes no more room than one.
    due: BTreeMap<String, Instant>,
    /// Looks of the last [`GAP`].
    looked: BTreeMap<String, Instant>,
}

/// Shared by the API, which reports pushes, and [`super::AutoDeploy`]. It is
/// in memory only: after a restart the next round finds the commit.
#[derive(Debug, Default)]
pub struct Pushes {
    queue: Mutex<Queue>,
    news: Notify,
}

impl Pushes {
    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Something was pushed to the repository of `app`.
    pub fn report(&self, app: &str) {
        let now = Instant::now();
        let mut q = self.queue();
        let at = q.looked.get(app).map_or(now, |t| (*t + GAP).max(now));
        q.due.entry(app.to_owned()).or_insert(at);
        drop(q);
        self.news.notify_one();
    }

    /// The apps that wait, for tests of the API.
    pub fn waiting(&self) -> Vec<String> {
        self.queue().due.keys().cloned().collect()
    }

    /// Puts an app back that could not be looked at.
    pub(super) fn later(&self, app: &str, wait: Duration) {
        let at = Instant::now() + wait;
        self.queue().due.insert(app.to_owned(), at);
    }

    /// The next app to look at, as soon as it is due. Dropping this while
    /// it waits loses nothing.
    pub(super) async fn next(&self) -> String {
        loop {
            let first = {
                let mut q = self.queue();
                let now = Instant::now();
                q.looked.retain(|_, t| *t + GAP > now);
                let first = q.due.iter().min_by_key(|(_, at)| **at);
                match first.map(|(app, at)| (app.clone(), *at)) {
                    Some((app, at)) if at <= now => {
                        q.due.remove(&app);
                        q.looked.insert(app.clone(), now);
                        return app;
                    }
                    other => other.map(|(_, at)| at),
                }
            };
            match first {
                Some(at) => {
                    tokio::select! {
                        () = tokio::time::sleep_until(at) => {}
                        () = self.news.notified() => {}
                    }
                }
                None => self.news.notified().await,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn many_reports_come_to_one_look_at_a_time() {
        let p = Pushes::default();
        let began = Instant::now();
        for _ in 0..1000 {
            p.report("blog");
        }
        p.report("shop");
        assert_eq!(p.waiting(), ["blog", "shop"]);
        assert_eq!(p.next().await, "blog");
        assert_eq!(p.next().await, "shop");
        assert_eq!(began.elapsed(), Duration::ZERO, "right away");
        // One that comes during or shortly after a look gets one of its own.
        p.report("blog");
        p.report("blog");
        assert_eq!(p.next().await, "blog");
        assert!(began.elapsed() >= GAP);
        assert!(p.waiting().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn an_app_that_was_busy_does_not_hold_up_the_others() {
        let p = Pushes::default();
        p.report("blog");
        assert_eq!(p.next().await, "blog");
        p.later("blog", BUSY_WAIT);
        p.report("shop");
        assert_eq!(p.next().await, "shop");
        assert_eq!(p.next().await, "blog");
    }

    #[tokio::test(start_paused = true)]
    async fn a_report_wakes_who_waits() {
        let p = std::sync::Arc::new(Pushes::default());
        let other = p.clone();
        let task = tokio::spawn(async move { other.next().await });
        tokio::time::sleep(Duration::from_secs(60)).await;
        p.report("blog");
        assert_eq!(task.await.unwrap(), "blog");
    }
}
