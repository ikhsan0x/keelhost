//! `volume.export` and `volume.import`: a whole volume over the
//! connection that asked for it (ADR-0023).
//!
//! One runs at a time. It holds the main lock only where it matters: while
//! a small volume is copied with its app paused, and while an import makes
//! sure that nothing uses the volume.

use std::io::{BufWriter, ErrorKind, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::sync::{MutexGuard, TryLockError};
use std::time::{Duration, Instant};

use kh_protocol::{
    AppName, AppRef, END_OF_DATA, ErrorCode, FRAME_HEADER_LEN, ImportVolume, MAX_CHUNK_LEN,
    OkDetail, Operation, Request, Response, VolumeKind, chunk_header, decode_chunk_len,
};

use super::{OpError, Server, answer, file_err, log, violation, volume_err, write_response};
use crate::archive::{IdBase, Packed, UnpackError, pack};
use crate::dumps::spool;
use crate::files::VolumeFiles;
use crate::invariants;
use crate::peer::PeerCred;
use crate::restore::{self, RestoreError};
use crate::tar::TarError;
use crate::volume::VolumeId;

/// How long the panel may take over one chunk. The data goes to or comes
/// from a bucket far away, and restic retries for up to a quarter hour.
const STALL_LIMIT: Duration = Duration::from_secs(30 * 60);

pub(super) fn is_transfer(op: &Operation) -> bool {
    matches!(op, Operation::VolumeExport(_) | Operation::VolumeImport(_))
}

/// Sends what is written as chunks.
struct ChunkWriter<'a>(&'a mut UnixStream);

impl Write for ChunkWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let chunk = &buf[..buf.len().min(MAX_CHUNK_LEN)];
        if chunk.is_empty() {
            return Ok(0);
        }
        let header = chunk_header(chunk.len()).map_err(std::io::Error::other)?;
        self.0.write_all(&header)?;
        self.0.write_all(chunk)?;
        Ok(chunk.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

/// Reads chunks. A connection that ends before the end of the data is an
/// error, never the end of the data.
struct ChunkReader<'a> {
    stream: &'a mut UnixStream,
    left: usize,
    ended: bool,
}

impl Read for ChunkReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.left == 0 && !self.ended && !buf.is_empty() {
            let mut header = [0u8; FRAME_HEADER_LEN];
            self.stream.read_exact(&mut header)?;
            match decode_chunk_len(header).map_err(std::io::Error::other)? {
                Some(len) => self.left = len,
                None => self.ended = true,
            }
        }
        let want = buf.len().min(self.left);
        if want == 0 {
            return Ok(0);
        }
        let n = self.stream.read(&mut buf[..want])?;
        if n == 0 {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        self.left -= n;
        Ok(n)
    }
}

/// Gives up when a copy takes too long.
struct Until<W> {
    out: W,
    deadline: Instant,
}

impl<W: Write> Write for Until<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if Instant::now() > self.deadline {
            return Err(std::io::Error::new(ErrorKind::TimedOut, "it took too long"));
        }
        self.out.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.out.flush()
    }
}

/// Lets others use the volume again when it is dropped.
struct Restoring<'a>(&'a Server);

impl Drop for Restoring<'_> {
    fn drop(&mut self) {
        *lock(&self.0.restoring) = None;
    }
}

fn lock<T>(mutex: &std::sync::Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn gone(e: std::io::Error) -> OpError {
    (ErrorCode::Internal, format!("the panel went away: {e}"))
}

impl Server {
    /// Serves one transfer. The connection is closed afterwards.
    pub(super) fn transfer(&self, cred: &PeerCred, req: &Request, stream: &mut UnixStream) {
        let result = self.run_transfer(req, stream);
        let _ = write_response(stream, &answer(cred, req, result));
    }

    fn run_transfer(&self, req: &Request, stream: &mut UnixStream) -> Result<OkDetail, OpError> {
        let _one = self.one_at_a_time()?;
        stream
            .set_read_timeout(Some(STALL_LIMIT))
            .and_then(|()| stream.set_write_timeout(Some(STALL_LIMIT)))
            .map_err(gone)?;
        match &req.op {
            Operation::VolumeExport(args) => self.export(req.id, args, stream),
            Operation::VolumeImport(args) => self.import(req.id, args, stream),
            _ => Err((ErrorCode::Internal, "not a transfer".into())),
        }
    }

    fn one_at_a_time(&self) -> Result<MutexGuard<'_, ()>, OpError> {
        let give_up = Instant::now() + self.volumes()?.config().transfer_wait;
        loop {
            match self.transfers.try_lock() {
                Ok(guard) => return Ok(guard),
                Err(TryLockError::Poisoned(e)) => return Ok(e.into_inner()),
                Err(TryLockError::WouldBlock) if Instant::now() < give_up => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(TryLockError::WouldBlock) => {
                    return Err((
                        ErrorCode::Conflict,
                        "another volume is being backed up or restored".into(),
                    ));
                }
            }
        }
    }

    fn export(&self, id: u64, args: &AppRef, stream: &mut UnixStream) -> Result<OkDetail, OpError> {
        invariants::check_transfer(&args.app).map_err(violation)?;
        let volumes = self.volumes()?;
        let volume = VolumeId::new(&args.app, VolumeKind::App);
        let mount = volumes.open_mount(&volume).map_err(volume_err)?;
        if let Err(e) = restore::clean(&mount) {
            log(format_args!("leftovers of a restore: {e}"));
        }
        let files = self.files_of(&args.app)?;
        let ids = volumes.id_base().map_err(volume_err)?;
        write_response(stream, &Response::ok(id, OkDetail::StreamReady)).map_err(gone)?;

        let mut out = BufWriter::with_capacity(MAX_CHUNK_LEN, ChunkWriter(stream));
        let sent = self
            .send_volume(&args.app, &files, ids, &mut out)
            .and_then(|done| out.flush().map(|()| done).map_err(gone));
        // Nothing half-buffered goes out after a failure.
        let (ChunkWriter(stream), _) = out.into_parts();
        // What follows is the answer, whether this went well or not.
        stream.write_all(&END_OF_DATA).map_err(gone)?;
        let (packed, consistent) = sent?;
        Ok(OkDetail::VolumeExported {
            files: packed.files,
            bytes: packed.bytes,
            consistent,
            left_out: packed.left_out,
        })
    }

    /// Returns also whether nothing could write to the volume meanwhile.
    fn send_volume(
        &self,
        app: &AppName,
        files: &VolumeFiles,
        ids: IdBase,
        out: &mut impl Write,
    ) -> Result<(Packed, bool), OpError> {
        if let Some((packed, mut copy)) = self.paused_copy(app, files.root(), ids)? {
            std::io::copy(&mut copy, out).map_err(gone)?;
            return Ok((packed, true));
        }
        // Too large to copy first, or nothing runs. Then it only has to
        // stay like that.
        let idle = || self.docker.volume_users(app).is_ok_and(|u| u.is_empty());
        let before = idle();
        let packed = pack(files.root(), ids, out).map_err(gone)?;
        Ok((packed, before && idle()))
    }

    /// Copies a small volume to the server's disk while the app's
    /// containers are paused, so the copy holds one moment. `None` if there
    /// is nothing to pause, or it is not possible within the limits.
    fn paused_copy(
        &self,
        app: &AppName,
        root: &OwnedFd,
        ids: IdBase,
    ) -> Result<Option<(Packed, std::fs::File)>, OpError> {
        let config = self.volumes()?.config();
        // Nothing starts or stops while this is held.
        let _ops = lock(&self.ops);
        let users = match self.docker.volume_users(app) {
            Ok(users) if users.is_empty() => return Ok(None),
            Ok(users) => users,
            Err(e) => {
                log(format_args!("looking for the app's containers: {e}"));
                return Ok(None);
            }
        };
        let used = (config.used_bytes)(root).map_err(|e| file_err(e.into()))?;
        if used > config.pause_max_bytes {
            return Ok(None);
        }
        let Some(mut copy) = spool(config, used).map_err(volume_err)? else {
            return Ok(None);
        };
        let paused = match self.docker.pause(users) {
            Ok(paused) => paused,
            Err(e) => {
                log(format_args!("pausing {}: {e}", app.as_str()));
                return Ok(None);
            }
        };
        let until = Until {
            out: &mut copy,
            deadline: Instant::now() + config.pause_limit,
        };
        let packed = pack(root, ids, BufWriter::with_capacity(MAX_CHUNK_LEN, until));
        paused.resume().map_err(|e| {
            let app = app.as_str();
            (
                ErrorCode::Upstream,
                format!("{app} was paused for its backup and could not be resumed: {e}"),
            )
        })?;
        match packed.and_then(|packed| Ok((packed, copy.into_reader()?))) {
            Ok(done) => Ok(Some(done)),
            Err(e) => {
                log(format_args!("copying the volume of {}: {e}", app.as_str()));
                Ok(None)
            }
        }
    }

    fn import(
        &self,
        id: u64,
        args: &ImportVolume,
        stream: &mut UnixStream,
    ) -> Result<OkDetail, OpError> {
        invariants::check_transfer(&args.app).map_err(violation)?;
        let volumes = self.volumes()?;
        let volume = VolumeId::new(&args.app, VolumeKind::App);
        let ids = volumes.id_base().map_err(volume_err)?;
        let (_restoring, mount) = {
            // With both locks nothing starts and no file is being changed.
            // From then on `bind_source` refuses.
            let _ops = lock(&self.ops);
            let _files = lock(&self.files);
            let mount = volumes.open_mount(&volume).map_err(volume_err)?;
            let users = self
                .docker
                .volume_users(&args.app)
                .map_err(super::docker_err)?;
            if !users.is_empty() {
                return Err((
                    ErrorCode::Conflict,
                    format!("stop {} first: it uses the volume", args.app.as_str()),
                ));
            }
            *lock(&self.restoring) = Some(args.app.clone());
            (Restoring(self), mount)
        };
        write_response(stream, &Response::ok(id, OkDetail::StreamReady)).map_err(gone)?;
        let input = ChunkReader {
            stream,
            left: 0,
            ended: false,
        };
        let done = restore::replace(&mount, ids, args.delete_first, input).map_err(restore_err)?;
        Ok(OkDetail::VolumeImported {
            files: done.files,
            bytes: done.bytes,
        })
    }
}

fn restore_err(e: RestoreError) -> OpError {
    match e {
        // One that broke off is no failure of the helper.
        RestoreError::Unpack(UnpackError::Archive(TarError::Read(ref error)))
            if error.kind() != ErrorKind::UnexpectedEof =>
        {
            (ErrorCode::Internal, e.to_string())
        }
        RestoreError::Unpack(UnpackError::Archive(_)) => (ErrorCode::Conflict, e.to_string()),
        RestoreError::Unpack(UnpackError::Volume { ref error, .. }) => {
            (file_err_code(error), e.to_string())
        }
        RestoreError::Volume(error) => file_err(error),
    }
}

fn file_err_code(e: &crate::files::FileError) -> ErrorCode {
    match e {
        crate::files::FileError::Io(_) => ErrorCode::Internal,
        _ => ErrorCode::Conflict,
    }
}
