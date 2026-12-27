use super::*;
use crate::source::lint;

const MAIN: &str = "// Package main serves.\npackage main\n\nfunc main() {}\n";

fn recipe_with(files: &[(&str, &str)], hints: &BuildHints) -> Result<Option<Recipe>, String> {
    let dir = tempfile::tempdir().unwrap();
    for (name, text) in files {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let found = detect(Tree::new(dir.path()), hints)?;
    if let Some(recipe) = &found {
        assert_eq!(lint::check(&recipe.dockerfile), Ok(()));
    }
    Ok(found)
}

fn hints(folder: &str) -> BuildHints {
    BuildHints {
        folder: folder.into(),
        ..BuildHints::default()
    }
}

fn recipe(files: &[(&str, &str)], folder: &str) -> Recipe {
    recipe_with(files, &hints(folder)).unwrap().unwrap()
}

/// The last word of the build step.
fn program(recipe: &Recipe) -> String {
    let mut lines = recipe.dockerfile.lines();
    let line = lines.find(|l| l.contains("/usr/local/bin/app")).unwrap();
    let words: Vec<String> = serde_json::from_str(line.strip_prefix("RUN ").unwrap()).unwrap();
    words.last().unwrap().clone()
}

#[test]
fn a_module_with_one_program() {
    let files = [
        ("go.mod", "module example.com/hello\n\ngo 1.22.1\n"),
        ("go.sum", "x"),
        ("main.go", MAIN),
        ("main_test.go", "package main\n// \":9999\"\n"),
    ];
    let r = recipe(&files, "");
    let lines: Vec<&str> = r.dockerfile.lines().collect();
    assert_eq!(lines[0], "FROM docker.io/library/golang:1.27-alpine");
    let at = |text: &str| lines.iter().position(|l| l.contains(text)).unwrap();
    assert!(at("net/http") < at("COPY deps/") && at("go mod download") < at("COPY app/"));
    assert!(at("COPY app/") < at("/usr/local/bin/app"));
    assert_eq!(lines.last(), Some(&r#"CMD ["app"]"#));
    assert_eq!(program(&r), "./");
    assert_eq!((r.port, r.folder.as_str()), (8080, ""));
    let deps: Vec<_> = r.files.keys().map(String::as_str).collect();
    assert_eq!(deps, ["deps/go.mod", "deps/go.sum"]);
}

#[test]
fn a_newer_version_and_a_c_compiler() {
    let first = |text: &str| {
        let r = recipe(&[("go.mod", text), ("main.go", MAIN)], "");
        r.dockerfile.lines().next().unwrap().to_owned()
    };
    let image = |tag: &str| format!("FROM docker.io/library/golang:{tag}");
    assert_eq!(first("module x\ngo 1.28\n"), image("1.28-alpine"));
    assert_eq!(
        first("module x\ngo 1.26\ntoolchain go1.29.3\n"),
        image("1.29-alpine")
    );
    for odd in ["go 1.99rc1", "go $X", "go 1.30\"\\nRUN id", "go"] {
        assert_eq!(first(&format!("module x\n{odd}\n")), image("1.27-alpine"));
    }
    let sqlite = "module x\nrequire github.com/mattn/go-sqlite3 v1.14.0\n";
    assert_eq!(first(sqlite), image("1.27"));
}

#[test]
fn which_program_is_built() {
    let module = ("go.mod", "module example.com/shop/v2\n");
    let r = recipe(&[module, ("cmd/worker/main.go", MAIN)], "");
    assert_eq!(program(&r), "./cmd/worker");
    let several = [
        module,
        ("cmd/worker/main.go", MAIN),
        ("cmd/migrate/main.go", MAIN),
        ("tools.go", "//go:build ignore\n\npackage main\n"),
    ];
    let e = recipe_with(&several, &hints("")).unwrap_err();
    assert!(e.contains("(found: cmd/migrate, cmd/worker)"), "{e}");
    // A folder of the module can be chosen, and the app still runs at its top.
    let r = recipe(&several, "cmd/worker");
    assert_eq!(program(&r), "./cmd/worker");
    assert_eq!(r.folder, "");
    let mut named = several.to_vec();
    named.push(("cmd/shop/main.go", MAIN));
    assert_eq!(program(&recipe(&named, "")), "./cmd/shop");
    let e = recipe_with(&[module, ("x.go", "package shop\n")], &hints("")).unwrap_err();
    assert!(e.contains("no main package"), "{e}");
    // A front end next to a module is not Go.
    let other = [module, ("web/package.json", "{}")];
    assert!(recipe_with(&other, &hints("web")).unwrap().is_none());
}

#[test]
fn modules_that_use_each_other() {
    let files = [
        ("api/go.mod", "module a\nreplace b => ../lib // ours\n"),
        ("api/main.go", MAIN),
        ("lib/go.mod", "module b\n"),
        ("lib/x.go", "package b\n"),
    ];
    let r = recipe(&files, "api");
    assert_eq!(r.folder, "");
    assert!(
        r.dockerfile
            .contains("WORKDIR /app/api\nRUN go mod download")
    );
    assert!(r.files.contains_key("deps/lib/go.mod") && r.files.contains_key("deps/api/go.mod"));
    let mut work = files.to_vec();
    work[0].1 = "module a\n";
    work.push(("go.work", "go 1.27\nuse ./api\nuse ./lib\n"));
    let r = recipe(&work, "api");
    assert!(r.files.contains_key("deps/go.work"));
    let vendored = [
        ("go.mod", "module x\n"),
        ("main.go", MAIN),
        ("vendor/modules.txt", ""),
    ];
    let r = recipe(&vendored, "");
    assert!(r.files.is_empty() && !r.dockerfile.contains("go mod download"));
}

#[test]
fn a_port_that_is_written_down() {
    let port = |text: &str| {
        let main = format!("package main\n{text}\n");
        recipe(&[("go.mod", "module x\n"), ("main.go", &main)], "").port
    };
    assert_eq!(port(r#"http.ListenAndServe(":3000", nil)"#), 3000);
    assert_eq!(port(r#"r.Run("0.0.0.0:4000")"#), 4000);
    assert_eq!(port(r#"p := os.Getenv("PORT"); x(":3000")"#), 8080);
    assert_eq!(port(r#"x(":3000"); y(":4000")"#), 8080);
    assert_eq!(port(r#"x(":https")"#), 8080);
}

#[test]
fn own_commands() {
    let files = [("go.mod", "module x\n"), ("main.go", MAIN)];
    let words = |w: &[&str]| w.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
    let mut own = BuildHints {
        build_command: words(&["make", "build"]),
        ..hints("")
    };
    assert!(
        recipe_with(&files, &own)
            .unwrap_err()
            .contains("start command")
    );
    own.start_command = words(&["./bin/shop", "serve"]);
    let r = recipe_with(&files, &own).unwrap().unwrap();
    assert!(r.dockerfile.contains(r#""make","build"]"#));
    assert!(r.dockerfile.ends_with("CMD [\"./bin/shop\",\"serve\"]\n"));
    let r = recipe_with(
        &files,
        &BuildHints {
            start_command: words(&["app", "serve", "-p", "9000"]),
            ..hints("")
        },
    );
    assert_eq!(r.unwrap().unwrap().port, 9000);
}
