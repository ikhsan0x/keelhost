use std::sync::Mutex;

use kh_protocol::{AppName, BUILT_IMAGE_REGISTRY, ErrorCode};
use kh_store::apps::{AppLimits, BUILT_IMAGE_PREFIX, NewApp, Placement};

use super::*;

/// Notes what it was asked to clean up.
#[derive(Default)]
struct Cleaner {
    asked: Mutex<Vec<CleanImages>>,
    down: Mutex<bool>,
}

impl Helper for Cleaner {
    async fn call(&self, op: Operation) -> Result<OkDetail, HelperError> {
        let Operation::DockerCleanImages(req) = op else {
            panic!("only a cleanup, not {op:?}");
        };
        self.asked.lock().unwrap().push(req);
        if *self.down.lock().unwrap() {
            return Err(HelperError::Refused {
                op: "docker.clean_images",
                code: ErrorCode::Upstream,
                message: "no Docker".into(),
            });
        }
        Ok(OkDetail::ImagesCleaned {
            removed: 3,
            freed_bytes: 300,
            images: 4,
            total_bytes: 400,
        })
    }
}

fn setup(apps: &[&str]) -> (Arc<Store>, Images<Cleaner>) {
    let store = Arc::new(Store::open_in_memory().unwrap());
    for slug in apps {
        let app = NewApp {
            slug,
            source_json: "{}",
            internal_port: 80,
            limits: AppLimits::default(),
            domains: &[],
            volume: None,
        };
        store.create_app(&app, 1).unwrap();
    }
    let images = Images {
        store: store.clone(),
        helper: Arc::default(),
    };
    (store, images)
}

fn digest(n: u8) -> String {
    format!("sha256:{n:064x}")
}

fn image(repo: &str, n: u8) -> String {
    format!("{repo}@{}", digest(n))
}

/// A deployment that got its image and went live, or failed after that.
fn deployed(store: &Store, app: &str, repo: &str, n: u8, live: bool) -> i64 {
    let id = store.create_deployment(app, 1).unwrap();
    let placement = Placement {
        image: &image(repo, n),
        digest: &digest(n),
        container_port: 80,
    };
    store.assign_port(id, &placement, &(20000..=29999)).unwrap();
    if live {
        store.promote_deployment(app, id, 2).unwrap();
    } else {
        store.fail_deployment(id, "no answer", 2).unwrap();
    }
    id
}

fn kept(v: &Verdict) -> Vec<String> {
    v.keep.iter().map(|d| d.as_str().to_owned()).collect()
}

fn dropped(v: &Verdict) -> Vec<&str> {
    v.drop.iter().map(ImageRef::as_str).collect()
}

const BLOG: &str = "keelhost.invalid/blog";

#[test]
fn built_images_are_recognized_the_way_the_protocol_names_them() {
    assert_eq!(BUILT_IMAGE_PREFIX, format!("{BUILT_IMAGE_REGISTRY}/"));
    let app = AppName::parse("blog").unwrap();
    assert!(ImageRef::built_repository(&app).starts_with(BUILT_IMAGE_PREFIX));
}

#[test]
fn the_live_version_and_the_last_ones_before_it_stay() {
    let (store, _) = setup(&["blog"]);
    store.set_setting(KEEP_VERSIONS, "2").unwrap();
    let ids: Vec<i64> = (1..=5)
        .map(|n| deployed(&store, "blog", BLOG, n, true))
        .collect();
    let failed = deployed(&store, "blog", BLOG, 6, false);
    let v = decide(&store, &[]).unwrap();
    assert_eq!(kept(&v), [digest(3), digest(4), digest(5)]);
    assert_eq!(v.given_up, [failed, ids[1], ids[0]]);
    assert!(v.drop.is_empty(), "builds are never dropped by name");
}

#[test]
fn versions_with_the_same_image_count_once() {
    let (store, _) = setup(&["blog"]);
    store.set_setting(KEEP_VERSIONS, "2").unwrap();
    // The same commit again and again must not push out the others.
    for n in [1, 2, 3, 3, 3, 4, 4] {
        deployed(&store, "blog", BLOG, n, true);
    }
    let v = decide(&store, &[]).unwrap();
    assert_eq!(kept(&v), [digest(2), digest(3), digest(4)]);
    assert_eq!(v.given_up.len(), 1);
}

#[test]
fn a_pulled_image_stays_while_any_app_wants_it() {
    let (store, _) = setup(&["blog", "shop"]);
    store.set_setting(KEEP_VERSIONS, "1").unwrap();
    for n in 1..=4 {
        deployed(&store, "blog", "nginx", n, true);
    }
    deployed(&store, "shop", "nginx", 2, true);
    let v = decide(&store, &[]).unwrap();
    assert_eq!(kept(&v), [digest(2), digest(3), digest(4)]);
    assert_eq!(dropped(&v), [image("nginx", 1)]);
}

#[tokio::test]
async fn what_was_given_up_is_not_asked_for_again() {
    let (store, images) = setup(&["blog"]);
    store.set_setting(KEEP_VERSIONS, "1").unwrap();
    // Nothing to do: no question either.
    images.clean_after(&[]).await.unwrap();
    assert!(images.helper.asked.lock().unwrap().is_empty());

    let first = deployed(&store, "blog", "nginx", 1, true);
    deployed(&store, "blog", "nginx", 2, true);
    deployed(&store, "blog", "nginx", 3, true);
    *images.helper.down.lock().unwrap() = true;
    images.clean_after(&[]).await.unwrap_err();
    assert!(!store.deployment(first).unwrap().unwrap().image_cleaned);
    *images.helper.down.lock().unwrap() = false;
    images.clean_after(&[]).await.unwrap();
    assert!(store.deployment(first).unwrap().unwrap().image_cleaned);
    images.clean_after(&[]).await.unwrap();
    let asked = images.helper.asked.lock().unwrap().len();
    assert_eq!(asked, 2, "the third time there was nothing left");

    // By hand it always looks: images without a name are in no record.
    let done = images.clean().await.unwrap();
    assert_eq!((done.removed, done.freed_bytes), (3, 300));
    let asked = images.helper.asked.lock().unwrap();
    assert!(asked[2].drop.is_empty() && !asked[2].dry_run);
}

#[tokio::test]
async fn counting_changes_nothing() {
    let (store, images) = setup(&["blog"]);
    store.set_setting(KEEP_VERSIONS, "1").unwrap();
    let first = deployed(&store, "blog", BLOG, 1, true);
    deployed(&store, "blog", BLOG, 2, true);
    deployed(&store, "blog", BLOG, 3, true);
    assert_eq!(images.count().await.unwrap().images, 4);
    assert!(images.helper.asked.lock().unwrap()[0].dry_run);
    assert!(store.deployment(first).unwrap().unwrap().can_roll_back());
}

#[test]
fn a_deleted_app_leaves_only_what_others_want() {
    let (store, _) = setup(&["shop"]);
    deployed(&store, "shop", "nginx", 1, true);
    let gone: Vec<ImageRef> = [image("nginx", 1), image("redis", 2), image("redis", 2)]
        .iter()
        .chain([&image(BLOG, 3)])
        .map(|i| ImageRef::parse(i).unwrap())
        .collect();
    let v = decide(&store, &gone).unwrap();
    assert_eq!(dropped(&v), [image("redis", 2)]);
}

#[test]
fn a_failed_build_is_worth_a_cleanup_once() {
    let (store, _) = setup(&["blog"]);
    let id = store.create_deployment("blog", 1).unwrap();
    store.start_build(id, Some("0123")).unwrap();
    store.fail_deployment(id, "npm ERR!", 2).unwrap();
    // Failed before there was anything to build.
    let early = store.create_deployment("blog", 1).unwrap();
    store.fail_deployment(early, "no such host", 2).unwrap();
    assert_eq!(decide(&store, &[]).unwrap().given_up, [id]);
    store.mark_images_cleaned(&[id]).unwrap();
    assert!(decide(&store, &[]).unwrap().given_up.is_empty());
}

#[test]
fn a_part_of_the_list_is_never_sent() {
    let (store, _) = setup(&["blog"]);
    // Dropping can wait for the next time...
    let many = CleanImages::MAX_DROP + 5;
    for n in 0..many {
        deployed(&store, "blog", "nginx", u8::try_from(n).unwrap(), false);
    }
    let v = decide(&store, &[]).unwrap();
    assert_eq!(v.drop.len(), CleanImages::MAX_DROP);
    assert_eq!(v.given_up.len(), CleanImages::MAX_DROP);
    // ...but an image that is missing from the ones to keep would be lost.
    store.set_setting(KEEP_VERSIONS, "50").unwrap();
    for app in 0..11 {
        let slug = format!("app{app}");
        let new = NewApp {
            slug: &slug,
            source_json: "{}",
            internal_port: 80,
            limits: AppLimits::default(),
            domains: &[],
            volume: None,
        };
        store.create_app(&new, 1).unwrap();
        for n in 0..51u8 {
            let id = store.create_deployment(&slug, 1).unwrap();
            let own = format!("sha256:{app:032x}{n:032x}");
            let placement = Placement {
                image: &format!("nginx@{own}"),
                digest: &own,
                container_port: 80,
            };
            store.assign_port(id, &placement, &(20000..=29999)).unwrap();
            store.promote_deployment(&slug, id, 2).unwrap();
        }
    }
    assert!(matches!(decide(&store, &[]), Err(ImageError::TooMany(561))));
}

#[test]
fn a_setting_that_makes_no_sense_counts_as_none() {
    let (store, _) = setup(&[]);
    for (stored, want) in [("3", 3), ("0", 5), ("51", 5), ("all", 5)] {
        store.set_setting(KEEP_VERSIONS, stored).unwrap();
        assert_eq!(keep_versions(&store).unwrap(), want, "{stored}");
    }
}
