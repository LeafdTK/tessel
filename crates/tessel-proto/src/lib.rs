//! wire types shared by the daemon and every client.
//!
//! rules for this crate:
//! - no tokio, no gpui. it has to compile for a future web/ios client.
//! - every enum that crosses the wire tolerates variants it doesn't know.
//!   never `deny_unknown_fields`.
//! - a session has independent attributes, never a "kind". nothing here may
//!   grow an enum of session types.

pub mod activity;
pub mod agent;
pub mod calendar;
pub mod checks;
pub mod connection;
pub mod design;
pub mod frame;
pub mod ids;
pub mod item;
pub mod keys;
pub mod local;
pub mod look;
pub mod notify;
pub mod procs;
pub mod profile;
pub mod proof;
pub mod browser;
pub mod rpc;
pub mod slack;
pub mod state;
pub mod surface;
pub mod shell;
pub mod task;
pub mod team;
pub mod timing;
pub mod term;
pub mod views;
pub mod workspace;
pub mod workflow;

pub use agent::*;
pub use browser::*;
pub use ids::*;
pub use item::*;
pub use notify::{Notify, QuietHours};
pub use rpc::*;
pub use state::*;
pub use workspace::*;
pub use task::SlackChannel;
pub use workflow::{Choice, Input, InputKind, Options, Pick, Run, RunStep, Step, StepDoes, StepState, Trigger, Workflow};

/// bump major on a breaking wire change, minor on an additive one.
pub const PROTO_MAJOR: u16 = 0;
pub const PROTO_MINOR: u16 = 75;
pub const MIN_CLIENT_MINOR: u16 = 0;

pub const MAIN_AGENT: &str = "Escher";
pub const SUM_UP: &str = "/compact";

/// milliseconds since the unix epoch.
pub type Millis = u64;
