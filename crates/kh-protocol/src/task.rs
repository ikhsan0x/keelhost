//! One-shot task containers (ADR-0018): a command from a schedule, run
//! from the image of the app's live deployment.

use serde::{Deserialize, Serialize};

use crate::{AppName, EnvVar, ImageRef, Limits, MountPath};

/// The program to run and its arguments, exactly as the process gets them.
/// Nothing splits, expands or quotes them on the way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<String>", into = "Vec<String>")]
pub struct TaskCommand(Vec<String>);

impl TaskCommand {
    pub const MAX_ARGS: usize = 32;
    /// Bytes per argument.
    pub const MAX_ARG_LEN: usize = 1024;
    /// Bytes of all arguments together.
    pub const MAX_LEN: usize = 8 * 1024;

    pub fn parse(args: Vec<String>) -> Result<Self, String> {
        let Some(program) = args.first() else {
            return Err("a command needs a program to run".into());
        };
        if program.is_empty() || program.starts_with('-') || program.contains(char::is_whitespace) {
            return Err(
                "the first argument must be a program name, without spaces or a leading dash"
                    .into(),
            );
        }
        if args.len() > Self::MAX_ARGS {
            return Err(format!(
                "a command has at most {} arguments",
                Self::MAX_ARGS
            ));
        }
        if args.iter().any(|a| a.len() > Self::MAX_ARG_LEN)
            || args.iter().map(String::len).sum::<usize>() > Self::MAX_LEN
        {
            return Err(format!(
                "an argument has at most {} bytes, and all of them at most {}",
                Self::MAX_ARG_LEN,
                Self::MAX_LEN
            ));
        }
        if args.iter().any(|a| a.contains(char::is_control)) {
            return Err("arguments cannot contain control characters".into());
        }
        Ok(Self(args))
    }

    /// The program and its arguments. Never empty.
    pub fn args(&self) -> &[String] {
        &self.0
    }
}

impl TryFrom<Vec<String>> for TaskCommand {
    type Error = String;
    fn try_from(args: Vec<String>) -> Result<Self, Self::Error> {
        Self::parse(args)
    }
}

impl From<TaskCommand> for Vec<String> {
    fn from(command: TaskCommand) -> Self {
        command.0
    }
}

/// Runs one command to its end and reports how it went. Like
/// [`RunApp`](crate::RunApp) there is no field that could weaken the
/// container, and unlike it none for a port: a task is never reachable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunTask {
    pub app: AppName,
    /// The schedule's number. The helper derives the container name from
    /// it, so one schedule can never run twice at the same time.
    pub schedule: u64,
    /// Must be pinned by digest, like the live deployment's.
    pub image: ImageRef,
    pub command: TaskCommand,
    /// The helper stops the task after this long.
    pub timeout_secs: u32,
    pub limits: Limits,
    pub env: Vec<EnvVar>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<MountPath>,
}

impl RunTask {
    pub const TIMEOUT_SECS: std::ops::RangeInclusive<u32> = 10..=3600;
    /// Tasks the helper runs at the same time. Each may use the app's full
    /// limits, next to the app itself.
    pub const MAX_RUNNING: usize = 2;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<TaskCommand, String> {
        TaskCommand::parse(args.iter().map(|a| (*a).to_owned()).collect())
    }

    #[test]
    fn commands_are_argument_lists() {
        let c = parse(&["php", "artisan", "schedule:run", "", "a b; $(c) | d"]).unwrap();
        assert_eq!(c.args().len(), 5);
        assert_eq!(c.args()[4], "a b; $(c) | d");
        assert!(parse(&["/usr/bin/node"]).is_ok());
        for bad in [
            &[][..],
            &[""],
            &["--rm"],
            &["php artisan"],
            &["php", "a\nb"],
            &["php", "a\0b"],
            &["php", "\u{1b}[31m"],
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn commands_are_bounded() {
        let long = "x".repeat(TaskCommand::MAX_ARG_LEN);
        assert!(parse(&["a", &long]).is_ok());
        assert!(parse(&["a", &format!("{long}x")]).is_err());
        assert!(parse(&[&["a"][..], &[long.as_str(); 8]].concat()).is_err());
        assert!(parse(&["a"; TaskCommand::MAX_ARGS]).is_ok());
        assert!(parse(&["a"; TaskCommand::MAX_ARGS + 1]).is_err());
        assert!(serde_json::from_str::<TaskCommand>(r#""php artisan""#).is_err());
        assert!(serde_json::from_str::<TaskCommand>("[]").is_err());
    }
}
