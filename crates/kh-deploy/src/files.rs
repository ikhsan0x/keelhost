//! Files in an app's volume, for the panel's file manager (ADR-0017).

use std::future::Future;
use std::pin::Pin;

use kh_protocol::{
    ListDir, MakeDir, OkDetail, Operation, ReadDump, ReadFile, RemovePath, RenamePath, WriteFile,
};

use crate::{Helper, HelperError};

/// The helper operations on files in a volume and on database dumps. The API gets these and not
/// a whole [`Helper`], so it still cannot reach Docker or Caddy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileOp {
    List(ListDir),
    Read(ReadFile),
    /// The newest dump of the app's database, not a file in the volume.
    ReadDump(ReadDump),
    Write(WriteFile),
    MakeDir(MakeDir),
    Rename(RenamePath),
    Remove(RemovePath),
}

impl From<FileOp> for Operation {
    fn from(op: FileOp) -> Self {
        match op {
            FileOp::List(a) => Operation::VolumeListDir(a),
            FileOp::Read(a) => Operation::VolumeReadFile(a),
            FileOp::ReadDump(a) => Operation::DatabaseReadDump(a),
            FileOp::Write(a) => Operation::VolumeWriteFile(a),
            FileOp::MakeDir(a) => Operation::VolumeMakeDir(a),
            FileOp::Rename(a) => Operation::VolumeRename(a),
            FileOp::Remove(a) => Operation::VolumeRemove(a),
        }
    }
}

pub type FileResult = Result<OkDetail, HelperError>;

pub trait FileAccess: Send + Sync {
    fn run(&self, op: FileOp) -> Pin<Box<dyn Future<Output = FileResult> + Send + '_>>;
}

impl<H: Helper> FileAccess for H {
    fn run(&self, op: FileOp) -> Pin<Box<dyn Future<Output = FileResult> + Send + '_>> {
        Box::pin(self.call(op.into()))
    }
}
