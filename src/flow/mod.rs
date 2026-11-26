//! Running what a bot file says: templates, conditions, loops, waiting for
//! answers, and the effects (sending, storing, scripts) behind a trait.

pub mod context;
pub mod effects;
pub mod engine;
pub mod output;
pub mod value;

pub use context::Context;
pub use effects::{Effects, OutBody, Outgoing, ScriptCall, ScriptResult, Sent};
pub use engine::{Awaiting, Cursor, Entry, Outcome, Root, Wait};
pub use value::{Record, Value};
