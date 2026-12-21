//! Reading an app's runtime logs for the panel (ADR-0016).

use std::future::Future;
use std::pin::Pin;

use kh_protocol::{AppName, LogLine, OkDetail, Operation, ReadLogs};

use crate::{Helper, HelperError};

pub type LogTail = Result<(Vec<LogLine>, bool), HelperError>;

/// The one helper operation the API calls itself instead of through a job.
/// It only reads, so the API gets this and not a whole [`Helper`].
pub trait LogReader: Send + Sync {
    /// The newest lines, oldest first, and whether some were left out.
    fn tail<'a>(
        &'a self,
        app: AppName,
        deployment: u64,
        lines: u16,
    ) -> Pin<Box<dyn Future<Output = LogTail> + Send + 'a>>;
}

impl<H: Helper> LogReader for H {
    fn tail<'a>(
        &'a self,
        app: AppName,
        deployment: u64,
        lines: u16,
    ) -> Pin<Box<dyn Future<Output = LogTail> + Send + 'a>> {
        Box::pin(async move {
            let op = Operation::DockerAppLogs(ReadLogs {
                app,
                deployment,
                lines,
            });
            match self.call(op).await? {
                OkDetail::AppLogs { lines, truncated } => Ok((lines, truncated)),
                _ => Err(HelperError::Protocol(
                    "unexpected answer to docker.app_logs".into(),
                )),
            }
        })
    }
}
