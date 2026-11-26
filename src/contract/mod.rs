//! The bot contract: loading a bot file into a checked [`Bot`].
//!
//! `docs/contract.md` is the reference for the file format; the files in
//! `examples/` are its acceptance tests.

mod error;
pub mod model;
mod parse;
pub mod template;

pub use error::ContractError;
pub use model::Bot;
pub use parse::parse;
