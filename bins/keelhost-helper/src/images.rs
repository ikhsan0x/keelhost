//! Removing images that nothing needs any more (ADR-0031).
//!
//! The panel says what to keep; which images may go at all is decided
//! here. That is an image Keelhost built, one without a name, and a pulled
//! one the panel names by its digest. One that any container uses stays,
//! running or not, and so does every other image on the server. Docker is
//! never told to force anything, so it refuses what is still in use.

use std::collections::BTreeSet;

use kh_protocol::{AppName, BUILT_IMAGE_REGISTRY, CleanImages};
use serde_json::Value;

use crate::docker::{APP_LABEL, DockerApi, DockerError, error_message, normalize_repo};
use crate::http1;
use crate::invariants::MANAGED_LABEL;

/// Every image that is not just a step of another one, with the space they
/// take together.
pub const USAGE_PATH: &str = "/system/df?type=image";
const ALL_CONTAINERS_PATH: &str = "/containers/json?all=true";

/// One image to remove.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unwanted {
    pub id: String,
    /// What to delete, one after the other: its names, or its id if it has
    /// none. The image goes with the last one.
    pub references: Vec<String>,
    /// Space that no other image shares. Docker counts the steps of a build
    /// as other images, so for an app built here this is mostly 0.
    pub own_bytes: u64,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Usage {
    pub images: u32,
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cleaned {
    pub removed: u32,
    pub freed_bytes: u64,
    pub left: Usage,
}

/// Whether `reference` can go into a request path as it is.
fn is_plain(reference: &str) -> bool {
    !reference.is_empty()
        && reference.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/' | b':' | b'@')
        })
}

fn strings<'a>(image: &'a Value, key: &str) -> Vec<&'a str> {
    image
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|s| !s.starts_with("<none>"))
        .collect()
}

/// The repository of `repo:tag`; a registry may have a port.
fn tag_repository(tag: &str) -> &str {
    tag.rsplit_once(':').map_or(tag, |(repo, _)| repo)
}

fn is_own_build(image: &Value) -> bool {
    let label = |key: &str| {
        let labels = image.get("Labels");
        labels.and_then(|l| l.get(key)).and_then(Value::as_str)
    };
    label(MANAGED_LABEL) == Some("true")
        && label(APP_LABEL).is_some_and(|a| AppName::parse(a).is_ok())
}

/// The names under which an unwanted image goes, or nothing if it stays.
fn unwanted_references(id: &str, image: &Value, req: &CleanImages) -> Vec<String> {
    let tags = strings(image, "RepoTags");
    let digests = strings(image, "RepoDigests");
    let owned = |list: Vec<&str>| list.into_iter().map(str::to_owned).collect::<Vec<_>>();
    if tags.is_empty() {
        // Nobody can name it: an earlier version of a tag that has moved
        // on, or what a failed build left.
        return if digests.is_empty() {
            vec![id.to_owned()]
        } else {
            owned(digests)
        };
    }
    // An image that someone gave another name stays as it is.
    let all_or_nothing = |ours: &dyn Fn(&str) -> bool| match tags.iter().all(|t| ours(t)) {
        true => owned(tags.clone()),
        false => Vec::new(),
    };
    if is_own_build(image) {
        let own = format!("{BUILT_IMAGE_REGISTRY}/");
        return all_or_nothing(&|tag| tag.starts_with(&own));
    }
    let dropped = req.drop.iter().find(|d| {
        digests.iter().any(|have| {
            have.split_once('@').is_some_and(|(repo, digest)| {
                normalize_repo(repo) == normalize_repo(d.repository())
                    && Some(digest) == d.digest().map(|d| d.as_str())
            })
        })
    });
    match dropped {
        Some(d) => {
            let repository = normalize_repo(d.repository());
            all_or_nothing(&|tag| normalize_repo(tag_repository(tag)) == repository)
        }
        None => Vec::new(),
    }
}

/// Which of the images in a disk usage answer may go.
pub fn unwanted(usage: &Value, in_use: &BTreeSet<String>, req: &CleanImages) -> Vec<Unwanted> {
    let keep: BTreeSet<&str> = req.keep.iter().map(|d| d.as_str()).collect();
    let mut out = Vec::new();
    for image in list(usage) {
        let Some(id) = image.get("Id").and_then(Value::as_str) else {
            continue;
        };
        let kept = keep.contains(id)
            || strings(image, "RepoDigests")
                .iter()
                .any(|d| d.split_once('@').is_some_and(|(_, d)| keep.contains(d)));
        if kept || in_use.contains(id) {
            continue;
        }
        let references = unwanted_references(id, image, req);
        if references.is_empty() || !references.iter().all(|r| is_plain(r)) {
            continue;
        }
        let number = |key: &str| image.get(key).and_then(Value::as_u64).unwrap_or(0);
        out.push(Unwanted {
            id: id.to_owned(),
            references,
            own_bytes: number("Size").saturating_sub(number("SharedSize")),
        });
    }
    out
}

fn list(usage: &Value) -> impl Iterator<Item = &Value> {
    usage
        .get("Images")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

fn total(usage: &Value) -> Usage {
    Usage {
        images: u32::try_from(list(usage).count()).unwrap_or(u32::MAX),
        bytes: usage.get("LayersSize").and_then(Value::as_u64).unwrap_or(0),
    }
}

impl DockerApi {
    /// Images that some container uses, in whatever state it is.
    fn images_in_use(&self) -> Result<BTreeSet<String>, DockerError> {
        let containers = self.call_slow("GET", ALL_CONTAINERS_PATH)?;
        let containers = containers
            .as_array()
            .ok_or_else(|| DockerError::BadJson("the container list is no list".into()))?;
        // One that does not say what it runs could run anything.
        containers
            .iter()
            .map(|c| {
                c.get("ImageID")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .ok_or_else(|| DockerError::BadJson("a container has no ImageID".into()))
            })
            .collect()
    }

    /// Like `call` without a body, for what Docker takes long over.
    fn call_slow(&self, method: &str, path: &str) -> Result<Value, DockerError> {
        let resp = self.raw(
            method,
            path,
            None,
            self.slow_timeout(),
            http1::MAX_RESPONSE_BYTES,
        )?;
        if !resp.is_success() {
            return Err(DockerError::Status {
                status: resp.status,
                message: error_message(&resp.body),
            });
        }
        serde_json::from_slice(&resp.body).map_err(|e| DockerError::BadJson(e.to_string()))
    }

    /// Removes what [`unwanted`] finds, or only counts it. An image that
    /// Docker does not let go of stays, and the rest goes on.
    pub fn clean_images(&self, req: &CleanImages) -> Result<Cleaned, DockerError> {
        let usage = self.call_slow("GET", USAGE_PATH)?;
        let before = total(&usage);
        let going = unwanted(&usage, &self.images_in_use()?, req);
        if req.dry_run || going.is_empty() {
            return Ok(Cleaned {
                removed: u32::try_from(going.len()).unwrap_or(u32::MAX),
                freed_bytes: going.iter().map(|u| u.own_bytes).sum(),
                left: before,
            });
        }
        let mut removed = 0;
        for image in &going {
            match self.remove_references(&image.references) {
                Ok(()) => removed += 1,
                Err(e) => eprintln!("keelhost-helper: image {} stays: {e}", image.id),
            }
        }
        let left = total(&self.call_slow("GET", USAGE_PATH)?);
        Ok(Cleaned {
            removed,
            freed_bytes: before.bytes.saturating_sub(left.bytes),
            left,
        })
    }

    fn remove_references(&self, references: &[String]) -> Result<(), DockerError> {
        for reference in references {
            match self.call_slow("DELETE", &format!("/images/{reference}?force=false")) {
                Ok(_) => {}
                // Went with an earlier name, or somebody was faster.
                Err(DockerError::Status { status: 404, .. }) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kh_protocol::{ImageDigest, ImageRef};
    use serde_json::json;

    fn id(n: u8) -> String {
        format!("sha256:{n:064x}")
    }

    fn digest(n: u8) -> ImageDigest {
        ImageDigest::parse(&id(n)).unwrap()
    }

    fn request(keep: &[u8], drop: &[(&str, u8)]) -> CleanImages {
        CleanImages {
            keep: keep.iter().map(|n| digest(*n)).collect(),
            drop: drop
                .iter()
                .map(|(repo, n)| ImageRef::parse(repo).unwrap().pinned_to(&digest(*n)))
                .collect(),
            dry_run: false,
        }
    }

    fn built(n: u8, tags: &[&str]) -> Value {
        json!({"Id": id(n), "RepoTags": tags, "RepoDigests": [], "Size": 100, "SharedSize": 60,
            "Labels": {"keelhost.managed": "true", "keelhost.app": "blog"}})
    }

    fn pulled(n: u8, tags: &[&str], digests: &[String]) -> Value {
        json!({"Id": id(n), "RepoTags": tags, "RepoDigests": digests, "Size": 100, "Labels": null})
    }

    fn going(images: Vec<Value>, in_use: &[u8], req: &CleanImages) -> Vec<(String, Vec<String>)> {
        let usage = json!({ "LayersSize": 1, "Images": images });
        let in_use = in_use.iter().map(|n| id(*n)).collect();
        unwanted(&usage, &in_use, req)
            .into_iter()
            .map(|u| (u.id, u.references))
            .collect()
    }

    #[test]
    fn old_builds_go_and_wanted_ones_stay() {
        let images = vec![
            built(1, &["keelhost.invalid/blog:1"]),
            built(2, &["keelhost.invalid/blog:2", "keelhost.invalid/blog:3"]),
            built(3, &["keelhost.invalid/blog:4"]),
            built(4, &["keelhost.invalid/blog:5"]),
            // Someone gave it another name.
            built(5, &["keelhost.invalid/blog:6", "mine:1"]),
            built(6, &["mine:2"]),
        ];
        let got = going(images, &[3], &request(&[4], &[]));
        let want = |n: u8, refs: &[&str]| (id(n), refs.iter().map(|r| r.to_string()).collect());
        assert_eq!(
            got,
            [
                want(1, &["keelhost.invalid/blog:1"]),
                want(2, &["keelhost.invalid/blog:2", "keelhost.invalid/blog:3"]),
            ]
        );
    }

    #[test]
    fn pulled_images_go_only_when_named_or_nameless() {
        let at = |repo: &str, n: u8| format!("{repo}@{}", id(n));
        let images = || {
            vec![
                pulled(1, &["nginx:1.27"], &[at("nginx", 101)]),
                pulled(2, &["nginx:1.28", "copy/nginx:1"], &[at("nginx", 102)]),
                // An earlier `nginx:1.27`; Docker writes the empty tag out.
                pulled(3, &["<none>:<none>"], &[at("nginx", 103)]),
                // The remains of a failed build.
                pulled(4, &[], &["<none>@<none>".into()]),
                pulled(
                    5,
                    &["portainer/portainer:latest"],
                    &[at("portainer/portainer", 105)],
                ),
            ]
        };
        let ids =
            |got: Vec<(String, Vec<String>)>| got.into_iter().map(|g| g.0).collect::<Vec<_>>();
        assert_eq!(
            ids(going(images(), &[], &request(&[], &[]))),
            [id(3), id(4)]
        );
        // Kept for a rollback, by the digest it was pulled by.
        assert_eq!(ids(going(images(), &[], &request(&[103], &[]))), [id(4)]);
        let drop = request(
            &[],
            &[
                ("docker.io/library/nginx", 101),
                ("nginx", 102),
                // The right digest under another name is another image.
                ("portainer/agent", 105),
            ],
        );
        let got = going(images(), &[], &drop);
        assert_eq!(got[0], (id(1), vec!["nginx:1.27".to_owned()]));
        // The second one also goes by another name.
        assert_eq!(got[1], (id(3), vec![at("nginx", 103)]));
        assert_eq!(got[2], (id(4), vec![id(4)]));
        assert_eq!(got.len(), 3);
        // Whatever the panel says, what runs stays.
        assert!(going(images(), &[1, 2, 3, 4], &drop).is_empty());
    }

    #[test]
    fn odd_names_never_reach_a_request_path() {
        for bad in ["", "a b", "a?force=true", "a%2f", "a#b", "a\r\nX: y", "é"] {
            assert!(!is_plain(bad), "{bad:?}");
            let image = pulled(1, &[], &[bad.to_owned(), id(1)]);
            let got = going(vec![image], &[], &request(&[], &[]));
            assert!(got.is_empty(), "{bad:?}: {got:?}");
        }
        assert!(is_plain("r.example.com:5000/a/b_c-d:1.2"));
        assert_eq!(
            tag_repository("r.example.com:5000/a:1"),
            "r.example.com:5000/a"
        );
    }

    #[test]
    fn the_estimate_leaves_shared_layers_out() {
        let usage = json!({"LayersSize": 500, "Images": [built(1, &["keelhost.invalid/blog:1"])]});
        let got = unwanted(&usage, &BTreeSet::new(), &request(&[], &[]));
        assert_eq!(got[0].own_bytes, 40);
        assert_eq!(
            total(&usage),
            Usage {
                images: 1,
                bytes: 500
            }
        );
        assert!(unwanted(&json!({}), &BTreeSet::new(), &request(&[], &[])).is_empty());
    }
}
