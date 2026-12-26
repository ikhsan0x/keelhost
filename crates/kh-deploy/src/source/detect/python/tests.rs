use super::*;
use crate::source::lint;

const FASTAPI: (&str, &str) = ("main.py", "app = FastAPI()\n");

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
        assert!(!recipe.dockerfile.contains("\n\n"));
    }
    Ok(found)
}

fn hints(folder: &str) -> BuildHints {
    BuildHints {
        folder: folder.into(),
        ..BuildHints::default()
    }
}

fn recipe(files: &[(&str, &str)]) -> Recipe {
    recipe_with(files, &hints("")).unwrap().unwrap()
}

#[test]
fn a_fastapi_app_with_requirements() {
    let r = recipe(&[FASTAPI, ("requirements.txt", "fastapi\n")]);
    let lines: Vec<&str> = r.dockerfile.lines().collect();
    assert_eq!(lines[0], "FROM docker.io/library/python:3.13-slim");
    let at = |text: &str| lines.iter().position(|l| l.contains(text)).unwrap();
    assert!(at("COPY deps/") < at("pip install --no-cache-dir -r requirements.txt"));
    assert!(at("-r requirements.txt") < at("COPY app/") && at("COPY app/") < at("uvicorn"));
    assert!(at("ENV PYTHONPATH=/app") < at("USER 1000:1000"));
    let cmd = lines.last().unwrap().strip_prefix("CMD ").unwrap();
    let words: Vec<String> = serde_json::from_str(cmd).unwrap();
    assert_eq!(words.last().unwrap(), "main:app");
    assert_eq!(
        (r.port, r.notes[0].as_str()),
        (8000, "found FastAPI with Python 3.13, pip")
    );
    assert!(r.notes[1].starts_with("it starts with `uvicorn main:app` and"));
    assert_eq!(
        r.files.keys().collect::<Vec<_>>(),
        ["deps/requirements.txt"]
    );
}

#[test]
fn the_lock_file_names_the_tool() {
    let install = |file: &str| {
        let r = recipe(&[FASTAPI, ("pyproject.toml", "[project]\n"), (file, "")]);
        let line = r
            .dockerfile
            .lines()
            .find(|l| l.starts_with("RUN ("))
            .unwrap();
        assert!(r.files.contains_key("deps/pyproject.toml") || file == "requirements.txt");
        line.split(" || ").next().unwrap()[5..].to_owned()
    };
    assert!(install("uv.lock").starts_with("uv sync --frozen --no-dev"));
    assert!(install("poetry.lock").starts_with("poetry install --only main"));
    assert!(install("pdm.lock").starts_with("pdm sync --prod"));
    assert!(install("requirements.txt").starts_with("pip install"));
    assert_eq!(install("README.md"), "uv pip install -r pyproject.toml");
    let r = recipe(&[FASTAPI, ("Pipfile", "[packages]\n"), ("Pipfile.lock", "{}")]);
    assert!(r.dockerfile.contains("RUN (pipenv sync ||"));
}

#[test]
fn a_member_of_a_uv_workspace() {
    let files = [
        (
            "pyproject.toml",
            "[tool.uv.workspace]\nmembers = [\"apps/*\"]\n",
        ),
        ("uv.lock", ""),
        ("apps/api/pyproject.toml", "[project]\nname = \"api\"\n"),
        ("apps/api/main.py", FASTAPI.1),
        ("apps/lib/pyproject.toml", "[project]\nname = \"lib\"\n"),
    ];
    let r = recipe_with(&files, &hints("apps/api")).unwrap().unwrap();
    assert_eq!(r.folder, "");
    assert!(r.files.contains_key("deps/apps/lib/pyproject.toml"));
    assert!(
        r.dockerfile.contains(
            "WORKDIR /app/apps/api\nRUN (uv sync --frozen --no-dev --no-install-workspace"
        )
    );
    assert!(r.dockerfile.contains("RUN (uv sync --frozen --no-dev ||"));
    assert!(r.dockerfile.contains("ENV PYTHONPATH=/app/apps/api\n"));
}

#[test]
fn versions() {
    let of = |name: &str, text: &str| {
        let r = recipe(&[FASTAPI, ("requirements.txt", ""), (name, text)]);
        let image = r.dockerfile.lines().next().unwrap().to_owned();
        let tag = image.rsplit(':').next().unwrap().replace("-slim", "");
        (
            tag,
            r.notes.iter().any(|n| n.contains("does not understand")),
        )
    };
    for (name, text, want) in [
        (".python-version", "3.12\n", "3.12"),
        ("runtime.txt", "python-3.11.9", "3.11.9"),
        (".tool-versions", "python 3.12.1", "3.12.1"),
        (
            "pyproject.toml",
            "[project]\nrequires-python = \">=3.14\"\n",
            "3.14",
        ),
        (
            "pyproject.toml",
            "[tool.poetry.dependencies]\npython = \"~3.10\"\n",
            "3.10",
        ),
        ("Pipfile", "[requires]\npython_version = \"3.12\"\n", "3.12"),
    ] {
        assert_eq!(of(name, text), (want.to_owned(), false), "{name}");
    }
    for odd in ["pypy3.10", "2.7", "3.13\"\\nRUN id", "$X"] {
        assert_eq!(
            of(".python-version", odd),
            ("3.13".to_owned(), true),
            "{odd}"
        );
    }
}

#[test]
fn local_packages_and_libraries() {
    let r = recipe(&[FASTAPI, ("requirements.txt", "-e ./lib\npsycopg==3.2\n")]);
    assert!(r.files.is_empty() && !r.dockerfile.contains("COPY deps/"));
    let project = "[project]\n[tool.uv.sources]\nlib = { path = \"lib\" }\n";
    let r = recipe(&[FASTAPI, ("pyproject.toml", project), ("uv.lock", "")]);
    assert!(!r.dockerfile.contains("COPY deps/"));
    let r = recipe(&[FASTAPI, ("requirements.txt", "psycopg==3.2\n")]);
    assert!(r.dockerfile.contains("libpq5"));
    let r = recipe(&[FASTAPI, ("requirements.txt", "psycopg[binary]\n")]);
    assert!(!r.dockerfile.contains("libpq5"));
}

#[test]
fn projects_of_another_kind() {
    let none = |files: &[(&str, &str)]| recipe_with(files, &hints("")).unwrap().is_none();
    assert!(none(&[("README.md", "")]));
    // Python only helps here.
    assert!(none(&[("package.json", "{}"), ("main.py", "")]));
    assert!(none(&[("package.json", "{}"), ("requirements.txt", "x\n")]));
    let helper = ("main.py", "print()\n");
    let list = ("requirements.txt", "x\n");
    assert!(none(&[("package.json", "{}"), list, helper]));
    let both = [("package.json", "{}"), list, FASTAPI];
    assert!(!none(&both));
    let e = recipe_with(&[("requirements.txt", "x\n")], &hints("")).unwrap_err();
    assert!(e.contains("Procfile"), "{e}");
    assert!(!none(&[("app.py", "print()\n")]));
}

#[test]
fn own_commands() {
    let words = |w: &[&str]| w.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
    let own = BuildHints {
        build_command: words(&["python", "make.py"]),
        start_command: words(&["python", "-m", "shop"]),
        ..hints("")
    };
    let r = recipe_with(&[("requirements.txt", "")], &own)
        .unwrap()
        .unwrap();
    assert!(r.dockerfile.contains(r#""python","make.py"]"#));
    assert!(r.dockerfile.ends_with("CMD [\"python\",\"-m\",\"shop\"]\n"));
}
