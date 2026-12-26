//! The WordPress template against a real daemon: built from the context the
//! panel writes, run with the hardening of any app, set up on its first
//! start, and asked for pages the way Caddy would.

use kh_deploy::template::{DOCKERFILE, package};
use kh_protocol::{
    DatabaseEngine, DbPassword, EnsureVolume, MountPath, RunDatabase, RunTask, TaskCommand,
    VolumeKind,
};

use super::database::{Database, clean_up, pulled};
use super::*;

const PORT: u16 = 29873;
const HOST: &str = "blog.example.com";
const LOGIN: &str = r#"pa ss"w'0rd$x!"#;

/// Asks like Caddy, for a page over HTTPS. Returns status line and body.
fn page(path: &str) -> (String, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", PORT)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    let request = format!(
        "GET {path} HTTP/1.0\r\nHost: {HOST}\r\nX-Forwarded-Proto: https\r\n\
         X-Forwarded-For: 203.0.113.9\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).unwrap();
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).unwrap();
    let answer = String::from_utf8_lossy(&answer).into_owned();
    let (head, body) = answer.split_once("\r\n\r\n").unwrap();
    let status = head.lines().next().unwrap().to_owned();
    (status, body.to_owned())
}

fn var(name: &str, value: &str) -> EnvVar {
    EnvVar {
        name: EnvName::parse(name).unwrap(),
        value: EnvValue::parse(value).unwrap(),
    }
}

#[test]
#[ignore = "needs root, loop devices, mkfs.ext4 and a Docker daemon that can pull wordpress and mariadb; \
            set KEELHOST_TEST_DOCKER and KEELHOST_TEST_VOLUMES=1 and pass --ignored"]
fn a_wordpress_site_sets_itself_up_against_real_docker() {
    let env = VolumeHost::start();
    let h = &env.h;
    let app = AppName::parse(&format!("w{}", std::process::id())).unwrap();
    let app_ref = || AppRef { app: app.clone() };
    ok(h, Operation::DockerEnsureNetwork(app_ref()));
    for kind in [VolumeKind::App, VolumeKind::Database] {
        let ensure = EnsureVolume {
            app: app.clone(),
            kind,
            size_mib: 512,
        };
        ok(h, Operation::VolumeEnsure(ensure));
    }
    let password = "0123456789abcdef".repeat(2);
    let db = Database {
        h,
        run: RunDatabase {
            app: app.clone(),
            engine: DatabaseEngine::Mariadb,
            image: pulled(h, DatabaseEngine::Mariadb.image()),
            password: DbPassword::parse(&password).unwrap(),
            memory_mib: 256,
        },
    };
    db.start();

    let dir = tempfile::tempdir().unwrap();
    let tar = dir.path().join("1.tar");
    package(kh_core::Template::Wordpress, &tar).unwrap();
    h.write_context(app.as_str(), 1, &std::fs::read(&tar).unwrap());
    let build = BuildImage {
        app: app.clone(),
        build: 1,
        dockerfile: ContextPath::parse(DOCKERFILE).unwrap(),
        limits: BuildLimits {
            memory_mib: 1024,
            cpu_millis: 1000,
        },
    };
    let OkDetail::ImageBuilt { image, .. } = ok(h, Operation::DockerBuildImage(build)) else {
        panic!("expected ImageBuilt");
    };

    let database = [
        var("WORDPRESS_DB_HOST", "db:3306"),
        var("WORDPRESS_DB_USER", "app"),
        var("WORDPRESS_DB_PASSWORD", &password),
        var("WORDPRESS_DB_NAME", "app"),
    ];
    let mut run = run_app(app.as_str(), image, 8080, PORT);
    run.limits = Limits {
        memory_mib: 512,
        cpu_millis: 1000,
        pids: 256,
    };
    run.volume = Some(MountPath::parse("/var/www/html").unwrap());
    run.env = database.to_vec();
    run.env.extend([
        var("KEELHOST_SITE_URL", &format!("https://{HOST}")),
        var("KEELHOST_SITE_TITLE", "Budi's \"Blög\""),
        var("KEELHOST_ADMIN_USER", "budi"),
        var("KEELHOST_ADMIN_EMAIL", "budi@example.com"),
        var("KEELHOST_ADMIN_PASSWORD", LOGIN),
    ]);
    ok(h, Operation::DockerRunApp(run.clone()));
    let first = http_status(PORT, Duration::from_secs(90));
    first.expect("the site did not answer");

    let (status, body) = page("/");
    assert!(status.contains(" 200 "), "{status}");
    assert!(body.contains("Blög"), "{body}");
    assert!(page("/wp-login.php").0.contains(" 200 "));
    // Nobody can set the site up again or read what is not for visitors.
    for path in [
        "/wp-admin/install.php",
        "//wp-admin/./install.php/x",
        "/wp-admin/setup-config.php",
        "/wp-config.php",
        "/.htaccess",
        "/server-status",
    ] {
        assert!(page(path).0.contains(" 403 "), "{path}");
    }
    let files = env.volumes.dir.join("mnt").join(app.as_str()).join("data");
    let uploads = files.join("wp-content/uploads");
    std::fs::create_dir_all(&uploads).unwrap();
    for name in ["a.php", "a.PHP", "a.php.jpg", "a.phtml"] {
        std::fs::write(uploads.join(name), "<?php echo 6*7;").unwrap();
        let (status, body) = page(&format!("/wp-content/uploads/{name}"));
        assert!(status.contains(" 403 ") && !body.contains("42"), "{name}");
    }

    // The second start has no set-up values any more, and needs none. The
    // password works, a loopback request comes back, plugins can be written.
    run.deployment = 2;
    run.host_port = PORT + 1;
    run.env = database.to_vec();
    ok(h, Operation::DockerRunApp(run.clone()));
    let second = http_status(PORT + 1, Duration::from_secs(60));
    let second = second.expect("no answer without set-up values");
    assert!(second.contains(" 200 "), "{second}");
    let check = format!(
        "require 'wp-load.php'; require ABSPATH.'wp-admin/includes/file.php'; \
         echo is_wp_error(wp_authenticate('budi', wp_slash(base64_decode('{}')))) ? 'no' : 'yes', \
         ' ', get_filesystem_method(), ' ', home_url(), ' ', (int) DISABLE_WP_CRON, ' ', \
         wp_remote_retrieve_response_code(wp_remote_get(home_url('/hello-world')));",
        base64(LOGIN)
    );
    let command = ["php", "-r", &check].map(str::to_owned).to_vec();
    let container = format!("kh-app-{}-d2", app.as_str());
    let said = super::database::docker(&["exec", &container, "php", "-r", &check], b"");
    assert_eq!(said, format!("yes direct https://{HOST} 1 200"));
    // A schedule of the app runs with the same files and database.
    let task = RunTask {
        app: app.clone(),
        schedule: 1,
        image: run.image.clone(),
        command: TaskCommand::parse(command).unwrap(),
        timeout_secs: 60,
        limits: run.limits,
        env: run.env.clone(),
        volume: run.volume.clone(),
    };
    let OkDetail::TaskFinished { lines, .. } = ok(h, Operation::DockerRunTask(task)) else {
        panic!("expected TaskFinished");
    };
    assert!(
        lines.iter().any(|l| l.text.starts_with("yes direct ")),
        "{lines:?}"
    );

    for deployment in [1, 2] {
        let target = AppDeployment {
            app: app.clone(),
            deployment,
        };
        ok(h, Operation::DockerRemoveAppContainer(target));
    }
    ok(h, Operation::DatabaseRemove(app_ref()));
    clean_up(&env, &app, &["", ".db"]);
}

fn base64(raw: &str) -> String {
    const SET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    raw.as_bytes()
        .chunks(3)
        .flat_map(|c| {
            let n = (0..3).fold(0u32, |n, i| n << 8 | u32::from(*c.get(i).unwrap_or(&0)));
            (0..4).map(move |i| {
                if i > c.len() {
                    '='
                } else {
                    char::from(SET[(n >> (18 - 6 * i) & 63) as usize])
                }
            })
        })
        .collect()
}
