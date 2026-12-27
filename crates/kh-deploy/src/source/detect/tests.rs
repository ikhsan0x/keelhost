use super::*;

const CADDY: &str = "docker.io/library/caddy:2-alpine";

fn look(files: &[(&str, &str)], hints: &BuildHints) -> Result<Found, String> {
    let dir = tempfile::tempdir().unwrap();
    for (name, text) in files {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    detect(Tree::new(dir.path()), hints, CADDY)
}

fn folder(name: &str) -> BuildHints {
    BuildHints {
        folder: name.into(),
        ..BuildHints::default()
    }
}

const EXPRESS: &str = r#"{"scripts": {"start": "node ."}}"#;

#[test]
fn a_dockerfile_comes_first() {
    let files = [
        ("Dockerfile", "FROM node:24\nEXPOSE 4000\n"),
        ("package.json", EXPRESS),
        ("api/Dockerfile", "FROM scratch\n"),
        ("bad/Dockerfile", "FROM scratch\nADD http://10.0.0.1/ /\n"),
    ];
    let port = |hints: &BuildHints| match look(&files, hints) {
        Ok(Found::Dockerfile { port, .. }) => port,
        other => panic!("{other:?}"),
    };
    assert_eq!(port(&BuildHints::default()), 4000);
    assert_eq!(port(&folder("api")), 8080);
    let own = BuildHints {
        port: Some(5000),
        ..folder("api")
    };
    assert_eq!(port(&own), 5000);
    assert!(look(&files, &folder("bad")).unwrap_err().contains("URL"));
}

#[test]
fn plain_pages_are_served() {
    let files = [("index.html", "hi"), ("docs/index.html", "hi")];
    for hints in [BuildHints::default(), folder("docs")] {
        assert!(matches!(
            look(&files, &hints),
            Ok(Found::Files { port: 8080, .. })
        ));
    }
}

#[test]
fn what_cannot_be_built_is_explained() {
    let e = look(&[("Gemfile", "")], &BuildHints::default()).unwrap_err();
    assert!(
        e.contains("Ruby project") && e.contains("Dockerfile"),
        "{e}"
    );
    let files = [
        ("README.md", ""),
        ("server/package.json", EXPRESS),
        ("apps/web/package.json", EXPRESS),
        ("node_modules/x/package.json", "{}"),
        ("odd name/package.json", "{}"),
    ];
    let e = look(&files, &BuildHints::default()).unwrap_err();
    assert!(e.contains("(found: apps/web, server)"), "{e}");
    let e = look(&files, &folder("nope")).unwrap_err();
    assert!(e.contains("no folder nope"), "{e}");
    let e = look(&[("README.md", "")], &BuildHints::default()).unwrap_err();
    assert!(e.contains("add a Dockerfile"), "{e}");
    assert!(look(&files, &folder("../x")).is_err());
}
