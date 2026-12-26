//! Whole volumes on their way between the helper and restic (ADR-0021).
//! The panel only passes the bytes on: it never stores them, and it could
//! not read the files itself.

use kh_protocol::{AppName, LeftOut, VolumeInfo};
use tokio::sync::mpsc::{Receiver, Sender};

use crate::HelperError;
use crate::backup::BoxFuture;

/// What travels between the two sides. A channel that closes before
/// [`Piece::End`] broke off, and what came through it must not be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    Data(Vec<u8>),
    /// All data came through, and its source says that it is complete.
    End,
}

/// How many pieces may wait for the slower side.
pub const PIECES: usize = 8;

/// What [`VolumeTransfer::volumes`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Volumes {
    pub list: Vec<VolumeInfo>,
    /// There are more than the helper lists.
    pub truncated: bool,
}

/// What [`VolumeTransfer::export`] read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exported {
    pub files: u64,
    pub bytes: u64,
    /// Nothing could write to the volume meanwhile.
    pub consistent: bool,
    pub left_out: LeftOut,
}

/// What [`VolumeTransfer::import`] wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Imported {
    pub files: u64,
    pub bytes: u64,
}

/// An import that failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportError {
    pub error: HelperError,
    /// The helper had begun. With `delete_first` the old files are gone;
    /// without it they are untouched in any case.
    pub begun: bool,
}

/// Reads and replaces app volumes. The real one is the helper's client;
/// tests use a fake.
pub trait VolumeTransfer: Send + Sync {
    /// Every volume on this server, also those of deleted apps.
    fn volumes(&self) -> BoxFuture<'_, Result<Volumes, HelperError>>;

    /// Sends the volume as one archive, and [`Piece::End`] once the helper
    /// confirmed that it is complete.
    fn export<'a>(
        &'a self,
        app: &'a AppName,
        out: Sender<Piece>,
    ) -> BoxFuture<'a, Result<Exported, HelperError>>;

    /// Replaces what is in the volume. Nothing happens to it before the
    /// first piece is here.
    fn import<'a>(
        &'a self,
        app: &'a AppName,
        delete_first: bool,
        input: Receiver<Piece>,
    ) -> BoxFuture<'a, Result<Imported, ImportError>>;
}
