//! `volume.export` and `volume.import`: the panel's side of
//! `kh_protocol::stream`.

use std::future::Future;
use std::time::Duration;

use kh_protocol::{
    AppName, AppRef, END_OF_DATA, FRAME_HEADER_LEN, ImportVolume, MAX_CHUNK_LEN, OkDetail,
    Operation, Request, chunk_header, decode_chunk_len,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::mpsc::{Receiver, Sender};

use super::{Helper, HelperClient, HelperError, protocol, read_answer, unavailable};
use crate::backup::BoxFuture;
use crate::volumes::{Exported, ImportError, Imported, Piece, VolumeTransfer, Volumes};

/// How long the helper may take over one step: finding a quiet moment to
/// copy a volume, or writing the last files to disk and deleting the old.
const STEP_LIMIT: Duration = Duration::from_secs(60 * 60);

async fn within<T>(
    limit: Duration,
    step: impl Future<Output = Result<T, HelperError>>,
) -> Result<T, HelperError> {
    tokio::time::timeout(limit, step)
        .await
        .map_err(|_| HelperError::Unavailable("timed out".into()))?
}

fn unexpected() -> HelperError {
    HelperError::Protocol("unexpected answer".into())
}

/// The next chunk, or `None` at the end of the data.
async fn read_chunk(stream: &mut BufReader<UnixStream>) -> Result<Option<Vec<u8>>, HelperError> {
    let mut header = [0u8; FRAME_HEADER_LEN];
    stream.read_exact(&mut header).await.map_err(unavailable)?;
    let Some(len) = decode_chunk_len(header).map_err(protocol)? else {
        return Ok(None);
    };
    let mut data = vec![0u8; len];
    stream.read_exact(&mut data).await.map_err(unavailable)?;
    Ok(Some(data))
}

async fn write_chunks(stream: &mut BufReader<UnixStream>, data: &[u8]) -> std::io::Result<()> {
    for chunk in data.chunks(MAX_CHUNK_LEN) {
        let header = chunk_header(chunk.len()).map_err(std::io::Error::other)?;
        stream.write_all(&header).await?;
        stream.write_all(chunk).await?;
    }
    Ok(())
}

impl HelperClient {
    /// Asks for a transfer and waits until the helper is ready.
    async fn begin(&self, request: &Request) -> Result<BufReader<UnixStream>, HelperError> {
        within(self.timeout, async {
            let mut stream = BufReader::new(self.send(request).await?);
            match read_answer(&mut stream, request).await? {
                OkDetail::StreamReady => Ok(stream),
                _ => Err(unexpected()),
            }
        })
        .await
    }

    async fn export_volume(
        &self,
        app: &AppName,
        out: Sender<Piece>,
    ) -> Result<Exported, HelperError> {
        let request = self.request(Operation::VolumeExport(AppRef { app: app.clone() }));
        let mut stream = self.begin(&request).await?;
        while let Some(data) = within(STEP_LIMIT, read_chunk(&mut stream)).await? {
            let sent = out.send(Piece::Data(data)).await;
            sent.map_err(|_| HelperError::Interrupted)?;
        }
        // Only this answer says whether what came is a whole volume.
        match within(STEP_LIMIT, read_answer(&mut stream, &request)).await? {
            OkDetail::VolumeExported {
                files,
                bytes,
                consistent,
                left_out,
            } => {
                let sent = out.send(Piece::End).await;
                sent.map_err(|_| HelperError::Interrupted)?;
                Ok(Exported {
                    files,
                    bytes,
                    consistent,
                    left_out,
                })
            }
            _ => Err(unexpected()),
        }
    }

    async fn import_volume(
        &self,
        app: &AppName,
        delete_first: bool,
        mut input: Receiver<Piece>,
        begun: &mut bool,
    ) -> Result<Imported, HelperError> {
        // A backup that cannot be read must not cost the old files.
        let mut next = input.recv().await;
        if !matches!(next, Some(Piece::Data(_))) {
            return Err(HelperError::Interrupted);
        }
        let request = self.request(Operation::VolumeImport(ImportVolume {
            app: app.clone(),
            delete_first,
        }));
        let mut stream = self.begin(&request).await?;
        *begun = true;
        loop {
            let written = match &next {
                Some(Piece::Data(data)) => write_chunks(&mut stream, data).await,
                Some(Piece::End) => stream.write_all(&END_OF_DATA).await,
                // Dropping the connection tells the helper.
                None => return Err(HelperError::Interrupted),
            };
            // The helper gave up. Its answer says why.
            if written.is_err() || next == Some(Piece::End) {
                break;
            }
            next = input.recv().await;
        }
        // What is still on the way is of no use any more.
        drop(input);
        match within(STEP_LIMIT, read_answer(&mut stream, &request)).await? {
            OkDetail::VolumeImported { files, bytes } => Ok(Imported { files, bytes }),
            _ => Err(unexpected()),
        }
    }
}

impl VolumeTransfer for HelperClient {
    fn volumes(&self) -> BoxFuture<'_, Result<Volumes, HelperError>> {
        Box::pin(async {
            match self.call(Operation::VolumeList).await? {
                OkDetail::Volumes { volumes, truncated } => Ok(Volumes {
                    list: volumes,
                    truncated,
                }),
                _ => Err(unexpected()),
            }
        })
    }

    fn export<'a>(
        &'a self,
        app: &'a AppName,
        out: Sender<Piece>,
    ) -> BoxFuture<'a, Result<Exported, HelperError>> {
        Box::pin(self.export_volume(app, out))
    }

    fn import<'a>(
        &'a self,
        app: &'a AppName,
        delete_first: bool,
        input: Receiver<Piece>,
    ) -> BoxFuture<'a, Result<Imported, ImportError>> {
        Box::pin(async move {
            let mut begun = false;
            self.import_volume(app, delete_first, input, &mut begun)
                .await
                .map_err(|error| ImportError { error, begun })
        })
    }
}
