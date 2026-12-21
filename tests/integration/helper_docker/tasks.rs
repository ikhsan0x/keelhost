//! Scheduled tasks against a real daemon. The image holds only `/probe`,
//! which acts by its first argument.

use kh_protocol::{MountPath, RunTask, TaskCommand};

use super::*;

/// Added to the probe: `task` greets, reads the volume, tries what must not
/// work and ends with 3; `hang` never ends; `hog` eats memory.
pub(crate) const TASK_C: &str = r#"
#include <stdlib.h>
static int task(int argc, char **argv) {
    if (!strcmp(argv[1], "hang")) for (;;) pause();
    if (!strcmp(argv[1], "hog")) for (;;) {
        char *p = malloc(1 << 20);
        if (!p) return 9;
        memset(p, 1, 1 << 20);
    }
    if (strcmp(argv[1], "task")) return 0;
    char text[64] = "";
    int fd = open("/data/hello", O_RDONLY);
    if (fd >= 0) { ssize_t n = read(fd, text, sizeof text - 1); (void)n; close(fd); }
    printf("greeting %s args %d [%s] volume %s", getenv("GREETING"), argc, argv[2], text);
    printf("uid0 %d rootfs %d\n", getuid() == 0, open("/new", O_WRONLY | O_CREAT, 0644) >= 0);
    fflush(stdout);
    fprintf(stderr, "bye\n");
    put("/data/from-task", "1");
    return 3;
}
"#;

fn run(h: &Harness, app: &RunApp, schedule: u64, command: &[&str], timeout_secs: u32) -> Outcome {
    let task = RunTask {
        app: app.app.clone(),
        schedule,
        image: app.image.clone(),
        command: TaskCommand::parse(command.iter().map(|a| (*a).to_owned()).collect()).unwrap(),
        timeout_secs,
        limits: app.limits,
        // Long enough to be redacted.
        env: vec![EnvVar {
            name: EnvName::parse("GREETING").unwrap(),
            value: EnvValue::parse("hello-from-env").unwrap(),
        }],
        volume: Some(MountPath::parse("/data").unwrap()),
    };
    let request = Request::new(3, Operation::DockerRunTask(task));
    h.call_with_timeout(&request, Duration::from_secs(90))
        .unwrap()
        .outcome
}

/// `(exit code, timed out, out of memory, output)` of a task that ran.
fn ended(outcome: Outcome) -> (i32, bool, bool, Vec<String>) {
    match outcome {
        Outcome::Ok(OkDetail::TaskFinished {
            exit_code,
            timed_out,
            oom_killed,
            lines,
            ..
        }) => (
            exit_code,
            timed_out,
            oom_killed,
            lines.into_iter().map(|l| l.text).collect(),
        ),
        other => panic!("expected TaskFinished, got {other:?}"),
    }
}

/// Runs tasks next to the live app, from its image and on its volume.
pub(crate) fn tasks_run_beside_the_app(h: &Harness, app: &RunApp, data: &std::path::Path) {
    let (exit, timed_out, oom, lines) = ended(run(h, app, 1, &["/probe", "task", "a $HOME b"], 30));
    assert_eq!((exit, timed_out, oom), (3, false, false), "{lines:?}");
    for want in [
        "greeting [GREETING] args 3 [a $HOME b] volume kept",
        "uid0 1 rootfs 0",
        "bye",
    ] {
        assert!(lines.iter().any(|l| l == want), "{want}: {lines:?}");
    }
    assert!(data.join("from-task").exists());
    std::fs::remove_file(data.join("from-task")).unwrap();

    // Two at once, but not the same one twice; both are stopped in time.
    let began = Instant::now();
    std::thread::scope(|s| {
        let hang = |n| s.spawn(move || run(h, app, n, &["/probe", "hang"], 10));
        let (a, b) = (hang(1), hang(2));
        std::thread::sleep(Duration::from_secs(4));
        for n in [1, 3] {
            let refused = run(h, app, n, &["/probe", "task", "x"], 10);
            assert!(
                matches!(
                    &refused,
                    Outcome::Err {
                        code: ErrorCode::Conflict,
                        ..
                    }
                ),
                "{n}: {refused:?}"
            );
        }
        for t in [a, b] {
            let (_, timed_out, _, _) = ended(t.join().unwrap());
            assert!(timed_out);
        }
    });
    assert!(began.elapsed() < Duration::from_secs(60));

    let (exit, _, oom, _) = ended(run(h, app, 1, &["/probe", "hog"], 60));
    assert_eq!((exit, oom), (137, true));

    // A program that is not in the image: the init process says so.
    let (exit, _, _, lines) = ended(run(h, app, 1, &["/no-such-program"], 10));
    assert_eq!(exit, 127);
    assert!(lines[0].contains("/no-such-program"), "{lines:?}");

    let left = std::process::Command::new("docker")
        .args([
            "-H",
            &format!("unix://{}", std::env::var("KEELHOST_TEST_DOCKER").unwrap()),
        ])
        .args(["ps", "-aq", "--filter", "label=keelhost.schedule"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&left.stdout), "", "a task was left");
}
