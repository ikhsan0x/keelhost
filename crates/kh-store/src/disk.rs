//! What changes when volumes and images are managed (ADR-0030, ADR-0031).

use crate::{Result, Store};

impl Store {
    /// Records the size of the app's volume. Nothing happens if the app has
    /// none (any more).
    pub fn set_volume_size(&self, app: &str, size_mib: u32, now: i64) -> Result<()> {
        self.conn().execute(
            "UPDATE apps SET volume_json = json_set(volume_json, '$.size_mib', ?2), updated_at = ?3
             WHERE slug = ?1 AND volume_json IS NOT NULL",
            (app, size_mib, now),
        )?;
        Ok(())
    }

    /// The same for the app's database.
    pub fn set_database_size(&self, app: &str, size_mib: u32) -> Result<()> {
        self.conn().execute(
            "UPDATE databases SET size_mib = ?2 WHERE app_slug = ?1",
            (app, size_mib),
        )?;
        Ok(())
    }

    /// Takes the volume off the app. The volume itself is not touched.
    /// Returns false if the app had none.
    pub fn detach_volume(&self, app: &str, now: i64) -> Result<bool> {
        Ok(self.conn().execute(
            "UPDATE apps SET volume_json = NULL, updated_at = ?2
             WHERE slug = ?1 AND volume_json IS NOT NULL",
            (app, now),
        )? == 1)
    }

    /// Remembers that the images of these deployments were given up.
    pub fn mark_images_cleaned(&self, deployments: &[i64]) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        for id in deployments {
            tx.execute(
                "UPDATE deployments SET image_cleaned = 1 WHERE id = ?1",
                [id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// When a backup last held this volume.
    pub fn volume_backed_up_at(&self, app: &str) -> Result<Option<i64>> {
        Ok(self.conn().query_row(
            "SELECT max(r.started_at) FROM backup_volumes v JOIN backup_runs r ON r.id = v.run_id
             WHERE v.app_slug = ?1 AND v.snapshot_id IS NOT NULL",
            [app],
            |r| r.get(0),
        )?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::{AppLimits, AppVolume, NewApp, Placement};
    use crate::backups::{BackupTrigger, VolumeBackup};

    fn store() -> Store {
        let s = Store::open_in_memory().unwrap();
        let volume = AppVolume {
            path: "/data".into(),
            size_mib: 512,
        };
        let app = NewApp {
            slug: "blog",
            source_json: "{}",
            internal_port: 80,
            limits: AppLimits::default(),
            domains: &[],
            volume: Some(&volume),
        };
        s.create_app(&app, 1).unwrap();
        s
    }

    #[test]
    fn sizes_follow_and_a_volume_can_be_taken_off() {
        let s = store();
        let volume = |s: &Store| s.app("blog").unwrap().unwrap().volume;
        s.set_volume_size("blog", 1024, 2).unwrap();
        let now = volume(&s).unwrap();
        assert_eq!((now.path.as_str(), now.size_mib), ("/data", 1024));
        assert!(s.detach_volume("blog", 3).unwrap());
        assert!(!s.detach_volume("blog", 3).unwrap());
        // A growth that ends after that brings nothing back.
        s.set_volume_size("blog", 2048, 4).unwrap();
        assert_eq!(volume(&s), None);

        s.put_database("blog", "postgres", 1024, 256, 1).unwrap();
        s.set_database_size("blog", 4096).unwrap();
        assert_eq!(s.database("blog").unwrap().unwrap().size_mib, 4096);
    }

    #[test]
    fn a_cleaned_build_is_gone_and_a_pulled_image_is_not() {
        let s = store();
        let run = |image: &str| {
            let id = s.create_deployment("blog", 1).unwrap();
            let placement = Placement {
                image,
                digest: "sha256:a",
                container_port: 80,
            };
            s.assign_port(id, &placement, &(20000..=20009)).unwrap();
            s.promote_deployment("blog", id, 2).unwrap();
            id
        };
        let (built, pulled) = (run("keelhost.invalid/blog@sha256:a"), run("nginx@sha256:a"));
        run("nginx@sha256:b");
        let ready = |id| s.deployment(id).unwrap().unwrap().can_roll_back();
        assert!(ready(built) && ready(pulled));
        s.mark_images_cleaned(&[built, pulled]).unwrap();
        assert!(!ready(built) && ready(pulled));
    }

    #[test]
    fn only_a_backup_that_holds_the_volume_counts() {
        let s = store();
        assert_eq!(s.volume_backed_up_at("blog").unwrap(), None);
        for (at, snapshot) in [(10, Some("a".repeat(64))), (20, None)] {
            let run = s.start_backup_run(BackupTrigger::Manual, at).unwrap();
            let volume = VolumeBackup {
                app: "blog".into(),
                snapshot_id: snapshot,
                ..VolumeBackup::default()
            };
            s.add_volume_backup(run, &volume).unwrap();
        }
        assert_eq!(s.volume_backed_up_at("blog").unwrap(), Some(10));
    }
}
