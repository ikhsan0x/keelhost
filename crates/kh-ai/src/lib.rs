//! The assistant (ADR-0025): deterministic runbooks first, an LLM second.
//!
//! - [`facts`]: what the panel knows about the server at one moment.
//! - [`runbooks`]: known problems, found in those facts without any LLM.
//! - [`redact`]: removes secrets from everything before it leaves.
//! - [`provider`]: one adapter for OpenAI-compatible APIs.
//! - [`assistant`]: the conversation, with read-only tools and budgets.
//!
//! Nothing here changes the server. The only thing that comes out besides
//! text is a list of [`StepRequest`]s, which the panel checks, turns into a
//! `kh_core::Plan` and shows to the owner. By construction this crate cannot
//! reach the helper (no dependency on kh-deploy or kh-protocol).

pub mod assistant;
pub mod facts;
mod logs;
pub mod provider;
pub mod redact;
pub mod runbooks;
mod steps;
mod tools;

pub use assistant::{Answer, AskError, Budget, Proposal, Question, Toolbox, ask};
pub use provider::{ChatModel, OpenAiCompatible, ProviderConfig, ProviderError};
pub use redact::Scrubber;
pub use runbooks::{Finding, Report, Severity, examine};
pub use steps::StepRequest;
pub use tools::ReadCall;
