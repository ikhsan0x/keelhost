use super::*;

#[test]
fn requirement_lists_are_followed() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("requirements")).unwrap();
    let files = |main: &str| {
        std::fs::write(dir.path().join("requirements.txt"), main).unwrap();
        requirement_files(Tree::new(dir.path()), "")
    };
    let prod = "-c ../constraints.txt\n-r base.txt\n-r prod.txt\n";
    std::fs::write(dir.path().join("requirements/prod.txt"), prod).unwrap();
    assert_eq!(
        files("--requirement=requirements/prod.txt\nflask # x\n").unwrap(),
        [
            "constraints.txt",
            "requirements.txt",
            "requirements/base.txt",
            "requirements/prod.txt"
        ]
    );
    assert_eq!(files("flask\n").unwrap(), ["requirements.txt"]);
    for local in [
        "-e .",
        "./lib",
        "lib @ file:///app/lib",
        "-r ../../x.txt",
        "-r /etc/passwd",
        "-r https://example.com/x.txt",
    ] {
        assert_eq!(files(local), None, "{local}");
    }
}

#[test]
fn names_of_packages() {
    for (line, want) in [
        ("psycopg>=3.1", "psycopg"),
        ("  \"psycopg >=3\",", "psycopg"),
        ("psycopg = \"^3\"", "psycopg"),
        ("psycopg[binary]==3", "psycopg[binary"),
        ("psycopg2-binary", "psycopg2-binary"),
        ("Opencv_Python", "opencv-python"),
        ("", ""),
    ] {
        assert_eq!(package(line), want, "{line}");
    }
}
