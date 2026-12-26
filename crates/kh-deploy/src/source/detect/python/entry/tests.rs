use super::*;

fn found(files: &[(&str, &str)]) -> Option<Entry> {
    let dir = tempfile::tempdir().unwrap();
    for (name, text) in files {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    find(Tree::new(dir.path()), "")
}

fn run(files: &[(&str, &str)]) -> Run {
    found(files).unwrap().run
}

#[test]
fn an_app_is_found_where_it_is_made() {
    let uvicorn = |target: &str| Run::Uvicorn(target.into(), false);
    let gunicorn = |target: &str| Run::Gunicorn(target.into());
    let fast = "from fastapi import FastAPI\n\napp = FastAPI(title=\"x\")\n";
    let flask = "import flask\nserver = flask.Flask(__name__)\n";
    assert_eq!(run(&[("main.py", fast)]), uvicorn("main:app"));
    assert_eq!(run(&[("app/main.py", fast)]), uvicorn("app.main:app"));
    assert_eq!(run(&[("app.py", flask)]), gunicorn("app:server"));
    let typed = "api: FastAPI = FastAPI(\n    title='x',\n)\n";
    assert_eq!(run(&[("src/shop/api.py", typed)]), uvicorn("shop.api:api"));
    let package = [("src/__init__.py", ""), ("src/main.py", fast)];
    assert_eq!(run(&package), uvicorn("src.main:app"));
    // The nearest to the top, by the usual names, and never a test.
    let several = [
        ("tests/main.py", fast),
        ("test_app.py", flask),
        ("other.py", flask),
        ("main.py", fast),
        ("app/main.py", flask),
    ];
    assert_eq!(run(&several), uvicorn("main:app"));
}

#[test]
fn functions_that_make_an_app() {
    let factory = "def create_app(config=None):\n    app = Flask(__name__)\n    return app\n";
    assert_eq!(
        run(&[("shop/__init__.py", factory)]),
        Run::Gunicorn("shop:create_app()".into())
    );
    let used = [
        ("shop/__init__.py", factory),
        (
            "wsgi.py",
            "from shop import create_app\napp = create_app()\n",
        ),
    ];
    assert_eq!(run(&used), Run::Gunicorn("wsgi:app".into()));
    let fast = "def create_app() -> FastAPI:\n    app = FastAPI()\n    return app\n";
    let entry = found(&[("main.py", fast)]).unwrap();
    assert_eq!(entry.run, Run::Uvicorn("main:create_app".into(), true));
    assert_eq!(entry.start().words()[4..], ["--factory", "main:create_app"]);
    // It needs something nobody can give it here.
    let asks = "def create_app(settings):\n    app = Flask(__name__)\n";
    assert_eq!(run(&[("main.py", asks)]), Run::File("main.py".into()));
}

#[test]
fn django_projects() {
    let manage = "os.environ.setdefault('DJANGO_SETTINGS_MODULE', 'shop.settings')\n";
    let mut files = vec![
        ("manage.py", manage),
        ("shop/wsgi.py", ""),
        ("shop/asgi.py", ""),
        ("shop/settings.py", "STATIC_ROOT = BASE_DIR / 'static'\n"),
    ];
    let entry = found(&files).unwrap();
    assert_eq!(entry.run, Run::Gunicorn("shop.wsgi:application".into()));
    assert!(entry.collects_static && entry.note.is_some());
    files[3].1 = "ASGI_APPLICATION = 'shop.asgi.application'\n";
    let entry = found(&files).unwrap();
    assert_eq!(
        entry.run,
        Run::Uvicorn("shop.asgi:application".into(), false)
    );
    assert!(!entry.collects_static);
    let odd = "os.environ.setdefault('DJANGO_SETTINGS_MODULE', 'x y.settings')\n";
    assert!(found(&[("manage.py", odd)]).is_none());
}

#[test]
fn a_procfile_comes_first() {
    let files = [
        (
            "Procfile",
            "release: ./migrate\nweb: gunicorn -b 0.0.0.0:$PORT x:app\n",
        ),
        ("main.py", "app = FastAPI()\n"),
    ];
    let entry = found(&files).unwrap();
    assert_eq!(entry.start().shown(), "gunicorn -b 0.0.0.0:$PORT x:app");
    assert!(entry.note.unwrap().contains("release"));
    let other = [("Procfile", "worker: x\n"), files[1]];
    assert_eq!(run(&other), Run::Uvicorn("main:app".into(), false));
}

#[test]
fn programs_that_serve_themselves() {
    let text = "import http.server\nserver(host='', port = 5000)\n";
    let entry = found(&[("server.py", text)]).unwrap();
    assert_eq!(
        (entry.run, entry.port),
        (Run::File("server.py".into()), Some(5000))
    );
    let text = "run(port=int(os.environ['PORT']), other_port=1)\n";
    assert_eq!(found(&[("main.py", text)]).unwrap().port, None);
    let text = "import streamlit as st\nst.title('x')\n";
    assert_eq!(run(&[("home.py", text)]), Run::Streamlit("home.py".into()));
    assert!(found(&[("lib.py", "x = 1\n")]).is_none());
    assert!(found(&[("odd name/main.py", "app = FastAPI()\n")]).is_none());
}
