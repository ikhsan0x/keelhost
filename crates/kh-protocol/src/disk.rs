//! Making room on the server's disk: removing a volume (ADR-0030) and
//! images that nothing needs any more (ADR-0031).

use serde::{Deserialize, Serialize};

use crate::{AppName, ImageDigest, ImageRef, VolumeKind};

/// One volume to delete with everything in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DestroyVolume {
    pub app: AppName,
    pub kind: VolumeKind,
}

/// Which images may go. The helper decides for itself which images are
/// candidates at all: its own builds, images without a name, and those in
/// `drop`. An image that a container uses always stays.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CleanImages {
    /// Images to keep although no container uses them, for a rollback: a
    /// build's image id, or the digest an image was pulled by.
    pub keep: Vec<ImageDigest>,
    /// Pulled images that no app wants any more, by digest.
    pub drop: Vec<ImageRef>,
    /// Only count what would go.
    pub dry_run: bool,
}

impl CleanImages {
    /// Together these fit one frame. A panel that must keep more than
    /// `MAX_KEEP` has to give up instead of sending a part.
    pub const MAX_KEEP: usize = 500;
    pub const MAX_DROP: usize = 50;
}
