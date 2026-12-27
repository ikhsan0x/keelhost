//! Wire protocol between the non-root panel (`keelhost`) and the root
//! helper (`keelhost-helper`).
//!
//! * Every message carries an explicit protocol version.
//! * Every argument is a validated type: invalid values fail to deserialize,
//!   so the helper never sees a raw string where a hostname is expected.
//! * Frames are length-prefixed (u32, big endian) JSON, capped at
//!   [`MAX_FRAME_LEN`]. Whole volumes follow a frame as raw chunks.
//!
//! This crate is pure (no I/O, no Tokio). Callers own the socket; this
//! crate only turns bytes into messages and back.

mod database;
mod disk;
mod error;
mod files;
mod firewall;
mod frame;
mod message;
mod stream;
mod task;
mod types;

pub use database::{DatabaseEngine, DbPassword, ReadDump, RunCache, RunDatabase};
pub use disk::{CleanImages, DestroyVolume};
pub use error::ProtocolError;
pub use files::{
    FileEntry, FileKind, FileVersion, HexBytes, ListDir, MakeDir, ReadFile, RemovePath, RenamePath,
    VolumePath, WriteFile, WriteMode,
};
pub use firewall::{
    AllowRule, ApplyFirewall, BlockRule, FirewallRules, FirewallState, IpNet, Listening, PortRange,
    ReleaseSsh, RuleNote, SetSshGuard, SshBlock, SshGuardState, Transport, Trial, TrialRef,
};
pub use frame::{FRAME_HEADER_LEN, MAX_FRAME_LEN, decode_len, encode_frame};
pub use message::{
    AppDeployment, AppRef, ApplyRoute, BuildImage, ContainerSample, ContainerState, EnsureVolume,
    ErrorCode, LogLine, LogStream, OkDetail, Operation, Outcome, PROTOCOL_VERSION, PullImage,
    ReadLogs, Request, Response, RouteChange, RunApp, SetPublicApi, VolumeInfo, VolumeKind,
    WebProtection, decode_request, decode_response,
};
pub use stream::{
    END_OF_DATA, ImportVolume, LeftOut, MAX_CHUNK_LEN, chunk_header, decode_chunk_len,
};
pub use task::{RunTask, TaskCommand};
pub use types::{
    AppName, BUILT_IMAGE_REGISTRY, BuildLimits, ContextPath, EnvName, EnvValue, EnvVar, Hostname,
    ImageDigest, ImageRef, Limits, MountPath, Upstream,
};
