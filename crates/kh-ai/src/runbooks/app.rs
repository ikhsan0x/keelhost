//! Runbooks about one app. An app that is down gets one explanation, the
//! most specific one: running out of memory also looks like a restart loop
//! and like an app that does not answer.

use std::net::IpAddr;

use super::{Finding, Notes, Severity};
use crate::StepRequest;
use crate::facts::{AppFacts, DeploymentFacts, HostFacts, Snapshot};
use crate::logs::{announced_port, clue};

const DAY: i64 = 24 * 3600;
/// The threshold of the `volume_full` alert.
const VOLUME_PCT: f64 = 90.0;
const MAX_MEMORY_MIB: u32 = 16384;

/// Alerts that only say the app is not healthy.
const DOWN: &[&str] = &["app_down", "restart_loop", "oom_killed"];

pub(super) fn examine(s: &Snapshot, a: &AppFacts, notes: &mut Notes) {
    let slug = a.slug.as_str();
    if a.stopped {
        if s.focus.is_some() {
            let f = Finding::new(
                "app_stopped",
                Severity::Info,
                Some(&a.slug),
                format!("{slug} is stopped"),
                "You stopped it, so it stays down until you start or deploy it.",
            );
            notes.add(f.advise("Press Start on the app's page."), slug, DOWN);
        }
        return volumes(a, notes);
    }
    if a.busy {
        let f = Finding::new(
            "job_running",
            Severity::Info,
            Some(&a.slug),
            format!("{slug} is being changed right now"),
            "A deploy or another job for this app is under way.",
        );
        return notes.add(f.advise("Check again when it has ended."), slug, DOWN);
    }
    let health = out_of_memory(s, a)
        .or_else(|| restart_loop(s, a))
        .or_else(|| not_answering(s, a));
    match health {
        Some(f) => notes.add(f, slug, DOWN),
        None => deploy_failed(a, notes),
    }
    volumes(a, notes);
    dependencies(s, a, notes);
    domains(s, a, notes);
}

/// An alert of this kind since the live version started, open or not.
fn alerted(s: &Snapshot, a: &AppFacts, kind: &str) -> Option<i64> {
    let since = a.live.as_ref()?.at.max(s.now - DAY);
    s.alerts
        .iter()
        .filter(|x| x.kind == kind && x.subject == a.slug.as_str() && x.opened_at >= since)
        .map(|x| x.opened_at)
        .min()
}

fn is_open(s: &Snapshot, a: &AppFacts, kind: &str) -> bool {
    s.alerts
        .iter()
        .any(|x| x.open && x.kind == kind && x.subject == a.slug.as_str())
}

/// The next limit to try, if the server has the memory for it.
fn larger_limit(host: Option<&HostFacts>, now_mib: u32) -> Option<u32> {
    let host = host?;
    let next = now_mib.saturating_mul(2).min(MAX_MEMORY_MIB);
    let free = host.mem_total.saturating_sub(host.mem_used) >> 20;
    let fits = u64::from(next - now_mib.min(next)) <= free
        && u64::from(next) <= (host.mem_total >> 20) * 3 / 4;
    (next > now_mib && fits).then_some(next)
}

fn out_of_memory(s: &Snapshot, a: &AppFacts) -> Option<Finding> {
    let killed = a.container.as_ref().is_some_and(|c| c.oom_killed)
        || is_open(s, a, "oom_killed")
        || alerted(s, a, "oom_killed").is_some();
    if !killed {
        return None;
    }
    let slug = &a.slug;
    let f = Finding::new(
        "out_of_memory",
        Severity::Critical,
        Some(slug),
        format!("{slug} runs out of memory"),
        format!(
            "Its container reached the limit of {} MiB and was killed.",
            a.memory_mib
        ),
    );
    Some(match larger_limit(s.host.as_ref(), a.memory_mib) {
        Some(memory_mib) => f
            .advise(format!(
                "Raise the limit to {memory_mib} MiB and deploy again. If memory keeps growing after that, the app has a leak."
            ))
            .propose(vec![
                StepRequest::SetMemory {
                    app: slug.clone(),
                    memory_mib,
                },
                StepRequest::Redeploy { app: slug.clone() },
            ]),
        None => f
            .advise("The server has no room for a higher limit. Lower the limit of another app, or move to a larger server.")
            .advise("Many runtimes can be told to use less, for example with fewer worker processes."),
    })
}

/// The version to go back to, when the trouble began within a day of the
/// live version's start.
fn roll_back(a: &AppFacts, trouble_at: i64) -> Option<StepRequest> {
    let live = a.live.as_ref()?;
    let after = trouble_at - live.at;
    ((0..=DAY).contains(&after)).then_some(())?;
    Some(StepRequest::Rollback {
        app: a.slug.clone(),
        to_deployment: a.previous?,
    })
}

fn restart_loop(s: &Snapshot, a: &AppFacts) -> Option<Finding> {
    let restarting = a
        .container
        .as_ref()
        .is_some_and(|c| c.state == "restarting");
    if !restarting && !is_open(s, a, "restart_loop") {
        return None;
    }
    let slug = &a.slug;
    let restarts = a.container.as_ref().map_or(0, |c| c.restart_count);
    let mut f = Finding::new(
        "restart_loop",
        Severity::Critical,
        Some(slug),
        format!("{slug} keeps crashing"),
        format!("Docker has restarted its container {restarts} times because the program ends."),
    );
    if let Some(means) = clue(&a.log) {
        f = f.advise(means);
    }
    let began = alerted(s, a, "restart_loop").unwrap_or(s.now);
    Some(match roll_back(a, began) {
        Some(step) => f
            .advise("It began soon after the last deploy. Going back to the version before it should bring the app back.")
            .propose(vec![step]),
        None => f.advise("The last lines under Logs usually say why it ends."),
    })
}

fn not_answering(s: &Snapshot, a: &AppFacts) -> Option<Finding> {
    let probe = a.probe.as_ref().filter(|p| !p.ok)?;
    let live = a.live.as_ref()?;
    let slug = &a.slug;
    let restart = vec![StepRequest::Restart { app: slug.clone() }];
    let finding = |name, title: String, detail: String| {
        Finding::new(name, Severity::Critical, Some(slug), title, detail)
    };
    let state = a.container.as_ref().map(|c| c.state.as_str());
    if state == Some("missing") {
        return Some(
            finding(
                "container_missing",
                format!("{slug} has no container"),
                "Something outside Keelhost removed it.".into(),
            )
            .advise("A new deploy creates it again.")
            .propose(vec![StepRequest::Redeploy { app: slug.clone() }]),
        );
    }
    if let Some(state) = state.filter(|s| *s != "running") {
        let f = finding(
            "container_not_running",
            format!("{slug} is not running"),
            format!("Its container is {state}, although it should run."),
        );
        return Some(with_clue(f, a).advise("Start it again.").propose(restart));
    }
    if let Some(f) = wrong_port(a) {
        return Some(f);
    }
    let began = alerted(s, a, "app_down").unwrap_or(s.now);
    if let Some(status) = probe.status {
        let f = with_clue(
            finding(
                "app_errors",
                format!("{slug} answers with errors"),
                format!(
                    "The app runs but answers HTTP {status}. Visitors see an error page, or 502 from the proxy."
                ),
            ),
            a,
        );
        return Some(match roll_back(a, began) {
            Some(step) => f
                .advise(format!("It began within a day of deployment {}. Go back to the version before it.", live.id))
                .propose(vec![step]),
            None => f
                .advise("Look at the app's log for the error. A restart can help if a connection got stuck.")
                .propose(restart),
        });
    }
    let why = probe.error.as_deref().unwrap_or("no answer");
    let f = finding(
        "app_not_answering",
        format!("{slug} does not answer"),
        format!(
            "Its container runs, but nothing answers on port {} ({why}). Visitors get 502 from the proxy.",
            a.internal_port
        ),
    );
    Some(
        with_clue(f, a)
            .advise("Restart it. If it stops answering again, look at its log.")
            .propose(restart),
    )
}

fn with_clue(f: Finding, a: &AppFacts) -> Finding {
    match clue(&a.log) {
        Some(means) => f.advise(means),
        None => f,
    }
}

fn wrong_port(a: &AppFacts) -> Option<Finding> {
    let port = announced_port(&a.log).filter(|p| *p != a.internal_port)?;
    let slug = &a.slug;
    let f = Finding::new(
        "wrong_port",
        Severity::Critical,
        Some(slug),
        format!("{slug} listens on another port"),
        format!(
            "Its log says it listens on port {port}, but Keelhost sends visitors to port {}.",
            a.internal_port
        ),
    );
    Some(f.advise(format!(
        "Set the port to {port} in the app's settings and deploy, or make the app listen on {} on all interfaces.",
        a.internal_port
    )))
}

/// The newest deploy failed. The app may still run its older version.
fn deploy_failed(a: &AppFacts, notes: &mut Notes) {
    let Some(last) = a.last.as_ref().filter(|d| d.state == "failed") else {
        return;
    };
    let error = last.error.as_deref().unwrap_or("no reason was recorded");
    let severity = if a.live.is_some() {
        Severity::Warning
    } else {
        Severity::Critical
    };
    let slug = &a.slug;
    let mut f = Finding::new(
        "deploy_failed",
        severity,
        Some(slug),
        format!("The last deploy of {slug} failed"),
        format!(
            "{error}{}",
            if a.live.is_some() {
                " The version before it keeps running."
            } else {
                ""
            }
        ),
    );
    if error.contains("did not answer on its port")
        && let Some(port) = wrong_port(a)
    {
        f = f.advise(port.detail);
    }
    f = with_clue(f, a);
    notes.add(f.advise(advice_for(error, last)), slug.as_str(), &[]);
}

fn advice_for(error: &str, last: &DeploymentFacts) -> String {
    let has = |words: &[&str]| words.iter().any(|w| error.contains(w));
    if has(&["did not answer on its port"]) {
        "Check that the app listens on its port on 0.0.0.0, not only on 127.0.0.1, and that it does not need longer to start.".into()
    } else if has(&["root helper is unavailable"]) {
        "The helper does not run. Look at `systemctl status keelhost-helper` on the server.".into()
    } else if has(&["DNS: "]) {
        "Check the Cloudflare token in Settings, and that it covers the domain's zone.".into()
    } else if has(&["source: "]) {
        "Check the repository address, the branch, and that the repository can be read.".into()
    } else if has(&["repository: "]) {
        "Change what the message names, in the repository or in the app's Settings tab, then deploy again.".into()
    } else if has(&["pull"]) {
        "Check the image's name and tag, and that it is public.".into()
    } else if has(&["build"]) {
        format!(
            "Open the build log of deployment {}; the last lines say what failed.",
            last.id
        )
    } else {
        "Fix what the message says, then deploy again.".into()
    }
}

fn volumes(a: &AppFacts, notes: &mut Notes) {
    let slug = a.slug.as_str();
    let each = [
        (a.volume_pct, "volume", slug.to_owned()),
        (
            a.database_volume_pct,
            "database volume",
            format!("{slug}/database"),
        ),
    ];
    for (pct, what, subject) in each {
        let Some(pct) = pct.filter(|p| *p >= VOLUME_PCT) else {
            continue;
        };
        let f = Finding::new(
            "volume_full",
            if pct >= 98.0 {
                Severity::Critical
            } else {
                Severity::Warning
            },
            Some(&a.slug),
            format!("The {what} of {slug} is {pct:.0}% full"),
            "Writes fail when it is full, and the app may stop working.",
        );
        let f = f.advise(if what == "volume" {
            "Delete what is not needed under Files, or make the volume larger on the app's Storage tab."
        } else {
            "Delete old rows, or make the volume larger on the app's Database tab."
        });
        notes.add(f, &subject, &["volume_full"]);
    }
}

/// Problems that stand beside the app's own health.
fn dependencies(s: &Snapshot, a: &AppFacts, notes: &mut Notes) {
    let slug = a.slug.as_str();
    let open = |kind: &str| {
        s.alerts
            .iter()
            .find(|x| x.open && x.kind == kind && x.subject == slug)
    };
    if let Some(alert) = open("database_down") {
        let f = Finding::new(
            "database_down",
            Severity::Critical,
            Some(&a.slug),
            format!("The database of {slug} does not answer"),
            alert.message.clone(),
        );
        notes.add(
            f.advise(
                "If it ran out of memory, give it more under Database; that also restarts it.",
            ),
            slug,
            &["database_down"],
        );
    }
    if let Some(alert) = open("cache_down") {
        let f = Finding::new(
            "cache_down",
            Severity::Critical,
            Some(&a.slug),
            format!("The Redis of {slug} does not answer"),
            alert.message.clone(),
        );
        notes.add(
            f.advise(
                "Restart it on the app's Database tab. That empties it, as every restart does.",
            ),
            slug,
            &["cache_down"],
        );
    }
    if let Some(alert) = open("cpu_high") {
        let f = Finding::new(
            "cpu_high",
            Severity::Warning,
            Some(&a.slug),
            format!("{slug} uses all the CPU it may use"),
            alert.message.clone(),
        );
        notes.add(
            f.advise(
                "If this is normal traffic, raise its CPU limit in the app's settings and deploy.",
            ),
            slug,
            &["cpu_high"],
        );
    }
    if let Some(alert) = open("task_failed") {
        let f = Finding::new(
            "task_failed",
            Severity::Warning,
            Some(&a.slug),
            format!("A scheduled task of {slug} failed"),
            alert.message.clone(),
        );
        notes.add(
            f.advise("Its output is under Schedule on the app's page."),
            slug,
            &["task_failed"],
        );
    }
}

fn domains(s: &Snapshot, a: &AppFacts, notes: &mut Notes) {
    if a.live.is_none() {
        return;
    }
    for d in &a.domains {
        let Some(found) = &d.addresses else { continue };
        let name = &d.name;
        if found.is_empty() {
            let f = Finding::new(
                "domain_not_found",
                Severity::Critical,
                Some(&a.slug),
                format!("{name} does not lead anywhere"),
                "The name has no address in DNS, so nobody can open it and it cannot get an HTTPS certificate.",
            );
            let f = if s.manages_dns {
                f.advise("Keelhost can set the record again through Cloudflare. New records can take a few minutes to show.")
                    .propose(vec![StepRequest::ReapplyRoute { app: a.slug.clone() }])
            } else {
                f.advise("Add an A record that points to this server at your DNS provider. New records can take a few minutes to show.")
            };
            notes.add(f, a.slug.as_str(), &[]);
        } else if !s.public_ips.is_empty() && !found.iter().any(|ip| s.public_ips.contains(ip)) {
            let to: Vec<String> = found.iter().take(2).map(IpAddr::to_string).collect();
            let f = Finding::new(
                "domain_elsewhere",
                Severity::Info,
                Some(&a.slug),
                format!("{name} points to another address"),
                format!("It leads to {}, not to this server.", to.join(", ")),
            );
            notes.add(
                f.advise("That is right if a proxy such as Cloudflare is in front of it. Otherwise change its A record."),
                a.slug.as_str(),
                &[],
            );
        }
    }
}
