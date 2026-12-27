//! Writes down how a project is built: its Dockerfile, and the files its
//! dependencies are installed from.

use std::collections::BTreeMap;

use kh_core::source::BuildHints;

use super::manifest::Manifest;
use super::{Project, Serve, Step, manager};
use crate::source::detect::dockerfile::{BUILD, Dockerfile};
use crate::source::detect::{CADDYFILE, DEPS, Recipe};
use crate::source::tree::{Tree, join};

/// Most apps that ignore `PORT` listen here.
const PORT: u16 = 3000;
const FILES_PORT: u16 = kh_core::Source::STATIC_SITE_PORT;

/// Largest lock file that is taken along.
const MAX_LOCK_BYTES: u64 = 64 * 1024 * 1024;

/// Settings of the tools a build runs. Their caches are in `/tmp`, the only
/// place an app can write to when it runs.
const TOOL_SETTINGS: &str = "ENV npm_config_cache=/tmp/.npm npm_config_update_notifier=false \
     npm_config_fund=false npm_config_audit=false BUN_INSTALL_CACHE_DIR=/tmp/.bun \
     BUN_INSTALL_GLOBAL_STORE=0 PNPM_WORKERS=1 NEXT_TELEMETRY_DISABLED=1 \
     ASTRO_TELEMETRY_DISABLED=1";

/// Makes the first folder with an `index.html` the one that is served.
const PUBLISH: &str = r#"for d in "$@"; do for p in $d; do if [ -f "$p/index.html" ]; then rm -rf /srv && ln -s "$PWD/$p" /srv && exit 0; fi; done; done; echo "Keelhost: the build is done, but none of these folders has an index.html: $*" >&2; exit 1"#;

/// Next.js keeps resized images in its build folder, which it cannot write
/// to when it runs. This gives it a place in `/tmp`.
const NEXT_CACHE: &str = "RUN ln -s /tmp/.next-cache .next/cache";
const WITH_NEXT_CACHE: [&str; 4] = [
    "/bin/sh",
    "-c",
    r#"mkdir -p /tmp/.next-cache && exec "$@""#,
    "sh",
];

const SERVE_FILES: [&str; 6] = [
    "caddy",
    "run",
    "--config",
    "/etc/caddy/Caddyfile",
    "--adapter",
    "caddyfile",
];
const ONE_PAGE: &str = include_str!("one-page.caddyfile");
const PAGES: &str = include_str!("pages.caddyfile");

impl Project {
    /// Why the whole app has to be there before an install, if it does.
    fn needs_everything(&self) -> Option<&'static str> {
        const EARLY: [&str; 2] = ["preinstall", "install"];
        const LATE: [&str; 2] = ["postinstall", "prepare"];
        if self.members.values().any(Manifest::uses_local_files) {
            return Some("a dependency is a folder or file of the repository");
        }
        let harmless = |script: &str| script.contains("only-allow");
        let scripts = |m: &Manifest, names: &[&str]| {
            let mut own = names.iter().filter_map(|n| m.script(n));
            own.any(|s| !harmless(s))
        };
        let others = self.members.iter().filter(|(folder, _)| !folder.is_empty());
        if scripts(self.top(), &EARLY)
            || others
                .into_iter()
                .any(|(_, m)| scripts(m, &EARLY) || scripts(m, &LATE))
        {
            return Some("package.json has a script that runs with it");
        }
        None
    }

    /// The files an install reads, for [`DEPS`].
    fn install_files(&self, tree: Tree<'_>) -> BTreeMap<String, Vec<u8>> {
        let mut out = BTreeMap::new();
        let mut take = |name: &str| {
            if let Ok(bytes) = tree.bytes(&join(&self.root, name), MAX_LOCK_BYTES) {
                out.insert(format!("{DEPS}/{name}"), bytes);
            }
        };
        manager::install_files().for_each(&mut take);
        for folder in manager::FOLDERS {
            for (name, is_dir) in tree.list(&join(&self.root, folder)) {
                if !is_dir {
                    take(&join(folder, &name));
                }
            }
        }
        for (folder, manifest) in &self.members {
            let path = format!("{DEPS}/{}", join(folder, "package.json"));
            out.insert(path, manifest.without_scripts());
        }
        out
    }

    /// Scripts of the app that belong to an install and that ran without
    /// them, because the app was not there yet.
    fn after_install(&self, d: &mut Dockerfile) {
        let top = self.top();
        if top.script("postinstall").is_some() {
            d.script(r#""$@""#, &self.manager.run("postinstall"));
        }
        if top.script("prepare").is_some() {
            // Mostly Git hooks for developers, which need a checkout.
            const TRY: &str =
                r#""$@" || echo "Keelhost: the prepare script failed; going on without it""#;
            d.script(TRY, &self.manager.run("prepare"));
        }
    }

    /// Prisma makes its client from the schema, which most projects leave to
    /// a script that ran before the schema was there.
    fn prisma(&self, tree: Tree<'_>, folder: &str) -> Option<&'static str> {
        const GENERATE: &str = r#"prisma generate || echo "Keelhost: prisma generate failed""#;
        let schema = ["prisma/schema.prisma", "schema.prisma"];
        let here = schema.iter().any(|f| tree.is_file(&join(folder, f)));
        let mut scripts = self.manifest.scripts();
        let own = scripts.any(|(name, text)| {
            matches!(name, "postinstall" | "prebuild" | "build") && text.contains("prisma generate")
        });
        (here && !own && self.manifest.has("prisma")).then_some(GENERATE)
    }

    pub(super) fn recipe(
        &self,
        tree: Tree<'_>,
        hints: &BuildHints,
        serve: &Serve,
        web_image: &str,
    ) -> Result<Recipe, String> {
        let folder = hints.folder.as_str();
        let build = self.build(tree, hints)?;
        let commands = self.commands(serve, &build);
        let (runtime, version_note) = self.runtime(tree, folder, &commands);
        let mut notes = vec![self.found(runtime)];
        notes.extend(version_note);
        let mut files = BTreeMap::new();

        let mut d = runtime.start();
        if let Serve::Files { one_page, .. } = serve {
            let settings = if *one_page { ONE_PAGE } else { PAGES };
            files.insert(CADDYFILE.to_owned(), settings.as_bytes().to_vec());
            d.program_from(web_image, "/usr/bin/caddy")
                .line("COPY Caddyfile /etc/caddy/Caddyfile");
        }
        if self.manifest.has("prisma") || self.manifest.has("@prisma/client") {
            // Its engine looks for the OpenSSL of the system.
            d.shell(&[
                "apt-get update && apt-get install -y --no-install-recommends openssl \
                 ca-certificates && rm -rf /var/lib/apt/lists/*",
            ]);
        }
        d.line(TOOL_SETTINGS);
        self.manager.set_up(&mut d);
        d.go_to("");
        self.install(tree, &mut d, &mut files, &mut notes);
        self.run_build(tree, folder, &mut d, &build);
        let port = self.finish(&mut d, serve, hints, &mut notes);
        Ok(Recipe {
            dockerfile: d.finish(),
            files,
            folder: self.root.clone(),
            port,
            notes,
        })
    }

    /// Installs the dependencies and brings in the app, in the order that
    /// lets Docker keep an install for as long as nothing it reads changes.
    fn install(
        &self,
        tree: Tree<'_>,
        d: &mut Dockerfile,
        files: &mut BTreeMap<String, Vec<u8>>,
        notes: &mut Vec<String>,
    ) {
        let everything = self.needs_everything();
        if let Some(why) = everything {
            d.line("COPY app/ ./");
            self.manager.install(d);
            notes.push(format!(
                "the dependencies are installed again on every deploy, because {why}"
            ));
        } else {
            files.extend(self.install_files(tree));
            d.line("COPY deps/ ./");
            self.manager.install(d);
            d.line("COPY app/ ./");
        }
        if !self.manager.locked {
            notes.push(format!(
                "there is no lock file of {}, so a deploy can get other versions than the last",
                self.manager.name()
            ));
        }
        d.package_programs(&self.inner)
            .line("ENV NODE_ENV=production HOST=0.0.0.0 HOSTNAME=0.0.0.0");
        if everything.is_none() {
            self.after_install(d);
        }
    }

    fn run_build(&self, tree: Tree<'_>, folder: &str, d: &mut Dockerfile, build: &[Step]) {
        // Every step runs in its own folder, and the app in that of the app.
        let mut place = "";
        let mut go = |d: &mut Dockerfile, to| {
            if place != to {
                d.go_to(to);
                place = to;
            }
        };
        if let Some(generate) = self.prisma(tree, folder) {
            go(d, &self.inner);
            d.script::<&str>(generate, &[]);
        }
        for (to, words) in build {
            go(d, to);
            d.script(BUILD, words);
        }
        go(d, &self.inner);
    }

    /// The end of the Dockerfile: what runs, as whom. Returns the port.
    fn finish(
        &self,
        d: &mut Dockerfile,
        serve: &Serve,
        hints: &BuildHints,
        notes: &mut Vec<String>,
    ) -> u16 {
        let start = match serve {
            Serve::Files { folders, .. } => {
                d.script(PUBLISH, folders)
                    .line("ENV XDG_CONFIG_HOME=/tmp XDG_DATA_HOME=/tmp")
                    .line("USER 1000:1000")
                    .cmd(&SERVE_FILES);
                notes.push("the build makes files, which Caddy serves".into());
                return FILES_PORT;
            }
            Serve::Start(start) => start,
        };
        let mut words = start.words();
        if self.framework.as_ref().is_some_and(|f| f.name == "Next.js") {
            d.line(NEXT_CACHE);
            words.splice(0..0, WITH_NEXT_CACHE.map(str::to_owned));
        }
        d.line("USER 1000:1000").cmd(&words);
        let port = hints.port.or_else(|| start.port()).unwrap_or(PORT);
        notes.push(format!(
            "it starts with `{}` and has to listen on port {port}, which is also in the PORT \
             variable",
            start.shown()
        ));
        port
    }
}
