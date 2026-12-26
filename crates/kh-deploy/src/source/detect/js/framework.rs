//! What a front-end framework makes of a project: a server or files.

use super::manifest::Manifest;
use crate::source::tree::{Tree, join};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Output {
    /// A server, started like this unless the project says otherwise.
    Server(&'static [&'static str]),
    /// Files in one of these folders. With `one_page`, the page itself
    /// handles addresses that are no file.
    Files {
        folders: &'static [&'static str],
        one_page: bool,
    },
    /// Nothing that runs here, and what to change.
    Nothing(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Framework {
    pub(crate) name: &'static str,
    pub(crate) output: Output,
    /// Builds it when the project has no `build` script.
    pub(crate) build: &'static [&'static str],
    /// The output folder its settings name.
    pub(crate) folder: Option<String>,
}

const NEXT: [&str; 4] = [
    "next.config.js",
    "next.config.mjs",
    "next.config.ts",
    "next.config.mts",
];
const VITE: [&str; 4] = [
    "vite.config.ts",
    "vite.config.js",
    "vite.config.mts",
    "vite.config.mjs",
];
const ASTRO: [&str; 3] = ["astro.config.mjs", "astro.config.ts", "astro.config.js"];
const REACT_ROUTER: [&str; 2] = ["react-router.config.ts", "react-router.config.js"];

const SVELTE_ADAPTER: &str = "this SvelteKit app has no adapter that makes a server; install \
     @sveltejs/adapter-node and use it in the SvelteKit settings, or @sveltejs/adapter-static for \
     a site without a server";
const TANSTACK_START: &str = "this TanStack Start app has no start script; add one to \
     package.json that runs the built server";

const fn files(folders: &'static [&'static str], one_page: bool) -> Output {
    Output::Files { folders, one_page }
}

impl Framework {
    /// The first framework in the project. Those that use another one of
    /// the list come before it.
    pub(crate) fn detect(tree: Tree<'_>, folder: &str, manifest: &Manifest) -> Option<Self> {
        let has = |package| manifest.has(package);
        let config = |names: &[&str]| settings(tree, folder, names);
        let found = |name, output, build| {
            Some(Self {
                name,
                output,
                build,
                folder: None,
            })
        };
        if has("next") {
            let export = says(&config(&NEXT), "output", "export");
            let output = match export {
                true => files(&["out"], false),
                false => Output::Server(&["next", "start"]),
            };
            return found("Next.js", output, &["next", "build"]);
        }
        if has("nuxt") {
            let build = manifest.script("build").unwrap_or_default();
            let output = match build.contains("generate") {
                true => files(&[".output/public", "dist"], false),
                false => Output::Server(&["node", ".output/server/index.mjs"]),
            };
            return found("Nuxt", output, &["nuxt", "build"]);
        }
        if has("@sveltejs/kit") {
            let output = if has("@sveltejs/adapter-node") {
                Output::Server(&["node", "build"])
            } else if has("@sveltejs/adapter-static") {
                files(&["build"], true)
            } else {
                Output::Nothing(SVELTE_ADAPTER)
            };
            return found("SvelteKit", output, &["vite", "build"]);
        }
        if has("astro") {
            let output = match has("@astrojs/node") {
                true => Output::Server(&["node", "./dist/server/entry.mjs"]),
                false => files(&["dist"], false),
            };
            let mut astro = found("Astro", output, &["astro", "build"])?;
            astro.folder = value(&config(&ASTRO), "outDir");
            return Some(astro);
        }
        if has("@react-router/dev") {
            let output = match says(&config(&REACT_ROUTER), "ssr", "false") {
                true => files(&["build/client"], true),
                false => Output::Server(&["react-router-serve", "./build/server/index.js"]),
            };
            return found("React Router", output, &["react-router", "build"]);
        }
        if has("@remix-run/dev") {
            let start = Output::Server(&["remix-serve", "./build/server/index.js"]);
            return found("Remix", start, &["remix", "vite:build"]);
        }
        if has("@tanstack/react-start") || has("@tanstack/solid-start") {
            let start = Output::Nothing(TANSTACK_START);
            return found("TanStack Start", start, &["vite", "build"]);
        }
        let (_, name, output, build) = SITES.iter().find(|(package, ..)| has(package))?;
        let mut site = found(name, output.clone(), build)?;
        if site.name == "Vite" {
            site.folder = value(&config(&VITE), "outDir");
        }
        Some(site)
    }
}

/// Frameworks and build tools that always make files, by their package.
const SITES: [(&str, &str, Output, &[&str]); 10] = [
    (
        "@angular/core",
        "Angular",
        files(&["dist/*/browser", "dist/*", "dist"], true),
        &["ng", "build"],
    ),
    (
        "@docusaurus/core",
        "Docusaurus",
        files(&["build"], false),
        &["docusaurus", "build"],
    ),
    (
        "vitepress",
        "VitePress",
        files(&["docs/.vitepress/dist", ".vitepress/dist"], false),
        &["vitepress", "build"],
    ),
    (
        "gatsby",
        "Gatsby",
        files(&["public"], false),
        &["gatsby", "build"],
    ),
    (
        "@11ty/eleventy",
        "Eleventy",
        files(&["_site"], false),
        &["eleventy"],
    ),
    (
        "react-scripts",
        "Create React App",
        files(&["build"], true),
        &["react-scripts", "build"],
    ),
    (
        "@vue/cli-service",
        "Vue CLI",
        files(&["dist"], true),
        &["vue-cli-service", "build"],
    ),
    (
        "@rsbuild/core",
        "Rsbuild",
        files(&["dist"], true),
        &["rsbuild", "build"],
    ),
    (
        "parcel",
        "Parcel",
        files(&["dist"], true),
        &["parcel", "build"],
    ),
    ("vite", "Vite", files(&["dist"], true), &["vite", "build"]),
];

/// The first of these settings files, without spaces and with one kind of
/// quote. They are programs; only a plain `key: 'value'` is understood.
fn settings(tree: Tree<'_>, folder: &str, names: &[&str]) -> String {
    let text = names.iter().find_map(|n| tree.small(&join(folder, n)));
    text.unwrap_or_default()
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .flat_map(str::chars)
        .filter(|c| !c.is_whitespace())
        .map(|c| if matches!(c, '"' | '`') { '\'' } else { c })
        .collect()
}

/// What follows `key:` where `key` is a whole word.
fn after<'a>(settings: &'a str, key: &str) -> Option<&'a str> {
    settings.match_indices(key).find_map(|(at, _)| {
        let before = settings[..at].chars().next_back();
        let whole = before.is_none_or(|c| !c.is_alphanumeric() && c != '_');
        settings[at + key.len()..]
            .strip_prefix(':')
            .filter(|_| whole)
    })
}

fn says(settings: &str, key: &str, value: &str) -> bool {
    after(settings, key).is_some_and(|rest| {
        rest.trim_start_matches('\'')
            .strip_prefix(value)
            .is_some_and(|end| !end.starts_with(char::is_alphanumeric))
    })
}

/// A folder below the app that the settings name.
fn value(settings: &str, key: &str) -> Option<String> {
    let (folder, _) = after(settings, key)?.strip_prefix('\'')?.split_once('\'')?;
    let folder = folder.trim_start_matches("./").trim_end_matches('/');
    kh_core::source::check_repo_path(folder)
        .is_ok()
        .then(|| folder.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Map, Value, json};

    fn detect(packages: &[&str], files: &[(&str, &str)]) -> Option<Framework> {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in files {
            std::fs::write(dir.path().join(name), text).unwrap();
        }
        let packages: Map<String, Value> = packages
            .iter()
            .map(|p| ((*p).to_owned(), json!("*")))
            .collect();
        let manifest = Manifest::of(json!({ "dependencies": packages }));
        Framework::detect(Tree::new(dir.path()), "", &manifest)
    }

    #[test]
    fn the_outer_framework_wins() {
        for (packages, name) in [
            (&["vite", "@sveltejs/kit"][..], "SvelteKit"),
            (&["vite", "react", "@react-router/dev"], "React Router"),
            (&["vite", "vitepress"], "VitePress"),
            (&["react", "vite"], "Vite"),
            (&["react", "next"], "Next.js"),
        ] {
            assert_eq!(detect(packages, &[]).unwrap().name, name);
        }
        assert_eq!(detect(&["express", "react"], &[]), None);
    }

    #[test]
    fn settings_turn_a_server_into_files() {
        let next = |text| {
            detect(&["next"], &[("next.config.ts", text)])
                .unwrap()
                .output
        };
        let server = Output::Server(&["next", "start"]);
        assert_eq!(
            next("export default {\n  output: \"export\",\n}"),
            files(&["out"], false)
        );
        assert_eq!(next("export default { output: 'standalone' }"), server);
        assert_eq!(next("// output: 'export'\nexport default {}"), server);
        assert_eq!(next("export default { myoutput: 'export' }"), server);
        let rr = |text| {
            let files = [("react-router.config.ts", text)];
            detect(&["@react-router/dev"], &files).unwrap().output
        };
        assert_eq!(
            rr("export default { ssr: false }"),
            files(&["build/client"], true)
        );
        assert!(matches!(
            rr("export default { ssr: true }"),
            Output::Server(_)
        ));
    }

    #[test]
    fn output_folders_are_checked() {
        let vite = |text| {
            detect(&["vite"], &[("vite.config.js", text)])
                .unwrap()
                .folder
        };
        assert_eq!(
            vite("build: { outDir: './web/out/' }").as_deref(),
            Some("web/out")
        );
        for bad in [
            "outDir: '../dist'",
            "outDir: path.join('x')",
            "outDir: '$(id)'",
            "outDir: '/etc'",
            "",
        ] {
            assert_eq!(vite(bad), None, "{bad}");
        }
    }
}
