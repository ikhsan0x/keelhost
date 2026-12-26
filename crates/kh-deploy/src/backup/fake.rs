//! Stand-ins for a bucket and for the helper's volumes. Test-only code.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::sync::Mutex;

use kh_core::backup::TargetFields;
use kh_protocol::ErrorCode;

use super::*;
use crate::volumes::{Exported, ImportError, Imported, Volumes};

/// A bucket in memory. Snapshot ids count up from 1.
#[derive(Default)]
pub(crate) struct Bucket {
    /// Snapshot -> app and archive, for volumes only.
    pub stored: Mutex<BTreeMap<String, (String, Vec<u8>)>>,
    count: Mutex<u64>,
    /// restic fails after it has read some of this app's volume.
    pub save_fails: Mutex<Option<&'static str>>,
    /// restic fails when it has printed half of a volume.
    pub load_fails: Mutex<bool>,
    /// `snapshots` cannot reach the bucket.
    pub offline: Mutex<bool>,
    pub calls: Mutex<Vec<String>>,
}

pub(crate) fn snapshot_id(n: u64) -> String {
    format!("{n:064x}")
}

impl Bucket {
    fn next(&self) -> String {
        let mut n = self.count.lock().unwrap();
        *n += 1;
        snapshot_id(*n)
    }

    fn summary(id: &str, bytes: usize) -> String {
        format!(
            "{{\"message_type\":\"summary\",\"data_added\":{bytes},\"total_files_processed\":1,\"snapshot_id\":\"{id}\"}}\n"
        )
    }

    /// Every snapshot, newest last, as restic lists them.
    fn list(&self) -> String {
        let stored = self.stored.lock().unwrap();
        let all: Vec<_> = stored
            .iter()
            .map(|(id, (app, _))| {
                serde_json::json!({"id": id, "time": "2026-12-26T02:00:00Z", "paths": [format!("/{app}.tar")]})
            })
            .collect();
        serde_json::to_string(&all).unwrap()
    }
}

impl ResticRunner for Bucket {
    fn run<'a>(
        &'a self,
        _: &'a Repo,
        cmd: &'a ResticCommand,
    ) -> BoxFuture<'a, Result<String, BackupError>> {
        Box::pin(async move {
            let name = match cmd {
                ResticCommand::Backup { .. } => "backup",
                ResticCommand::VolumeSnapshots => "snapshots",
                ResticCommand::Unlock => "unlock",
                ResticCommand::Forget(_) => "forget",
                _ => "other",
            };
            self.calls.lock().unwrap().push(name.into());
            match cmd {
                ResticCommand::Backup { .. } => Ok(Self::summary(&self.next(), 1)),
                ResticCommand::VolumeSnapshots if *self.offline.lock().unwrap() => {
                    Err(BackupError::Unreachable("no route".into()))
                }
                ResticCommand::VolumeSnapshots => Ok(self.list()),
                _ => Ok(String::new()),
            }
        })
    }

    fn feed<'a>(
        &'a self,
        _: &'a Repo,
        cmd: &'a ResticCommand,
        mut input: Receiver<Piece>,
    ) -> BoxFuture<'a, Result<String, BackupError>> {
        Box::pin(async move {
            let ResticCommand::SaveVolume { app } = cmd else {
                panic!("{cmd:?} reads nothing")
            };
            let app = app.as_str();
            self.calls.lock().unwrap().push(format!("save {app}"));
            let mut archive = Vec::new();
            while let Some(piece) = input.recv().await {
                match piece {
                    Piece::Data(d) => archive.extend(d),
                    Piece::End => {
                        let id = self.next();
                        let summary = Self::summary(&id, archive.len());
                        let mut stored = self.stored.lock().unwrap();
                        stored.insert(id, (app.to_owned(), archive));
                        return Ok(summary);
                    }
                }
                if *self.save_fails.lock().unwrap() == Some(app) {
                    return Err(BackupError::Restic("bucket is full".into()));
                }
            }
            Err(BackupError::Interrupted)
        })
    }

    fn pour<'a>(
        &'a self,
        _: &'a Repo,
        cmd: &'a ResticCommand,
        out: Sender<Piece>,
    ) -> BoxFuture<'a, Result<(), BackupError>> {
        Box::pin(async move {
            let ResticCommand::LoadVolume { snapshot, app } = cmd else {
                panic!("{cmd:?} prints nothing")
            };
            self.calls
                .lock()
                .unwrap()
                .push(format!("load {}", app.as_str()));
            let (owner, archive) = self.stored.lock().unwrap()[snapshot].clone();
            assert_eq!(owner, app.as_str());
            let (first, second) = archive.split_at(archive.len() / 2);
            let send = async |piece| {
                let sent = out.send(piece).await;
                sent.map_err(|_| BackupError::Interrupted)
            };
            send(Piece::Data(first.to_vec())).await?;
            if *self.load_fails.lock().unwrap() {
                return Err(BackupError::Restic("a pack is missing".into()));
            }
            send(Piece::Data(second.to_vec())).await?;
            send(Piece::End).await
        })
    }
}

/// Volumes whose archive is simply their content.
#[derive(Default)]
pub(crate) struct Disk {
    pub volumes: Mutex<BTreeMap<String, Vec<u8>>>,
    pub unmounted: Mutex<Vec<&'static str>>,
    /// Files that an export could not read.
    pub left_out: Mutex<LeftOut>,
    /// The helper fails after half of this app's volume.
    pub export_fails: Mutex<Option<&'static str>>,
    /// The helper refuses to touch a volume.
    pub refuses: Mutex<bool>,
    pub deleted_first: Mutex<Option<bool>>,
}

pub(crate) use kh_protocol::LeftOut;

fn refused(op: &'static str, message: &str) -> HelperError {
    HelperError::Refused {
        op,
        code: ErrorCode::Conflict,
        message: message.into(),
    }
}

impl Disk {
    pub(crate) fn with(volumes: &[(&str, &str)]) -> Self {
        let all = volumes.iter();
        Self {
            volumes: Mutex::new(all.map(|(a, d)| ((*a).into(), (*d).into())).collect()),
            ..Self::default()
        }
    }

    pub(crate) fn content(&self, app: &str) -> String {
        String::from_utf8(self.volumes.lock().unwrap()[app].clone()).unwrap()
    }

    pub(crate) fn write(&self, app: &str, content: &str) {
        let mut all = self.volumes.lock().unwrap();
        all.insert(app.into(), content.into());
    }
}

impl VolumeTransfer for Disk {
    fn volumes(&self) -> BoxFuture<'_, Result<Volumes, HelperError>> {
        Box::pin(async {
            let info = |(app, data): (&String, &Vec<u8>)| kh_protocol::VolumeInfo {
                app: AppName::parse(app).unwrap(),
                kind: kh_protocol::VolumeKind::App,
                size_bytes: 1 << 30,
                mounted: !self.unmounted.lock().unwrap().contains(&app.as_str()),
                used_bytes: Some(data.len() as u64),
                avail_bytes: None,
            };
            let mut list: Vec<_> = self.volumes.lock().unwrap().iter().map(info).collect();
            // A database's volume is dumped, never copied.
            if let Some(first) = list.first().cloned() {
                list.push(kh_protocol::VolumeInfo {
                    kind: kh_protocol::VolumeKind::Database,
                    ..first
                });
            }
            Ok(Volumes {
                list,
                truncated: false,
            })
        })
    }

    fn export<'a>(
        &'a self,
        app: &'a AppName,
        out: Sender<Piece>,
    ) -> BoxFuture<'a, Result<Exported, HelperError>> {
        Box::pin(async move {
            let data = self.volumes.lock().unwrap()[app.as_str()].clone();
            let (first, second) = data.split_at(data.len() / 2);
            let send = async |piece| {
                let sent = out.send(piece).await;
                sent.map_err(|_| HelperError::Interrupted)
            };
            send(Piece::Data(first.to_vec())).await?;
            if *self.export_fails.lock().unwrap() == Some(app.as_str()) {
                return Err(refused("volume.export", "the disk is broken"));
            }
            // Enough pieces for a reader that stopped to be noticed.
            for _ in 0..crate::volumes::PIECES + 1 {
                send(Piece::Data(Vec::new())).await?;
            }
            send(Piece::Data(second.to_vec())).await?;
            send(Piece::End).await?;
            Ok(Exported {
                files: 1,
                bytes: data.len() as u64,
                consistent: true,
                left_out: self.left_out.lock().unwrap().clone(),
            })
        })
    }

    fn import<'a>(
        &'a self,
        app: &'a AppName,
        delete_first: bool,
        mut input: Receiver<Piece>,
    ) -> BoxFuture<'a, Result<Imported, ImportError>> {
        Box::pin(async move {
            let fail = |error, begun| Err(ImportError { error, begun });
            let mut next = input.recv().await;
            if next.is_none() {
                return fail(HelperError::Interrupted, false);
            }
            if *self.refuses.lock().unwrap() {
                return fail(refused("volume.import", "a task uses the volume"), false);
            }
            *self.deleted_first.lock().unwrap() = Some(delete_first);
            if delete_first {
                self.write(app.as_str(), "");
            }
            let mut data = Vec::new();
            loop {
                match next {
                    Some(Piece::Data(d)) => data.extend(d),
                    Some(Piece::End) => break,
                    None => return fail(HelperError::Interrupted, true),
                }
                next = input.recv().await;
            }
            let bytes = data.len() as u64;
            let mut all = self.volumes.lock().unwrap();
            all.insert(app.as_str().into(), data);
            Ok(Imported { files: 1, bytes })
        })
    }
}

/// Backups that are set up and go to `bucket`.
pub(crate) async fn backups(
    store: Arc<Store>,
    bucket: Arc<Bucket>,
    disk: Arc<Disk>,
    staging: PathBuf,
) -> Arc<Backups> {
    let key = Arc::new(MasterKey::generate().unwrap());
    let backups = Backups::new(store, key, bucket.clone(), staging, Arc::new(|| 1000));
    let target = BackupTarget::new(TargetFields {
        endpoint: "https://s3.example.com".into(),
        bucket: "kh-backups".into(),
        prefix: None,
        region: None,
        access_key_id: "AKIAEXAMPLE".into(),
    });
    let password = "correct horse battery staple";
    let done = backups.configure(target.unwrap(), "s3cr3t/Access+Key", password);
    done.await.unwrap();
    backups.include_volumes(disk);
    bucket.calls.lock().unwrap().clear();
    backups
}
