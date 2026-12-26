use super::*;
use crate::facts::{
    AlertFacts, AppFacts, BackupFacts, ContainerFacts, DeploymentFacts, DomainFacts, HostFacts,
    ProbeFacts,
};

const NOW: i64 = 1_800_000_000;
const GIB: u64 = 1 << 30;

fn slug(s: &str) -> AppSlug {
    AppSlug::parse(s).unwrap()
}

fn healthy(name: &str) -> AppFacts {
    let live = DeploymentFacts {
        id: 7,
        state: "live".into(),
        error: None,
        at: NOW - 3 * 24 * 3600,
    };
    AppFacts {
        slug: slug(name),
        stopped: false,
        busy: false,
        internal_port: 8080,
        memory_mib: 512,
        domains: vec![],
        container: Some(ContainerFacts {
            state: "running".into(),
            restart_count: 0,
            oom_killed: false,
        }),
        probe: Some(ProbeFacts {
            ok: true,
            status: Some(200),
            error: None,
        }),
        last: Some(live.clone()),
        live: Some(live),
        previous: Some(5),
        volume_pct: None,
        database_volume_pct: None,
        log: vec![],
    }
}

fn server(apps: Vec<AppFacts>) -> Snapshot {
    Snapshot {
        now: NOW,
        host: Some(HostFacts {
            at: NOW - 5,
            mem_used: GIB,
            mem_total: 4 * GIB,
            disk_used: 10,
            disk_total: 100,
        }),
        apps,
        backup: BackupFacts {
            configured: true,
            last_error: None,
        },
        ..Snapshot::default()
    }
}

fn alert(kind: &str, subject: &str, ago: i64) -> AlertFacts {
    AlertFacts {
        kind: kind.into(),
        subject: subject.into(),
        message: format!("{kind} on {subject}"),
        opened_at: NOW - ago,
        open: true,
    }
}

fn down(a: &mut AppFacts, status: Option<u16>) {
    a.probe = Some(ProbeFacts {
        ok: false,
        status,
        error: Some("connect: connection refused".into()),
    });
}

fn names(r: &Report) -> Vec<&str> {
    r.findings.iter().map(|f| f.runbook.as_str()).collect()
}

#[test]
fn a_healthy_server_has_no_findings() {
    assert_eq!(examine(&server(vec![healthy("blog")])), Report::default());
}

#[test]
fn out_of_memory_wins_over_what_it_causes() {
    let mut a = healthy("blog");
    a.container.as_mut().unwrap().oom_killed = true;
    down(&mut a, None);
    let mut s = server(vec![a]);
    s.alerts = vec![
        alert("oom_killed", "blog", 60),
        alert("restart_loop", "blog", 50),
        alert("app_down", "blog", 40),
    ];
    let r = examine(&s);
    assert_eq!(names(&r), ["out_of_memory"]);
    assert!(r.unexplained.is_empty());
    let app = slug("blog");
    assert_eq!(
        r.findings[0].steps,
        [
            StepRequest::SetMemory {
                app: app.clone(),
                memory_mib: 1024
            },
            StepRequest::Redeploy { app }
        ]
    );
}

#[test]
fn no_larger_limit_than_the_server_can_give() {
    let mut a = healthy("blog");
    a.container.as_mut().unwrap().oom_killed = true;
    for (used, total) in [(3900 << 20, 4 * GIB), (300 << 20, GIB)] {
        let mut s = server(vec![a.clone()]);
        let host = s.host.as_mut().unwrap();
        (host.mem_used, host.mem_total) = (used, total);
        let f = &examine(&s).findings;
        let f = f.iter().find(|f| f.runbook == "out_of_memory").unwrap();
        assert!(f.steps.is_empty(), "{f:?}");
    }
}

#[test]
fn a_crash_after_a_deploy_is_rolled_back() {
    let mut a = healthy("blog");
    a.container.as_mut().unwrap().state = "restarting".into();
    a.live.as_mut().unwrap().at = NOW - 3600;
    down(&mut a, None);
    let mut s = server(vec![a]);
    s.alerts = vec![alert("restart_loop", "blog", 1800)];
    let r = examine(&s);
    assert_eq!(names(&r), ["restart_loop"]);
    assert_eq!(
        r.findings[0].steps,
        [StepRequest::Rollback {
            app: slug("blog"),
            to_deployment: 5
        }]
    );
    // An old version that starts to crash is not the deploy's fault.
    s.apps[0].live.as_mut().unwrap().at = NOW - 30 * 24 * 3600;
    assert!(examine(&s).findings[0].steps.is_empty());
}

#[test]
fn an_app_on_another_port_gets_no_restart() {
    let mut a = healthy("blog");
    down(&mut a, None);
    a.log = vec!["Server listening on port 3000".into()];
    let r = examine(&server(vec![a.clone()]));
    assert_eq!(names(&r), ["wrong_port"]);
    assert!(r.findings[0].steps.is_empty());
    a.log = vec!["Server listening on port 8080".into()];
    let r = examine(&server(vec![a]));
    assert_eq!(names(&r), ["app_not_answering"]);
    assert_eq!(
        r.findings[0].steps,
        [StepRequest::Restart { app: slug("blog") }]
    );
}

#[test]
fn errors_and_dead_containers_are_told_apart() {
    let mut a = healthy("blog");
    down(&mut a, Some(502));
    let r = examine(&server(vec![a.clone()]));
    assert_eq!(names(&r), ["app_errors"]);
    assert!(r.findings[0].detail.contains("HTTP 502"));

    a.container.as_mut().unwrap().state = "exited".into();
    assert_eq!(
        names(&examine(&server(vec![a.clone()]))),
        ["container_not_running"]
    );

    a.container.as_mut().unwrap().state = "missing".into();
    let r = examine(&server(vec![a]));
    assert_eq!(names(&r), ["container_missing"]);
    assert_eq!(
        r.findings[0].steps,
        [StepRequest::Redeploy { app: slug("blog") }]
    );
}

#[test]
fn failed_deploys_get_advice_for_their_error() {
    for (error, advice) in [
        ("the app did not answer on its port: timed out", "0.0.0.0"),
        ("source: git failed: not found", "repository"),
        (
            "repository: Keelhost cannot tell how to build this repository",
            "Settings tab",
        ),
        ("DNS: the token is not active", "Cloudflare"),
        ("the root helper is unavailable: x", "keelhost-helper"),
        ("something new", "deploy again"),
    ] {
        let mut a = healthy("blog");
        a.last = Some(DeploymentFacts {
            id: 8,
            state: "failed".into(),
            error: Some(error.into()),
            at: NOW,
        });
        let r = examine(&server(vec![a.clone()]));
        assert_eq!(names(&r), ["deploy_failed"], "{error}");
        assert_eq!(r.findings[0].severity, Severity::Warning);
        assert!(
            r.findings[0].advice.last().unwrap().contains(advice),
            "{error}"
        );
        a.live = None;
        a.probe = None;
        a.container = None;
        let r = examine(&server(vec![a]));
        assert_eq!(r.findings[0].severity, Severity::Critical);
    }
}

#[test]
fn busy_and_stopped_apps_are_left_alone() {
    let mut a = healthy("blog");
    down(&mut a, None);
    a.busy = true;
    let mut s = server(vec![a]);
    s.alerts = vec![alert("app_down", "blog", 60)];
    let r = examine(&s);
    assert_eq!(names(&r), ["job_running"]);
    assert!(r.unexplained.is_empty());
    s.apps[0].busy = false;
    s.apps[0].stopped = true;
    s.alerts.clear();
    assert!(examine(&s).findings.is_empty());
    s.focus = Some(slug("blog"));
    assert_eq!(names(&examine(&s)), ["app_stopped"]);
}

#[test]
fn the_server_itself() {
    let mut s = server(vec![healthy("blog")]);
    let host = s.host.as_mut().unwrap();
    host.disk_used = 96;
    host.mem_used = 4 * GIB;
    s.backup.last_error = Some("the bucket did not answer".into());
    let r = examine(&s);
    assert_eq!(names(&r), ["disk_full", "memory_high", "backup_failed"]);
    assert_eq!(r.findings[0].severity, Severity::Critical);
    s.host.as_mut().unwrap().at = NOW - 3600;
    s.backup = BackupFacts::default();
    assert_eq!(names(&examine(&s)), ["monitoring_stopped", "no_backups"]);
}

#[test]
fn domains_that_lead_nowhere_or_elsewhere() {
    let mut a = healthy("blog");
    let domain = |name: &str, to: Option<Vec<&str>>| DomainFacts {
        name: name.into(),
        addresses: to.map(|l| l.iter().map(|i| i.parse().unwrap()).collect()),
    };
    a.domains = vec![
        domain("gone.example.com", Some(vec![])),
        domain("proxied.example.com", Some(vec!["198.51.100.7"])),
        domain("right.example.com", Some(vec!["203.0.113.7"])),
        domain("unknown.example.com", None),
    ];
    let mut s = server(vec![a]);
    s.public_ips = vec!["203.0.113.7".parse().unwrap()];
    let r = examine(&s);
    assert_eq!(names(&r), ["domain_not_found", "domain_elsewhere"]);
    assert!(r.findings[0].steps.is_empty());
    s.manages_dns = true;
    assert_eq!(
        examine(&s).findings[0].steps,
        [StepRequest::ReapplyRoute { app: slug("blog") }]
    );
}

#[test]
fn volumes_dependencies_and_what_no_runbook_knows() {
    let mut a = healthy("blog");
    a.volume_pct = Some(91.0);
    a.database_volume_pct = Some(99.0);
    let mut s = server(vec![a, healthy("docs")]);
    s.alerts = vec![
        alert("volume_full", "blog", 60),
        alert("volume_full", "blog/database", 60),
        alert("database_down", "blog", 60),
        alert("cache_down", "blog", 60),
        alert("task_failed", "docs", 60),
        alert("something_new", "docs", 60),
    ];
    let r = examine(&s);
    assert_eq!(
        names(&r),
        [
            "volume_full",
            "database_down",
            "cache_down",
            "volume_full",
            "task_failed"
        ]
    );
    assert_eq!(r.unexplained, ["something_new on docs"]);
    s.focus = Some(slug("blog"));
    let r = examine(&s);
    assert_eq!(r.findings.len(), 4);
    assert!(r.unexplained.is_empty());
}
