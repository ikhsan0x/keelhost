//! Packs a checkout into the tar that the helper builds from.

use std::io;
use std::path::Path;

use super::detect::{self, APP, DOCKERFILE, Found, Recipe};
use super::tarball::{Filter, PackError, Packer};
use super::tree::{Tree, Unread};
use super::{ContextKind, FetchError, GitConfig, Packaged, lint};

/// Where a static site's generated Dockerfile sits in the context.
pub const STATIC_DOCKERFILE: &str = ".keelhost.Dockerfile";

/// Keeps the generated files out of what the site serves.
const STATIC_DOCKERIGNORE: &str = ".keelhost.Dockerfile\n.dockerignore\n";

/// Longest note in a build log; one can repeat a script of the repository.
const MAX_NOTE_CHARS: usize = 300;

/// The Dockerfile for a static site: Caddy's file server on port 8080, as
/// an unprivileged listener in a read-only container (`/tmp` is the only
/// writable place, so Caddy keeps its state there).
pub fn static_site_dockerfile(base_image: &str) -> String {
    format!(
        "FROM {base_image}\n\
         COPY . /srv\n\
         ENV XDG_CONFIG_HOME=/tmp XDG_DATA_HOME=/tmp\n\
         EXPOSE {port}\n\
         CMD [\"caddy\", \"file-server\", \"--root\", \"/srv\", \"--listen\", \":{port}\"]\n",
        port = kh_core::Source::STATIC_SITE_PORT,
    )
}

/// What goes into the tar.
enum Plan {
    /// A folder with its own Dockerfile at this path.
    Folder(String, String),
    /// A folder to serve.
    Site(String),
    Generated(Box<Recipe>),
}

type Writer = Packer<io::BufWriter<std::fs::File>>;

/// Checks the Dockerfile (or writes one) and packs the checkout into
/// `dest`.
pub fn package(
    checkout: &Path,
    kind: &ContextKind,
    dest: &Path,
    config: &GitConfig,
) -> Result<Packaged, FetchError> {
    let tree = Tree::new(checkout);
    let (plan, port, notes) = match kind {
        ContextKind::Dockerfile(path) => {
            let text = read_in_tree(tree, path).map_err(FetchError::Source)?;
            lint::check(&text).map_err(FetchError::Source)?;
            (Plan::Folder(String::new(), path.clone()), None, Vec::new())
        }
        ContextKind::StaticSite => (Plan::Site(String::new()), None, Vec::new()),
        ContextKind::Detect(hints) => {
            let found = detect::detect(tree, hints, &config.static_base_image);
            let folder = hints.folder.clone();
            match found.map_err(FetchError::Source)? {
                Found::Dockerfile { port, notes } => {
                    (Plan::Folder(folder, DOCKERFILE.into()), Some(port), notes)
                }
                Found::Files { port, notes } => (Plan::Site(folder), Some(port), notes),
                Found::Recipe(mut recipe) => {
                    // What it is made of is checked, and so is the result.
                    lint::check(&recipe.dockerfile).map_err(FetchError::Source)?;
                    let (port, notes) = (recipe.port, std::mem::take(&mut recipe.notes));
                    (Plan::Generated(recipe), Some(port), notes)
                }
            }
        }
    };
    let packed = write(dest, config, plan.filter(), |packer| {
        plan.pack(checkout, packer, config)
    })?;
    Ok(Packaged {
        dockerfile: plan.dockerfile().to_owned(),
        packed,
        port,
        notes: notes.iter().map(|n| clean(n)).collect(),
    })
}

impl Plan {
    fn filter(&self) -> Filter {
        match self {
            Plan::Folder(..) => Filter::Repository,
            Plan::Site(_) => Filter::StaticSite,
            Plan::Generated(_) => Filter::Packages,
        }
    }

    fn dockerfile(&self) -> &str {
        match self {
            Plan::Folder(_, path) => path,
            Plan::Site(_) => STATIC_DOCKERFILE,
            Plan::Generated(_) => DOCKERFILE,
        }
    }

    fn pack(
        &self,
        checkout: &Path,
        packer: &mut Writer,
        config: &GitConfig,
    ) -> Result<(), PackError> {
        match self {
            Plan::Folder(folder, _) => packer.add_tree(&checkout.join(folder)),
            Plan::Site(folder) => {
                packer.add_tree(&checkout.join(folder))?;
                packer.add_bytes(".dockerignore", STATIC_DOCKERIGNORE.as_bytes(), 0o644)?;
                let text = static_site_dockerfile(&config.static_base_image);
                packer.add_bytes(STATIC_DOCKERFILE, text.as_bytes(), 0o644)
            }
            Plan::Generated(recipe) => {
                packer.add_bytes(DOCKERFILE, recipe.dockerfile.as_bytes(), 0o644)?;
                for (path, bytes) in &recipe.files {
                    packer.add_bytes(path, bytes, 0o644)?;
                }
                packer.add_folder(APP, &checkout.join(&recipe.folder))
            }
        }
    }
}

/// Makes the tar, and removes it again if `fill` fails.
fn write(
    dest: &Path,
    config: &GitConfig,
    filter: Filter,
    fill: impl FnOnce(&mut Writer) -> Result<(), PackError>,
) -> Result<super::Packed, FetchError> {
    let io = |e: io::Error| FetchError::Io(e.to_string());
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(io)?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700)).map_err(io)?;
    }
    // A leftover from an interrupted attempt goes first; `create_new`
    // (O_EXCL) then never follows a link that might sit in its place.
    match std::fs::remove_file(dest) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(io(e)),
        _ => {}
    }
    let file = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(dest)
            .map_err(io)?
    };
    let mut packer = Packer::new(io::BufWriter::new(file), filter, config.limits);
    let packed = fill(&mut packer).and_then(|()| packer.finish());
    packed.map(|(packed, _)| packed).map_err(|e| {
        let _ = std::fs::remove_file(dest);
        match e {
            PackError::Io(e) => FetchError::Io(e.to_string()),
            other => FetchError::Source(other.to_string()),
        }
    })
}

/// Reads a Dockerfile of the checkout, or says why not. `docker -> /etc` in
/// a repository cannot make the panel read a file outside it.
pub(super) fn read_in_tree(tree: Tree<'_>, rel: &str) -> Result<String, String> {
    tree.text(rel, lint::MAX_DOCKERFILE_BYTES)
        .map_err(|e| match e {
            Unread::Missing => format!("{rel} was not found in the repository"),
            Unread::Link => {
                format!("{rel} goes through a symbolic link, which is not supported")
            }
            Unread::TooLarge => format!("{rel} is too large"),
            Unread::NotText => format!("{rel} is not a UTF-8 text file"),
        })
}

/// A note can repeat what the repository says.
fn clean(note: &str) -> String {
    note.chars()
        .filter(|c| !c.is_control())
        .take(MAX_NOTE_CHARS)
        .collect()
}
