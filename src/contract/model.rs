//! A bot file, loaded and checked. Every type here mirrors a section of
//! `docs/contract.md`; that document is the reference for what they mean.

use std::time::Duration;

use regex::Regex;

use super::template::Template;

#[derive(Debug, Clone)]
pub struct Bot {
    pub name: String,
    pub account: String,
    pub listen: Listen,
    pub memory: Memory,
    pub stores: Vec<Store>,
    /// Contacts whose presence the bot follows.
    pub presence: Vec<String>,
    pub handler: Option<Handler>,
    pub on: Vec<EventHandler>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listen {
    pub rules: Vec<ListenRule>,
    pub answers: AnswerMode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListenRule {
    pub scope: Scope,
    pub trigger: Trigger,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    Group(String),
    Groups,
    Contact(String),
    Dm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    All,
    Mention,
    Reply,
    MentionOrReply,
}

/// Saved inside a waiting flow's position, hence serde.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum AnswerMode {
    #[default]
    Trigger,
    Reply,
    Any,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Memory {
    pub mode: MemoryMode,
    pub expire: Option<Expiry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MemoryMode {
    #[default]
    PerUser,
    PerChat,
    Shared,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expiry {
    pub after: Duration,
    pub reply: Option<Template>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Store {
    pub name: String,
    pub indexes: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum Handler {
    Commands(Commands),
    Flow(Block),
    Forward(Forward),
}

#[derive(Debug, Clone)]
pub struct Commands {
    pub prefix: String,
    pub unknown: Unknown,
    pub commands: Vec<Command>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Unknown {
    #[default]
    Ignore,
    Reply(Template),
}

#[derive(Debug, Clone)]
pub struct Command {
    pub name: String,
    pub aliases: Vec<String>,
    pub body: Block,
}

#[derive(Debug, Clone)]
pub struct Forward {
    pub events: Vec<EventKind>,
    pub script: Script,
    pub on_error: Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Script {
    /// Program and arguments, one template per argument: never a shell line.
    pub argv: Vec<Template>,
    pub timeout: Duration,
    pub output: Output,
}

pub const DEFAULT_SCRIPT_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Output {
    #[default]
    Text,
    Json,
}

#[derive(Debug, Clone)]
pub struct EventHandler {
    pub event: EventKind,
    pub body: Block,
    /// For `on "reaction"`: which messages' reactions it takes.
    pub target: ReactionTarget,
}

/// Which reactions an `on "reaction"` takes (docs/contract.md, "on").
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ReactionTarget {
    /// Reactions to this bot's own messages.
    #[default]
    Own,
    /// Reactions to the bot's messages sent with `name="<name>"`.
    Named(String),
    /// Reactions to any message in a listed conversation.
    All,
}

/// Adding an event kind: a variant here, its entry in [`EventKind::ALL`], its
/// template root in the parser's variable table, and a line in the contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EventKind {
    Message,
    Receipt,
    Presence,
    Reaction,
    PollVote,
    Call,
}

impl EventKind {
    pub const ALL: [(Self, &'static str); 6] = [
        (Self::Message, "message"),
        (Self::Receipt, "receipt"),
        (Self::Presence, "presence"),
        (Self::Reaction, "reaction"),
        (Self::PollVote, "poll-vote"),
        (Self::Call, "call"),
    ];

    pub fn name(self) -> &'static str {
        Self::ALL
            .iter()
            .find(|(kind, _)| *kind == self)
            .map_or("", |(_, name)| name)
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .find(|(_, n)| *n == name)
            .map(|(kind, _)| *kind)
    }
}

pub type Block = Vec<Action>;

#[derive(Debug, Clone)]
pub enum Action {
    Reply {
        text: Template,
        /// Names the sent message, for `on "reaction" message="<name>"`.
        name: Option<String>,
    },
    Send {
        text: Template,
        to: Option<Template>,
        name: Option<String>,
    },
    React(Template),
    /// Deletes a message for everyone: the one replied to, or the command.
    DeleteMessage {
        target: MessageTarget,
    },
    /// Removes someone from the group: the one named, else the first one
    /// mentioned, else the author of the message replied to.
    RemoveMember {
        who: Option<Template>,
    },
    /// Sends a sticker made of the message's image or video, or of the one it
    /// replies to.
    Sticker {
        from: MediaSource,
        name: Option<String>,
    },
    Ask {
        question: Template,
        into: String,
        answer: Option<AnswerMode>,
        timeout: Option<Duration>,
    },
    Poll {
        question: Template,
        into: String,
        multiple: bool,
        options: Vec<Template>,
    },
    Set {
        var: String,
        value: Template,
    },
    /// Looks a value up in a table: `"oito" "8"` lines, and `else`.
    Map {
        var: String,
        value: Template,
        /// In file order; the first that matches gives the result.
        cases: Vec<(MapCase, Template)>,
        otherwise: Option<Template>,
        ignore_case: bool,
    },
    /// Adds a number to a variable (an unset one counts as 0).
    Add {
        var: String,
        amount: Template,
    },
    Save {
        store: String,
        key: Template,
        fields: Vec<(String, Template)>,
    },
    /// Changes some fields of an existing record, keeping the others.
    Update {
        store: String,
        key: Template,
        fields: Vec<(String, Template)>,
    },
    Search {
        store: String,
        filters: Vec<(String, Template)>,
        into: String,
        /// `where` lines: comparisons other than equality.
        wheres: Vec<Where>,
    },
    Delete {
        store: String,
        key: Template,
    },
    Run {
        script: Script,
        into: Option<String>,
    },
    Stop,
    If {
        branches: Vec<(Condition, Block)>,
        otherwise: Option<Block>,
    },
    While {
        condition: Condition,
        limit: u32,
        body: Block,
    },
    /// `try { ... }` and its `catch { ... }`: an action in `body` that
    /// fails runs `catch` (with `{{error.message}}`) instead of ending the run.
    Try {
        body: Block,
        catch: Option<Block>,
    },
    For {
        var: String,
        source: ForSource,
        body: Block,
        /// `index="<var>"`: the item's position, from 1.
        index: Option<String>,
    },
}

pub const DEFAULT_WHILE_LIMIT: u32 = 100;

/// A number as people type it: `10`, ` 2.5 `, or `2,5` with a decimal comma.
/// The parser and the flow engine both read numbers through this, so a
/// literal the file accepts is one the comparison can use.
pub fn number(text: &str) -> Option<f64> {
    text.trim().replace(',', ".").parse().ok()
}

/// Which message `delete-message` deletes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageTarget {
    /// The message replied to.
    Quoted,
    /// The message being handled.
    Message,
}

/// Whose media a `sticker` is made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaSource {
    /// The message's own media, else the quoted message's.
    Auto,
    Message,
    Quoted,
}

/// One line of a `map`.
#[derive(Debug, Clone)]
pub enum MapCase {
    /// `"oito" "8"`: the value is this text.
    Is(String),
    /// `when matches=#"..."# "3"`: the value passes this comparison.
    When { op: CompareOp, operand: Template },
}

/// `where "<field>" <op>="<operand>"` in a `search`: the record's field
/// (or `key`) compared the way a condition compares.
#[derive(Debug, Clone)]
pub struct Where {
    pub field: String,
    pub op: CompareOp,
    pub operand: Template,
    pub ignore_case: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForSource {
    Variable(String),
    Literal(Vec<Template>),
}

#[derive(Debug, Clone)]
pub enum Condition {
    Compare {
        value: Template,
        op: CompareOp,
        operand: Template,
        ignore_case: bool,
    },
    Stored {
        store: String,
        key: Template,
    },
    Run(Vec<Template>),
    /// `admin="<who>"` (or `not-admin=`): whether someone is an admin of the
    /// group the run is in.
    Admin {
        who: Template,
        negate: bool,
    },
    All(Vec<Condition>),
    Any(Vec<Condition>),
    None(Vec<Condition>),
}

#[derive(Debug, Clone)]
pub enum CompareOp {
    Equals,
    NotEquals,
    Contains,
    NotContains,
    StartsWith,
    EndsWith,
    /// Compiled at load, so a bad pattern is a load error, not a run failure.
    /// An operand with placeholders is compiled per run instead.
    Matches(Option<Regex>),
    NotMatches(Option<Regex>),
    Gt,
    Gte,
    Lt,
    Lte,
}

impl CompareOp {
    pub const NAMES: [&'static str; 12] = [
        "equals",
        "not-equals",
        "contains",
        "not-contains",
        "starts-with",
        "ends-with",
        "matches",
        "not-matches",
        "gt",
        "gte",
        "lt",
        "lte",
    ];
}
