//! Everything a flow does outside itself. The engine only calls this trait,
//! so it is tested with a fake and runs for real against wamux, SQLite and
//! child processes.

use std::future::Future;
use std::time::Duration;

use std::collections::BTreeMap;

use super::value::{Record, Value};
use crate::event::{Media, MessageRef};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutBody {
    Text(String),
    /// A reaction to the message that started the run.
    React(String),
    Poll {
        question: String,
        options: Vec<String>,
        multiple: bool,
    },
    /// A sticker made of this media.
    Sticker(Box<Media>),
}

/// Something to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    pub body: OutBody,
    /// Quote the message that started the run.
    pub quote: bool,
    /// Another conversation; `None` answers where the event happened.
    pub to: Option<String>,
    /// Wait for WhatsApp to acknowledge it before anything else is sent.
    pub ordered: bool,
    /// A name for the sent message, so reactions to it can be told apart
    /// (`on "reaction" message="<name>"`).
    pub name: Option<String>,
}

impl Outgoing {
    pub fn text(text: String, quote: bool) -> Self {
        Self {
            body: OutBody::Text(text),
            quote,
            to: None,
            ordered: true,
            name: None,
        }
    }
}

/// A message as sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sent {
    pub id: String,
}

/// A script to start: program and arguments, already filled in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptCall {
    pub argv: Vec<String>,
    pub timeout: Duration,
    /// The flow's variables where the script runs, for its stdin.
    pub vars: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptResult {
    /// The exit status; `None` when it was killed (timeout, signal).
    pub status: Option<i32>,
    pub stdout: String,
    /// Shown to the bot's author when the script fails.
    pub stderr: String,
}

pub trait Effects: Send {
    fn send(&mut self, out: Outgoing) -> impl Future<Output = Result<Sent, String>> + Send;

    fn store_get(
        &mut self,
        store: &str,
        key: &str,
    ) -> impl Future<Output = Result<Option<Record>, String>> + Send;

    fn store_put(
        &mut self,
        store: &str,
        key: &str,
        record: Record,
    ) -> impl Future<Output = Result<(), String>> + Send;

    /// Merges `fields` into the record under `key`; `false` when there is
    /// none.
    fn store_update(
        &mut self,
        store: &str,
        key: &str,
        fields: Record,
    ) -> impl Future<Output = Result<bool, String>> + Send;

    fn store_delete(
        &mut self,
        store: &str,
        key: &str,
    ) -> impl Future<Output = Result<(), String>> + Send;

    /// Records whose fields equal every filter, each with its key.
    fn store_search(
        &mut self,
        store: &str,
        filters: &[(String, String)],
    ) -> impl Future<Output = Result<Vec<(String, Record)>, String>> + Send;

    fn run(
        &mut self,
        call: ScriptCall,
    ) -> impl Future<Output = Result<ScriptResult, String>> + Send;

    /// Deletes a message for everyone in its conversation.
    fn delete_message(
        &mut self,
        target: MessageRef,
    ) -> impl Future<Output = Result<(), String>> + Send;

    /// Removes someone from `group`.
    fn remove_member(
        &mut self,
        group: &str,
        who: &str,
    ) -> impl Future<Output = Result<(), String>> + Send;

    /// Whether `who` is an admin of `group`.
    fn is_admin(
        &mut self,
        group: &str,
        who: &str,
    ) -> impl Future<Output = Result<bool, String>> + Send;
}
