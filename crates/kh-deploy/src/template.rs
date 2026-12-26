//! App templates (ADR-0026): the build context for each, which is part of
//! this program, and what a site is set up with on its first start.

use std::fs::Permissions;
use std::io;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

use kh_core::Template;
use kh_store::Store;

use crate::source::tarball::{Filter, Limits, PackError, Packed, Packer};
use crate::workflow::env_scope;

/// Name of the Dockerfile in every template's context.
pub const DOCKERFILE: &str = "Dockerfile";

/// Far more than any template has.
const LIMITS: Limits = Limits {
    max_bytes: 1024 * 1024,
    max_files: 100,
};

/// Variables a WordPress site reads once, on its first start. They hold the
/// administrator's password, so they are deleted when the site is live.
pub const WORDPRESS_SETUP: [&str; 5] = [
    "KEELHOST_SITE_URL",
    "KEELHOST_SITE_TITLE",
    "KEELHOST_ADMIN_USER",
    "KEELHOST_ADMIN_EMAIL",
    "KEELHOST_ADMIN_PASSWORD",
];

macro_rules! file {
    ($name:literal, $mode:literal) => {
        (
            $name,
            include_str!(concat!("../templates/wordpress/", $name)),
            $mode,
        )
    };
}

/// Path in the context, contents and mode of each file.
fn files(template: Template) -> &'static [(&'static str, &'static str, u32)] {
    match template {
        Template::Wordpress => &[
            file!("Dockerfile", 0o644),
            file!("apache.conf", 0o644),
            file!("ports.conf", 0o644),
            file!("site.conf", 0o644),
            file!("php.ini", 0o644),
            file!("keelhost/config.php", 0o644),
            file!("keelhost/setup.php", 0o644),
            file!("keelhost/start", 0o755),
        ],
    }
}

/// Writes the template's build context to `dest`, where the helper picks
/// it up.
pub fn package(template: Template, dest: &Path) -> io::Result<Packed> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
        std::fs::set_permissions(parent, Permissions::from_mode(0o700))?;
    }
    // A leftover goes first, so that `create_new` never follows a link.
    match std::fs::remove_file(dest) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(dest)?;
    let mut packer = Packer::new(io::BufWriter::new(file), Filter::Repository, LIMITS);
    let packed = files(template)
        .iter()
        .try_for_each(|(name, text, mode)| packer.add_bytes(name, text.as_bytes(), *mode))
        .and_then(|()| packer.finish());
    packed.map(|(packed, _)| packed).map_err(|e| {
        let _ = std::fs::remove_file(dest);
        match e {
            PackError::Io(e) => e,
            other => io::Error::other(other.to_string()),
        }
    })
}

/// Deletes what only the first start needed.
pub(crate) fn forget_setup(store: &Store, template: Template, slug: &str) {
    let names = match template {
        Template::Wordpress => WORDPRESS_SETUP,
    };
    for name in names {
        if let Err(e) = store.delete_secret(&env_scope(slug), name) {
            tracing::warn!(app = slug, name, error = %e, "could not delete a set-up value");
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_context_holds_what_the_dockerfile_copies() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("blog").join("1.tar");
        let packed = package(Template::Wordpress, &dest).unwrap();
        assert_eq!(packed.files, 8);
        // Again over the leftover of an earlier attempt.
        assert_eq!(package(Template::Wordpress, &dest).unwrap(), packed);
        assert_eq!(
            std::fs::metadata(&dest).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let names: Vec<_> = files(Template::Wordpress).iter().map(|f| f.0).collect();
        let dockerfile = files(Template::Wordpress)[0].1;
        for line in dockerfile.lines().filter(|l| l.starts_with("COPY ")) {
            let from = line.split_whitespace().nth(1).unwrap();
            let inside = format!("{from}/");
            assert!(
                names.iter().any(|n| *n == from || n.starts_with(&inside)),
                "{line}"
            );
        }
    }

    #[test]
    fn a_wordpress_image_never_runs_as_root_and_listens_where_the_panel_looks() {
        let text = |name: &str| {
            let found = files(Template::Wordpress).iter().find(|f| f.0 == name);
            found.unwrap().1
        };
        assert!(text(DOCKERFILE).contains("\nUSER 33:33\n"));
        assert!(text(DOCKERFILE).contains("FROM docker.io/library/wordpress:"));
        let listen = format!("Listen {}", Template::Wordpress.port());
        assert!(text("ports.conf").contains(&listen));
        assert!(text("keelhost/start").contains(Template::Wordpress.volume_path()));
        // The setup reads, and the start script forgets, the same names.
        for name in WORDPRESS_SETUP {
            assert!(text("keelhost/start").contains(name), "{name}");
            let short = name.strip_prefix("KEELHOST_").unwrap();
            assert!(text("keelhost/setup.php").contains(&format!("'{short}'")));
        }
    }
}
