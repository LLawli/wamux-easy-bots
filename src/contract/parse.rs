//! Walks a KDL document into a [`Bot`]. Every problem is collected instead of
//! stopping at the first, so one load shows the author all of them.

use std::collections::HashSet;
use std::time::Duration;

use kdl::{KdlDocument, KdlEntry, KdlError, KdlNode, KdlValue};
use regex::{Regex, RegexBuilder};

use super::error::ContractError;
use super::model::{
    Action, AnswerMode, Block, Bot, Command, Commands, CompareOp, Condition,
    DEFAULT_SCRIPT_TIMEOUT, DEFAULT_WHILE_LIMIT, EventHandler, EventKind, Expiry, ForSource,
    Forward, Handler, Listen, ListenRule, MapCase, MediaSource, Memory, MemoryMode, MessageTarget,
    Output, ReactionTarget, Scope, Script, Store, Trigger, Unknown, Where,
};
use super::template::{Path, Template};

/// Loads a bot file. On failure, every problem found, in file order.
pub fn parse(source: &str) -> Result<Bot, Vec<ContractError>> {
    let doc = KdlDocument::parse_v2(source).map_err(|e| syntax_errors(&e))?;
    let mut parser = Parser::default();
    let bot = parser.document(&doc);
    if parser.errors.is_empty() {
        bot.ok_or_else(|| vec![ContractError::new(0, 0, "the file has no bot")])
    } else {
        parser.errors.sort_by_key(|e| e.offset);
        Err(parser.errors)
    }
}

fn syntax_errors(err: &KdlError) -> Vec<ContractError> {
    let mut out: Vec<ContractError> = err
        .diagnostics
        .iter()
        .map(|d| {
            let mut message = d
                .message
                .clone()
                .unwrap_or_else(|| "invalid KDL".to_owned());
            if let Some(help) = &d.help {
                message = format!("{message} ({help})");
            }
            ContractError::new(d.span.offset(), d.span.len(), message)
        })
        .collect();
    if out.is_empty() {
        out.push(ContractError::new(0, 0, "the file is not valid KDL"));
    }
    out
}

type Span = (usize, usize);

fn node_span(node: &KdlNode) -> Span {
    let s = node.name().span();
    (s.offset(), s.len())
}

fn entry_span(entry: &KdlEntry) -> Span {
    let s = entry.span();
    (s.offset(), s.len())
}

fn name(node: &KdlNode) -> &str {
    node.name().value()
}

const BOT_CHILDREN: &[&str] = &[
    "account", "listen", "memory", "store", "presence", "commands", "flow", "forward", "events",
    "on",
];
const LISTEN_CHILDREN: &[&str] = &["group", "groups", "contact", "dm", "answers"];
const ACTIONS: &[&str] = &[
    "reply",
    "send",
    "react",
    "sticker",
    "delete-message",
    "remove-member",
    "ask",
    "poll",
    "try",
    "catch",
    "set",
    "add",
    "map",
    "save",
    "update",
    "search",
    "delete",
    "run",
    "stop",
    "if",
    "else-if",
    "else",
    "while",
    "for",
];
const COMBINATORS: &[&str] = &["all", "any", "none"];
const CONDITION_USAGE: &str = "a condition is `\"<value>\" <operator>=\"<operand>\"`, \
    `stored=\"<store>\" key=\"<key>\"`, `admin=\"<who>\"`, `run \"<program>\" ...`, or `all`/`any`/`none` with `check` lines";

const TRIGGERS: &[(&str, Trigger)] = &[
    ("all", Trigger::All),
    ("mention", Trigger::Mention),
    ("reply", Trigger::Reply),
    ("mention-or-reply", Trigger::MentionOrReply),
];
const ANSWER_MODES: &[(&str, AnswerMode)] = &[
    ("trigger", AnswerMode::Trigger),
    ("reply", AnswerMode::Reply),
    ("any", AnswerMode::Any),
];
const MESSAGE_TARGETS: &[(&str, MessageTarget)] = &[
    ("quoted", MessageTarget::Quoted),
    ("message", MessageTarget::Message),
];
const MEDIA_SOURCES: &[(&str, MediaSource)] = &[
    ("message", MediaSource::Message),
    ("quoted", MediaSource::Quoted),
];
const MEMORY_MODES: &[(&str, MemoryMode)] = &[
    ("per-user", MemoryMode::PerUser),
    ("per-chat", MemoryMode::PerChat),
    ("shared", MemoryMode::Shared),
];
const OUTPUTS: &[(&str, Output)] = &[("text", Output::Text), ("json", Output::Json)];

/// Template roots that always exist, with their fields.
const BASE_ROOTS: &[(&str, &[&str])] = &[
    ("sender", &["lid", "phone", "name"]),
    ("chat", &["jid", "kind"]),
    ("bot", &["name", "account"]),
];
/// Template roots that exist only while handling one kind of event.
const EVENT_ROOTS: &[(&str, EventKind, &[&str])] = &[
    (
        "message",
        EventKind::Message,
        &[
            "id",
            "text",
            "full-text",
            "mentions",
            "media.kind",
            "media.mime",
            "media.seconds",
            "quoted.id",
            "quoted.sender",
            "quoted.media.kind",
            "quoted.media.mime",
            "quoted.media.seconds",
        ],
    ),
    (
        "reaction",
        EventKind::Reaction,
        &["emoji", "target-id", "message"],
    ),
    ("vote", EventKind::PollVote, &["options"]),
    ("presence", EventKind::Presence, &["jid", "online", "state"]),
    ("receipt", EventKind::Receipt, &["type", "message-ids"]),
    ("call", EventKind::Call, &["from", "action"]),
];

const MAX_POLL_OPTIONS: usize = 12;

/// What a template may refer to at one point of a flow.
#[derive(Clone)]
struct VarScope {
    vars: HashSet<String>,
    events: Vec<EventKind>,
    /// Inside a `command`, where `{{command.name}}` and `{{command.args}}` exist.
    command: bool,
}

/// The fields of `{{command.*}}`.
const COMMAND_FIELDS: &[&str] = &["name", "args"];

impl VarScope {
    fn new(events: Vec<EventKind>) -> Self {
        Self {
            vars: HashSet::new(),
            events,
            command: false,
        }
    }

    fn declare(&mut self, var: String) -> String {
        self.vars.insert(var.clone());
        var
    }
}

struct Entries<'a> {
    args: Vec<&'a KdlEntry>,
    props: Vec<(&'a str, &'a KdlEntry)>,
}

impl<'a> Entries<'a> {
    fn prop(&self, name: &str) -> Option<&'a KdlEntry> {
        self.props.iter().find(|(n, _)| *n == name).map(|(_, e)| *e)
    }
}

#[derive(Default)]
struct Parser {
    errors: Vec<ContractError>,
    stores: HashSet<String>,
}

impl Parser {
    fn err(&mut self, (offset, len): Span, message: impl Into<String>) {
        self.errors.push(ContractError::new(offset, len, message));
    }

    // ---- document and bot ----

    fn document(&mut self, doc: &KdlDocument) -> Option<Bot> {
        let mut bots = Vec::new();
        for node in doc.nodes() {
            if name(node) == "bot" {
                bots.push(node);
            } else {
                self.err(
                    node_span(node),
                    format!("`{}` cannot be at the top of the file: everything goes inside `bot \"<name>\" {{ }}`", name(node)),
                );
            }
        }
        for extra in bots.iter().skip(1) {
            self.err(
                node_span(extra),
                "one bot per file: move this one to a file of its own",
            );
        }
        let Some(first) = bots.first() else {
            self.err((0, 0), "the file has no `bot \"<name>\" { }`");
            return None;
        };
        self.bot(first)
    }

    fn bot(&mut self, node: &KdlNode) -> Option<Bot> {
        let usage = "bot \"<name>\" { ... }";
        let e = self.entries(node, Some(&[]));
        let bot_name = self.bot_name(node, &e, usage);
        let body = self.children(node, usage)?;

        // Sections refer to stores and to the forwarded events, so those are
        // read first, wherever they are in the file.
        let stores = self.stores(body);
        let events_node = body.nodes().iter().find(|n| name(n) == "events");
        let events = events_node.map_or_else(|| vec![EventKind::Message], |n| self.events(n));

        let mut seen = HashSet::new();
        let mut parts = BotParts::default();
        for child in body.nodes() {
            let key = name(child);
            let repeatable = matches!(key, "store" | "on");
            if BOT_CHILDREN.contains(&key) && !repeatable && !seen.insert(key) {
                self.err(node_span(child), format!("`{key}` appears more than once"));
                continue;
            }
            self.bot_child(child, &events, &mut parts);
        }
        for (required, what) in [
            ("account", "account \"<wamux account>\""),
            ("listen", "listen { ... }"),
        ] {
            if !seen.contains(required) {
                self.err(node_span(node), format!("the bot has no `{what}`"));
            }
        }
        let handler_kinds = ["commands", "flow", "forward"];
        if handler_kinds.iter().filter(|k| seen.contains(*k)).count() > 1 {
            self.err(
                node_span(node),
                "a bot has only one of `commands`, `flow` or `forward`",
            );
        }
        if !handler_kinds.iter().any(|k| seen.contains(k)) && parts.on.is_empty() {
            self.err(
                node_span(node),
                "the bot does nothing: add `commands`, `flow`, `forward` or an `on`",
            );
        }
        if let Some(n) = events_node
            && !seen.contains("forward")
        {
            self.err(
                node_span(n),
                "`events` only applies to `forward`; other bots use `on \"<event>\" { }`",
            );
        }
        self.check_presence(node, &parts);

        Some(Bot {
            name: bot_name?,
            account: parts.account?,
            listen: parts.listen?,
            memory: parts.memory.unwrap_or_default(),
            stores,
            presence: parts.presence,
            handler: parts.handler,
            on: parts.on,
        })
    }

    fn bot_child(&mut self, child: &KdlNode, events: &[EventKind], parts: &mut BotParts) {
        match name(child) {
            "account" => parts.account = self.one_text(child, "account \"<wamux account>\""),
            "listen" => parts.listen = self.listen(child),
            "memory" => parts.memory = self.memory(child),
            "presence" => parts.presence = self.presence(child),
            "commands" => parts.handler = self.commands(child).map(Handler::Commands),
            "flow" => parts.handler = self.flow(child).map(Handler::Flow),
            "forward" => parts.handler = self.forward(child, events).map(Handler::Forward),
            "on" => {
                if let Some(handler) = self.on(child) {
                    // Reactions may have one handler per target; other
                    // events one handler each.
                    if parts
                        .on
                        .iter()
                        .any(|h| h.event == handler.event && h.target == handler.target)
                    {
                        self.err(
                            node_span(child),
                            format!(
                                "`on \"{}\"` appears more than once for the same messages",
                                handler.event.name()
                            ),
                        );
                    } else {
                        parts.on.push(handler);
                    }
                }
            }
            "store" | "events" => {}
            _ => self.unknown_node(child, BOT_CHILDREN),
        }
    }

    fn check_presence(&mut self, node: &KdlNode, parts: &BotParts) {
        let handles = parts.on.iter().any(|h| h.event == EventKind::Presence);
        if handles && parts.presence.is_empty() {
            self.err(
                node_span(node),
                "`on \"presence\"` needs `presence { contact \"<who>\" }`: WhatsApp only reports the contacts the bot follows",
            );
        }
        if !handles && !parts.presence.is_empty() {
            self.err(
                node_span(node),
                "`presence` follows contacts but there is no `on \"presence\"` to handle them",
            );
        }
    }

    fn bot_name(&mut self, node: &KdlNode, e: &Entries, usage: &str) -> Option<String> {
        if !self.expect_args(node, e, 1, usage) {
            return None;
        }
        let entry = e.args[0];
        let value = self.text(entry)?;
        let valid = !value.is_empty()
            && value
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        if !valid {
            self.err(
                entry_span(entry),
                format!("bot name `{value}`: use lowercase letters, digits and `-`"),
            );
            return None;
        }
        Some(value)
    }

    fn stores(&mut self, body: &KdlDocument) -> Vec<Store> {
        let mut stores = Vec::new();
        for node in body.nodes().iter().filter(|n| name(n) == "store") {
            let Some(store) = self.store(node) else {
                continue;
            };
            if self.stores.insert(store.name.clone()) {
                stores.push(store);
            } else {
                self.err(
                    node_span(node),
                    format!("store `{}` is declared twice", store.name),
                );
            }
        }
        stores
    }

    fn store(&mut self, node: &KdlNode) -> Option<Store> {
        let usage = "store \"<name>\" { index \"<field>\" }";
        let e = self.entries(node, Some(&[]));
        if !self.expect_args(node, &e, 1, usage) {
            return None;
        }
        let store_name = self.name_value(e.args[0])?;
        let mut indexes: Vec<String> = Vec::new();
        for child in nodes_of(node.children()) {
            if name(child) != "index" {
                self.unknown_node(child, &["index"]);
                continue;
            }
            let Some(field) = self.one_name(child, "index \"<field>\"") else {
                continue;
            };
            if indexes.contains(&field) {
                self.err(node_span(child), format!("`{field}` is indexed twice"));
            } else {
                indexes.push(field);
            }
        }
        Some(Store {
            name: store_name,
            indexes,
        })
    }

    fn events(&mut self, node: &KdlNode) -> Vec<EventKind> {
        let e = self.entries(node, Some(&[]));
        self.no_children(node);
        if e.args.is_empty() {
            self.err(
                node_span(node),
                "`events` lists at least one event, like `events \"message\"`",
            );
        }
        let mut out = Vec::new();
        for entry in &e.args {
            if let Some(kind) = self.event_kind(entry)
                && !out.contains(&kind)
            {
                out.push(kind);
            }
        }
        out
    }

    fn event_kind(&mut self, entry: &KdlEntry) -> Option<EventKind> {
        let options: Vec<(&str, EventKind)> =
            EventKind::ALL.iter().map(|(k, n)| (*n, *k)).collect();
        self.keyword(entry, &options)
    }

    // ---- sections ----

    fn listen(&mut self, node: &KdlNode) -> Option<Listen> {
        let e = self.entries(node, Some(&[]));
        self.expect_args(node, &e, 0, "listen { ... }");
        let body = self.children(node, "listen { group \"<jid>\" ... }")?;
        let mut rules: Vec<ListenRule> = Vec::new();
        let mut answers = None;
        for child in body.nodes() {
            let rule = match name(child) {
                "group" => self
                    .listen_rule(child, true, Trigger::MentionOrReply)
                    .map(|(t, trigger)| (Scope::Group(t.unwrap_or_default()), trigger)),
                "groups" => self
                    .listen_rule(child, false, Trigger::MentionOrReply)
                    .map(|(_, trigger)| (Scope::Groups, trigger)),
                "contact" => self
                    .listen_rule(child, true, Trigger::All)
                    .map(|(t, trigger)| (Scope::Contact(t.unwrap_or_default()), trigger)),
                "dm" => self
                    .listen_rule(child, false, Trigger::All)
                    .map(|(_, trigger)| (Scope::Dm, trigger)),
                "answers" => {
                    if answers.is_some() {
                        self.err(node_span(child), "`answers` appears more than once");
                    }
                    answers = self.one_keyword(child, "answers trigger|reply|any", ANSWER_MODES);
                    continue;
                }
                _ => {
                    self.unknown_node(child, LISTEN_CHILDREN);
                    continue;
                }
            };
            let Some((scope, trigger)) = rule else {
                continue;
            };
            if rules.iter().any(|r| r.scope == scope) {
                self.err(node_span(child), "this conversation is already listed");
            } else {
                rules.push(ListenRule { scope, trigger });
            }
        }
        if rules.is_empty() {
            self.err(
                node_span(node),
                "`listen` lists no conversation: add `group`, `groups`, `contact` or `dm`",
            );
        }
        Some(Listen {
            rules,
            answers: answers.unwrap_or_default(),
        })
    }

    fn listen_rule(
        &mut self,
        node: &KdlNode,
        with_target: bool,
        default: Trigger,
    ) -> Option<(Option<String>, Trigger)> {
        let e = self.entries(node, Some(&["trigger"]));
        self.no_children(node);
        let usage = if with_target {
            format!("{} \"<who>\" trigger=...", name(node))
        } else {
            format!("{} trigger=...", name(node))
        };
        if !self.expect_args(node, &e, usize::from(with_target), &usage) {
            return None;
        }
        let target = if with_target {
            Some(self.text(e.args[0])?)
        } else {
            None
        };
        let trigger = match e.prop("trigger") {
            Some(entry) => self.keyword(entry, TRIGGERS)?,
            None => default,
        };
        Some((target, trigger))
    }

    fn memory(&mut self, node: &KdlNode) -> Option<Memory> {
        let e = self.entries(node, Some(&[]));
        if !self.expect_args(node, &e, 1, "memory per-user|per-chat|shared") {
            return None;
        }
        let mode = self.keyword(e.args[0], MEMORY_MODES)?;
        let mut expire = None;
        for child in nodes_of(node.children()) {
            if name(child) != "expire-after" {
                self.unknown_node(child, &["expire-after"]);
                continue;
            }
            if expire.is_some() {
                self.err(node_span(child), "`expire-after` appears more than once");
                continue;
            }
            let e = self.entries(child, Some(&["reply"]));
            self.no_children(child);
            if !self.expect_args(child, &e, 1, "expire-after \"15m\" reply=\"<text>\"") {
                continue;
            }
            let after = self.duration(e.args[0]);
            // No event is being handled when a position expires.
            let mut scope = VarScope::new(Vec::new());
            let reply = e.prop("reply").and_then(|r| self.template(r, &mut scope));
            expire = after.map(|after| Expiry { after, reply });
        }
        Some(Memory { mode, expire })
    }

    fn presence(&mut self, node: &KdlNode) -> Vec<String> {
        let e = self.entries(node, Some(&[]));
        self.expect_args(node, &e, 0, "presence { contact \"<who>\" }");
        let mut contacts: Vec<String> = Vec::new();
        for child in nodes_of(node.children()) {
            if name(child) != "contact" {
                self.unknown_node(child, &["contact"]);
                continue;
            }
            if let Some(contact) = self.one_text(child, "contact \"<who>\"")
                && !contacts.contains(&contact)
            {
                contacts.push(contact);
            }
        }
        if contacts.is_empty() {
            self.err(node_span(node), "`presence` lists no contact");
        }
        contacts
    }

    fn commands(&mut self, node: &KdlNode) -> Option<Commands> {
        let e = self.entries(node, Some(&["prefix"]));
        self.expect_args(node, &e, 0, "commands prefix=\"!\" { ... }");
        let prefix = match e.prop("prefix") {
            Some(entry) => self.prefix(entry)?,
            None => "!".to_owned(),
        };
        let body = self.children(node, "commands { command \"<name>\" { ... } }")?;
        let mut unknown = None;
        let mut commands: Vec<Command> = Vec::new();
        for child in body.nodes() {
            match name(child) {
                "unknown" => {
                    if unknown.is_some() {
                        self.err(node_span(child), "`unknown` appears more than once");
                    }
                    unknown = self.unknown_policy(child, &[EventKind::Message]);
                }
                "command" => {
                    let Some(command) = self.command(child) else {
                        continue;
                    };
                    let taken = std::iter::once(&command.name)
                        .chain(&command.aliases)
                        .find(|n| {
                            commands
                                .iter()
                                .any(|c| c.name == **n || c.aliases.contains(n))
                        });
                    if let Some(taken) = taken {
                        self.err(
                            node_span(child),
                            format!("command `{taken}` is already used"),
                        );
                    } else {
                        commands.push(command);
                    }
                }
                _ => self.unknown_node(child, &["command", "unknown"]),
            }
        }
        if commands.is_empty() {
            self.err(
                node_span(node),
                "`commands` has no `command \"<name>\" { }`",
            );
        }
        Some(Commands {
            prefix,
            unknown: unknown.unwrap_or_default(),
            commands,
        })
    }

    fn prefix(&mut self, entry: &KdlEntry) -> Option<String> {
        let prefix = self.text(entry)?;
        if prefix.is_empty() || prefix.chars().any(char::is_whitespace) {
            self.err(
                entry_span(entry),
                "the prefix is one or more characters with no spaces, like \"!\"",
            );
            return None;
        }
        Some(prefix)
    }

    fn command(&mut self, node: &KdlNode) -> Option<Command> {
        let usage = "command \"<name>\" { ... }";
        let e = self.entries(node, Some(&["alias"]));
        if !self.expect_args(node, &e, 1, usage) {
            return None;
        }
        let command_name = self.name_value(e.args[0]);
        let aliases = match e.prop("alias") {
            Some(entry) => vec![self.name_value(entry)?],
            None => Vec::new(),
        };
        let children = self.children(node, usage)?;
        let mut scope = VarScope::new(vec![EventKind::Message]);
        scope.command = true;
        let body = self.block(Some(children), &mut scope);
        Some(Command {
            name: command_name?,
            aliases,
            body,
        })
    }

    /// `unknown` and `on-error`: `ignore`, or `reply="<text>"`.
    fn unknown_policy(&mut self, node: &KdlNode, events: &[EventKind]) -> Option<Unknown> {
        let usage = format!("{} ignore` or `{} reply=\"<text>\"", name(node), name(node));
        let e = self.entries(node, Some(&["reply"]));
        self.no_children(node);
        match (e.args.as_slice(), e.prop("reply")) {
            ([], Some(reply)) => {
                let mut scope = VarScope::new(events.to_vec());
                self.template(reply, &mut scope).map(Unknown::Reply)
            }
            ([arg], None) => self
                .keyword(arg, &[("ignore", ())])
                .map(|()| Unknown::Ignore),
            _ => {
                self.err(node_span(node), format!("expected `{usage}`"));
                None
            }
        }
    }

    fn flow(&mut self, node: &KdlNode) -> Option<Block> {
        let e = self.entries(node, Some(&[]));
        self.expect_args(node, &e, 0, "flow { ... }");
        let children = self.children(node, "flow { ... }")?;
        let mut scope = VarScope::new(vec![EventKind::Message]);
        Some(self.block(Some(children), &mut scope))
    }

    fn forward(&mut self, node: &KdlNode, events: &[EventKind]) -> Option<Forward> {
        let e = self.entries(node, Some(&[]));
        self.expect_args(node, &e, 0, "forward { run ... }");
        let body = self.children(node, "forward { run \"<program>\" ... }")?;
        let mut scope = VarScope::new(events.to_vec());
        let (mut argv, mut timeout, mut output, mut on_error) = (None, None, None, None);
        for child in body.nodes() {
            let key = name(child);
            let already = match key {
                "run" => argv.is_some(),
                "timeout" => timeout.is_some(),
                "output" => output.is_some(),
                "on-error" => on_error.is_some(),
                _ => {
                    self.unknown_node(child, &["run", "timeout", "output", "on-error"]);
                    continue;
                }
            };
            if already {
                self.err(node_span(child), format!("`{key}` appears more than once"));
                continue;
            }
            match key {
                "run" => {
                    let e = self.entries(child, Some(&[]));
                    self.no_children(child);
                    argv = self.argv(child, &e.args, &mut scope);
                }
                "timeout" => timeout = self.one_duration(child, "timeout \"10s\""),
                "output" => output = self.one_keyword(child, "output \"text\"|\"json\"", OUTPUTS),
                _ => on_error = self.unknown_policy(child, events),
            }
        }
        if argv.is_none() && !body.nodes().iter().any(|n| name(n) == "run") {
            self.err(node_span(node), "`forward` needs `run \"<program>\" ...`");
        }
        Some(Forward {
            events: events.to_vec(),
            script: Script {
                argv: argv?,
                timeout: timeout.unwrap_or(DEFAULT_SCRIPT_TIMEOUT),
                output: output.unwrap_or_default(),
            },
            on_error: on_error.unwrap_or_default(),
        })
    }

    fn on(&mut self, node: &KdlNode) -> Option<EventHandler> {
        let usage = "on \"<event>\" { ... }";
        let e = self.entries(node, Some(&["message", "scope"]));
        if !self.expect_args(node, &e, 1, usage) {
            return None;
        }
        let event = self.event_kind(e.args[0])?;
        let target = self.reaction_target(node, &e, event)?;
        let children = self.children(node, usage)?;
        let mut scope = VarScope::new(vec![event]);
        let body = self.block(Some(children), &mut scope);
        Some(EventHandler {
            event,
            body,
            target,
        })
    }

    fn reaction_target(
        &mut self,
        node: &KdlNode,
        e: &Entries,
        event: EventKind,
    ) -> Option<ReactionTarget> {
        match (e.prop("message"), e.prop("scope")) {
            (None, None) => Some(ReactionTarget::Own),
            _ if event != EventKind::Reaction => {
                self.err(
                    node_span(node),
                    "only `on \"reaction\"` takes `message=` or `scope=`",
                );
                None
            }
            (Some(_), Some(_)) => {
                self.err(
                    node_span(node),
                    "`message=` already picks the messages; it does not go with `scope=`",
                );
                None
            }
            (Some(message), None) => self.name_value(message).map(ReactionTarget::Named),
            (None, Some(scope)) => {
                self.keyword(scope, &[("all", true), ("bot", false)])
                    .map(|all| {
                        if all {
                            ReactionTarget::All
                        } else {
                            ReactionTarget::Own
                        }
                    })
            }
        }
    }

    // ---- blocks and actions ----

    fn block(&mut self, doc: Option<&KdlDocument>, scope: &mut VarScope) -> Block {
        let mut out: Block = Vec::new();
        // Whether `else-if`/`else` may attach to the last action.
        let mut chain_open = false;
        // Whether `catch` may attach to the last action.
        let mut try_open = false;
        for node in nodes_of(doc) {
            match name(node) {
                "if" => {
                    let (guarded, _) = self.guarded(node, scope, &[]);
                    out.push(Action::If {
                        branches: guarded.into_iter().collect(),
                        otherwise: None,
                    });
                    chain_open = true;
                    try_open = false;
                }
                "try" => {
                    let e = self.entries(node, Some(&[]));
                    self.expect_args(node, &e, 0, "try { ... }");
                    let body = self
                        .children(node, "try { ... }")
                        .map_or_else(Vec::new, |c| self.block(Some(c), scope));
                    out.push(Action::Try { body, catch: None });
                    try_open = true;
                    chain_open = false;
                }
                "catch" => {
                    let e = self.entries(node, Some(&[]));
                    self.expect_args(node, &e, 0, "catch { ... }");
                    // `{{error.message}}` exists from here on.
                    scope.vars.insert("error".to_owned());
                    let body = self
                        .children(node, "catch { ... }")
                        .map(|c| self.block(Some(c), scope));
                    match (try_open, out.last_mut()) {
                        (true, Some(Action::Try { catch, .. })) => *catch = body,
                        _ => self.err(node_span(node), "`catch` must come right after a `try`"),
                    }
                    try_open = false;
                }
                "else-if" => {
                    let (guarded, _) = self.guarded(node, scope, &[]);
                    match (chain_open, out.last_mut()) {
                        (true, Some(Action::If { branches, .. })) => branches.extend(guarded),
                        _ => self.err(
                            node_span(node),
                            "`else-if` must come right after an `if` or `else-if`",
                        ),
                    }
                }
                "else" => {
                    let e = self.entries(node, Some(&[]));
                    self.expect_args(node, &e, 0, "else { ... }");
                    let body = self
                        .children(node, "else { ... }")
                        .map(|c| self.block(Some(c), scope));
                    match (chain_open, out.last_mut()) {
                        (true, Some(Action::If { otherwise, .. })) => *otherwise = body,
                        _ => self.err(
                            node_span(node),
                            "`else` must come right after an `if` or `else-if`",
                        ),
                    }
                    chain_open = false;
                }
                _ => {
                    chain_open = false;
                    try_open = false;
                    if let Some(action) = self.action(node, scope) {
                        out.push(action);
                    }
                }
            }
        }
        out
    }

    fn action(&mut self, node: &KdlNode, scope: &mut VarScope) -> Option<Action> {
        match name(node) {
            "reply" => self.reply(node, scope),
            "react" => self.text_action(node, scope).map(Action::React),
            "sticker" => self.sticker(node, scope),
            "delete-message" => self.delete_message(node, scope),
            "remove-member" => self.remove_member(node, scope),
            "send" => self.send(node, scope),
            "ask" => self.ask(node, scope),
            "poll" => self.poll(node, scope),
            "set" => self.set(node, scope),
            "add" => self.add(node, scope),
            "map" => self.map(node, scope),
            "save" => self.save(node, scope, false),
            "update" => self.save(node, scope, true),
            "search" => self.search(node, scope),
            "delete" => self.delete(node, scope),
            "run" => self.run(node, scope),
            "stop" => {
                let e = self.entries(node, Some(&[]));
                self.no_children(node);
                self.expect_args(node, &e, 0, "stop")
                    .then_some(Action::Stop)
            }
            "while" => self.while_loop(node, scope),
            "for" => self.for_loop(node, scope),
            _ => {
                self.unknown_node(node, ACTIONS);
                None
            }
        }
    }

    fn text_action(&mut self, node: &KdlNode, scope: &mut VarScope) -> Option<Template> {
        let e = self.entries(node, Some(&[]));
        self.no_children(node);
        let usage = format!("{} \"<text>\"", name(node));
        if !self.expect_args(node, &e, 1, &usage) {
            return None;
        }
        self.template(e.args[0], scope)
    }

    fn reply(&mut self, node: &KdlNode, scope: &mut VarScope) -> Option<Action> {
        let e = self.entries(node, Some(&["name"]));
        self.no_children(node);
        if !self.expect_args(node, &e, 1, "reply \"<text>\" name=\"<name>\"") {
            return None;
        }
        let text = self.template(e.args[0], scope);
        let name = self.message_name(&e);
        Some(Action::Reply { text: text?, name })
    }

    fn sticker(&mut self, node: &KdlNode, scope: &VarScope) -> Option<Action> {
        let e = self.entries(node, Some(&["from", "name"]));
        self.no_children(node);
        if !self.expect_args(node, &e, 0, "sticker from=\"message\"|\"quoted\"") {
            return None;
        }
        self.needs_message(node, scope, "sticker");
        let from = match e.prop("from") {
            Some(entry) => self.keyword(entry, MEDIA_SOURCES)?,
            None => MediaSource::Auto,
        };
        let name = self.message_name(&e);
        Some(Action::Sticker { from, name })
    }

    fn delete_message(&mut self, node: &KdlNode, scope: &VarScope) -> Option<Action> {
        let e = self.entries(node, Some(&["target"]));
        self.no_children(node);
        if !self.expect_args(node, &e, 0, "delete-message target=\"quoted\"|\"message\"") {
            return None;
        }
        self.needs_message(node, scope, "delete-message");
        let target = match e.prop("target") {
            Some(entry) => self.keyword(entry, MESSAGE_TARGETS)?,
            None => MessageTarget::Quoted,
        };
        Some(Action::DeleteMessage { target })
    }

    fn remove_member(&mut self, node: &KdlNode, scope: &mut VarScope) -> Option<Action> {
        let e = self.entries(node, Some(&[]));
        self.no_children(node);
        match e.args.as_slice() {
            [] => {
                // Who is taken from the message: its mentions or its quote.
                self.needs_message(node, scope, "remove-member");
                Some(Action::RemoveMember { who: None })
            }
            [who] => Some(Action::RemoveMember {
                who: Some(self.template(who, scope)?),
            }),
            _ => {
                self.expect_args(node, &e, 1, "remove-member \"<who>\"");
                None
            }
        }
    }

    /// An action that acts on the message being handled: only where one is.
    fn needs_message(&mut self, node: &KdlNode, scope: &VarScope, action: &str) {
        if !scope.events.contains(&EventKind::Message) {
            self.err(
                node_span(node),
                format!("`{action}` acts on a message, and this handler gets none"),
            );
        }
    }

    fn send(&mut self, node: &KdlNode, scope: &mut VarScope) -> Option<Action> {
        let e = self.entries(node, Some(&["to", "name"]));
        self.no_children(node);
        if !self.expect_args(node, &e, 1, "send \"<text>\" to=\"<jid>\"") {
            return None;
        }
        let text = self.template(e.args[0], scope);
        let to = match e.prop("to") {
            Some(entry) => Some(self.template(entry, scope)?),
            None => None,
        };
        let name = self.message_name(&e);
        Some(Action::Send {
            text: text?,
            to,
            name,
        })
    }

    /// `name="<name>"` of a sent message. An invalid one is reported, and
    /// the load fails on it.
    fn message_name(&mut self, e: &Entries) -> Option<String> {
        e.prop("name").and_then(|entry| self.name_value(entry))
    }

    fn ask(&mut self, node: &KdlNode, scope: &mut VarScope) -> Option<Action> {
        let usage = "ask \"<question>\" into=\"<name>\"";
        let e = self.entries(node, Some(&["into", "answer", "timeout"]));
        self.no_children(node);
        if !self.expect_args(node, &e, 1, usage) {
            return None;
        }
        let question = self.template(e.args[0], scope);
        let into = self.target_var(node, &e, usage).map(|v| scope.declare(v));
        let answer = match e.prop("answer") {
            Some(entry) => Some(self.keyword(entry, ANSWER_MODES)?),
            None => None,
        };
        let timeout = match e.prop("timeout") {
            Some(entry) => Some(self.duration(entry)?),
            None => None,
        };
        Some(Action::Ask {
            question: question?,
            into: into?,
            answer,
            timeout,
        })
    }

    fn poll(&mut self, node: &KdlNode, scope: &mut VarScope) -> Option<Action> {
        let usage = "poll \"<question>\" into=\"<name>\" { option \"<text>\" ... }";
        let e = self.entries(node, Some(&["into", "multiple"]));
        if !self.expect_args(node, &e, 1, usage) {
            return None;
        }
        let question = self.template(e.args[0], scope);
        let into = self.target_var(node, &e, usage).map(|v| scope.declare(v));
        let multiple = match e.prop("multiple") {
            Some(entry) => self.boolean(entry)?,
            None => false,
        };
        let children = self.children(node, usage)?;
        let mut options = Vec::new();
        for child in children.nodes() {
            if name(child) != "option" {
                self.unknown_node(child, &["option"]);
                continue;
            }
            let e = self.entries(child, Some(&[]));
            self.no_children(child);
            if self.expect_args(child, &e, 1, "option \"<text>\"")
                && let Some(option) = self.template(e.args[0], scope)
            {
                options.push(option);
            }
        }
        if !(2..=MAX_POLL_OPTIONS).contains(&options.len()) {
            self.err(
                node_span(node),
                format!(
                    "a poll has from 2 to {MAX_POLL_OPTIONS} options; this one has {}",
                    options.len()
                ),
            );
        }
        Some(Action::Poll {
            question: question?,
            into: into?,
            multiple,
            options,
        })
    }

    fn set(&mut self, node: &KdlNode, scope: &mut VarScope) -> Option<Action> {
        let e = self.entries(node, Some(&[]));
        self.no_children(node);
        if !self.expect_args(node, &e, 2, "set \"<name>\" \"<value>\"") {
            return None;
        }
        // The value is read before the name exists, so `set "x" "{{x}}"`
        // needs an earlier `x`.
        let value = self.template(e.args[1], scope);
        let var = self.var_name(e.args[0]).map(|v| scope.declare(v));
        Some(Action::Set {
            var: var?,
            value: value?,
        })
    }

    fn map(&mut self, node: &KdlNode, scope: &mut VarScope) -> Option<Action> {
        let usage = "map \"<name>\" \"<value>\" { \"<case>\" \"<result>\" ... }";
        let e = self.entries(node, Some(&["ignore-case"]));
        if !self.expect_args(node, &e, 2, usage) {
            return None;
        }
        let value = self.template(e.args[1], scope);
        let ignore_case = match e.prop("ignore-case") {
            Some(entry) => self.boolean(entry)?,
            None => false,
        };
        let children = self.children(node, usage)?;
        let mut cases: Vec<(MapCase, Template)> = Vec::new();
        let mut otherwise = None;
        for child in children.nodes() {
            match name(child) {
                "else" => {
                    let result = self.map_result(child, Some(&[]), "else \"<result>\"", scope);
                    if otherwise.is_some() {
                        self.err(node_span(child), "`else` appears more than once");
                    }
                    otherwise = result.map(|(_, r)| r).or(otherwise);
                }
                "when" => {
                    let Some((e, result)) = self.map_result(
                        child,
                        Some(&CompareOp::NAMES),
                        "when <operator>=\"<value>\" \"<result>\"",
                        scope,
                    ) else {
                        continue;
                    };
                    let [(op, operand)] = e.props.as_slice() else {
                        self.err(
                            node_span(child),
                            "a `when` line has one operator, like `when contains=\"x\" \"y\"`",
                        );
                        continue;
                    };
                    let Some(operand_t) = self.template(operand, scope) else {
                        continue;
                    };
                    let op = self.compare_op(op, operand, &operand_t, ignore_case);
                    cases.push((
                        MapCase::When {
                            op,
                            operand: operand_t,
                        },
                        result,
                    ));
                }
                case => {
                    let case = case.to_owned();
                    let line = format!("\"{case}\" \"<result>\"");
                    let Some((_, result)) = self.map_result(child, Some(&[]), &line, scope) else {
                        continue;
                    };
                    let fold = |s: &str| {
                        let s = s.trim();
                        if ignore_case {
                            s.to_lowercase()
                        } else {
                            s.to_owned()
                        }
                    };
                    let repeated = cases
                        .iter()
                        .any(|(c, _)| matches!(c, MapCase::Is(c) if fold(c) == fold(&case)));
                    if repeated {
                        self.err(
                            node_span(child),
                            format!("the case `{case}` appears more than once"),
                        );
                    } else {
                        cases.push((MapCase::Is(case), result));
                    }
                }
            }
        }
        if cases.is_empty() {
            self.err(
                node_span(node),
                "`map` has no case: add lines like `\"oito\" \"8\"`",
            );
        }
        let var = self.var_name(e.args[0]).map(|v| scope.declare(v))?;
        Some(Action::Map {
            var,
            value: value?,
            cases,
            otherwise,
            ignore_case,
        })
    }

    /// A `map` line's settings and its one argument, the result.
    fn map_result<'a>(
        &mut self,
        node: &'a KdlNode,
        allowed: Option<&[&str]>,
        usage: &str,
        scope: &mut VarScope,
    ) -> Option<(Entries<'a>, Template)> {
        let e = self.entries(node, allowed);
        self.no_children(node);
        if !self.expect_args(node, &e, 1, usage) {
            return None;
        }
        let result = self.template(e.args[0], scope)?;
        Some((e, result))
    }

    fn add(&mut self, node: &KdlNode, scope: &mut VarScope) -> Option<Action> {
        let e = self.entries(node, Some(&[]));
        self.no_children(node);
        if !self.expect_args(node, &e, 2, "add \"<name>\" <number>") {
            return None;
        }
        let amount = self.template(e.args[1], scope)?;
        if let Some(lit) = amount.as_literal()
            && super::model::number(&lit).is_none()
        {
            self.err(
                entry_span(e.args[1]),
                format!("`{lit}` is not a number, so `add` cannot add it"),
            );
            return None;
        }
        // A counter needs no `set` first: an unset variable counts as 0.
        let var = self.var_name(e.args[0]).map(|v| scope.declare(v))?;
        Some(Action::Add { var, amount })
    }

    /// `save` (the whole record) and `update` (some of its fields).
    fn save(&mut self, node: &KdlNode, scope: &mut VarScope, update: bool) -> Option<Action> {
        let usage = if update {
            "update \"<store>\" key=\"<key>\" { field \"<name>\" \"<value>\" }"
        } else {
            "save \"<store>\" key=\"<key>\" { field \"<name>\" \"<value>\" }"
        };
        let e = self.entries(node, Some(&["key"]));
        if !self.expect_args(node, &e, 1, usage) {
            return None;
        }
        let store = self.store_ref(e.args[0]);
        let key = self.required_template(node, &e, "key", usage, scope);
        let children = self.children(node, usage)?;
        let mut fields: Vec<(String, Template)> = Vec::new();
        for child in children.nodes() {
            if name(child) != "field" {
                self.unknown_node(child, &["field"]);
                continue;
            }
            let e = self.entries(child, Some(&[]));
            self.no_children(child);
            if !self.expect_args(child, &e, 2, "field \"<name>\" \"<value>\"") {
                continue;
            }
            let (Some(field), Some(value)) =
                (self.name_value(e.args[0]), self.template(e.args[1], scope))
            else {
                continue;
            };
            if field == "key" {
                self.err(
                    entry_span(e.args[0]),
                    "`key` is the record's own key (read it as `{{r.key}}`); name the field differently",
                );
            } else if fields.iter().any(|(f, _)| *f == field) {
                self.err(
                    node_span(child),
                    format!("field `{field}` appears more than once"),
                );
            } else {
                fields.push((field, value));
            }
        }
        if fields.is_empty() {
            self.err(
                node_span(node),
                format!("`{}` has no `field \"<name>\" \"<value>\"`", name(node)),
            );
        }
        let (store, key) = (store?, key?);
        Some(if update {
            Action::Update { store, key, fields }
        } else {
            Action::Save { store, key, fields }
        })
    }

    fn search(&mut self, node: &KdlNode, scope: &mut VarScope) -> Option<Action> {
        let usage = "search \"<store>\" <field>=\"<value>\" into=\"<name>\"";
        // Every setting other than `into` is a field to match.
        let e = self.entries(node, None);
        if !self.expect_args(node, &e, 1, usage) {
            return None;
        }
        let mut wheres = Vec::new();
        for child in nodes_of(node.children()) {
            if name(child) != "where" {
                self.unknown_node(child, &["where"]);
                continue;
            }
            wheres.extend(self.search_where(child, scope));
        }
        let store = self.store_ref(e.args[0]);
        let into = self.target_var(node, &e, usage);
        let mut filters = Vec::new();
        for (field, entry) in e.props.iter().filter(|(n, _)| *n != "into") {
            if !is_name(field) {
                self.err(
                    entry_span(entry),
                    format!("`{field}` is not a field name (letters, digits, `_` and `-`)"),
                );
            } else if let Some(value) = self.template(entry, scope) {
                filters.push(((*field).to_owned(), value));
            }
        }
        let into = into.map(|v| scope.declare(v));
        Some(Action::Search {
            store: store?,
            filters,
            into: into?,
            wheres,
        })
    }

    /// `where "<field>" <op>="<operand>" [ignore-case=#true]`.
    fn search_where(&mut self, node: &KdlNode, scope: &mut VarScope) -> Option<Where> {
        let usage = "where \"<field>\" <operator>=\"<value>\"";
        let mut allowed = CompareOp::NAMES.to_vec();
        allowed.push("ignore-case");
        let e = self.entries(node, Some(&allowed));
        self.no_children(node);
        let ops: Vec<(&str, &KdlEntry)> = e
            .props
            .iter()
            .copied()
            .filter(|(n, _)| CompareOp::NAMES.contains(n))
            .collect();
        let ([field], [(op, operand)]) = (e.args.as_slice(), ops.as_slice()) else {
            self.err(
                node_span(node),
                format!("expected `{usage}`, with one operator"),
            );
            return None;
        };
        let field = self.name_value(field);
        let ignore_case = match e.prop("ignore-case") {
            Some(entry) => self.boolean(entry)?,
            None => false,
        };
        let operand_t = self.template(operand, scope)?;
        let op = self.compare_op(op, operand, &operand_t, ignore_case);
        Some(Where {
            field: field?,
            op,
            operand: operand_t,
            ignore_case,
        })
    }

    fn delete(&mut self, node: &KdlNode, scope: &mut VarScope) -> Option<Action> {
        let usage = "delete \"<store>\" key=\"<key>\"";
        let e = self.entries(node, Some(&["key"]));
        self.no_children(node);
        if !self.expect_args(node, &e, 1, usage) {
            return None;
        }
        let store = self.store_ref(e.args[0]);
        let key = self.required_template(node, &e, "key", usage, scope);
        Some(Action::Delete {
            store: store?,
            key: key?,
        })
    }

    fn run(&mut self, node: &KdlNode, scope: &mut VarScope) -> Option<Action> {
        let e = self.entries(node, Some(&["into", "output", "timeout"]));
        self.no_children(node);
        let argv = self.argv(node, &e.args, scope);
        let output = match e.prop("output") {
            Some(entry) => self.keyword(entry, OUTPUTS)?,
            None => Output::default(),
        };
        let timeout = match e.prop("timeout") {
            Some(entry) => self.duration(entry)?,
            None => DEFAULT_SCRIPT_TIMEOUT,
        };
        let into = match e.prop("into") {
            Some(entry) => Some(self.var_name(entry)?),
            None => None,
        };
        let into = into.map(|v| scope.declare(v));
        Some(Action::Run {
            script: Script {
                argv: argv?,
                timeout,
                output,
            },
            into,
        })
    }

    fn argv(
        &mut self,
        node: &KdlNode,
        args: &[&KdlEntry],
        scope: &mut VarScope,
    ) -> Option<Vec<Template>> {
        if args.is_empty() {
            self.err(
                node_span(node),
                "`run` needs the program, like `run \"python3\" \"script.py\"`",
            );
            return None;
        }
        let parsed: Vec<Option<Template>> = args.iter().map(|a| self.template(a, scope)).collect();
        parsed.into_iter().collect()
    }

    fn while_loop(&mut self, node: &KdlNode, scope: &mut VarScope) -> Option<Action> {
        let (guarded, e) = self.guarded(node, scope, &["limit"]);
        let limit = match e.prop("limit") {
            Some(entry) => self.positive(entry)?,
            None => DEFAULT_WHILE_LIMIT,
        };
        let (condition, body) = guarded?;
        Some(Action::While {
            condition,
            limit,
            body,
        })
    }

    fn for_loop(&mut self, node: &KdlNode, scope: &mut VarScope) -> Option<Action> {
        let usage = "for each=\"<name>\" in=\"<list>\" { ... }` or `for each=\"<name>\" \"a\" \"b\" { ... }";
        let e = self.entries(node, Some(&["each", "in", "index"]));
        let source = match (e.prop("in"), e.args.is_empty()) {
            (Some(list), true) => self.var_ref(list, scope).map(ForSource::Variable),
            (None, false) => {
                let items: Option<Vec<Template>> =
                    e.args.iter().map(|a| self.template(a, scope)).collect();
                items.map(ForSource::Literal)
            }
            _ => {
                self.err(node_span(node), format!("expected `{usage}`"));
                None
            }
        };
        let var = if let Some(entry) = e.prop("each") {
            self.var_name(entry)
        } else {
            self.err(
                node_span(node),
                format!("`for` needs each=\"<name>\": expected `{usage}`"),
            );
            None
        };
        let var = var.map(|v| scope.declare(v));
        let index = match e.prop("index") {
            Some(entry) => Some(self.var_name(entry).map(|v| scope.declare(v))?),
            None => None,
        };
        let children = self.children(node, "for ... { ... }")?;
        let body = self.block(Some(children), scope);
        Some(Action::For {
            var: var?,
            source: source?,
            body,
            index,
        })
    }

    // ---- conditions ----

    /// `if`, `else-if` and `while`: the condition and the body it guards.
    /// The node's entries come back for settings such as `limit`.
    fn guarded<'a>(
        &mut self,
        node: &'a KdlNode,
        scope: &mut VarScope,
        extra: &[&str],
    ) -> (Option<(Condition, Block)>, Entries<'a>) {
        let mut allowed = condition_props();
        allowed.extend_from_slice(extra);
        let e = self.entries(node, Some(&allowed));
        let combinator = combinator_of(&e, extra);
        let guarded = if let Some(kind) = combinator {
            let (conditions, then) = self.combinator_body(node, scope, true);
            if then.is_none() && node.children().is_some() {
                self.err(
                    node_span(node),
                    format!(
                        "`{} {kind}` needs a `then {{ }}` with what to do",
                        name(node)
                    ),
                );
            }
            then.map(|body| (combine(kind, conditions), body))
        } else {
            let condition = self.simple_condition(node, &e, scope);
            let usage = format!("{} <condition> {{ ... }}", name(node));
            let body = self
                .children(node, &usage)
                .map(|c| self.block(Some(c), scope));
            condition.zip(body)
        };
        (guarded, e)
    }

    fn combinator_body(
        &mut self,
        node: &KdlNode,
        scope: &mut VarScope,
        allow_then: bool,
    ) -> (Vec<Condition>, Option<Block>) {
        let mut conditions = Vec::new();
        let mut then = None;
        let Some(children) = self.children(node, "all { check ... }") else {
            return (conditions, then);
        };
        let mut expected = vec!["check", "all", "any", "none"];
        if allow_then {
            expected.push("then");
        }
        for child in children.nodes() {
            match name(child) {
                "check" => {
                    let props = condition_props();
                    let e = self.entries(child, Some(&props));
                    self.no_children(child);
                    conditions.extend(self.simple_condition(child, &e, scope));
                }
                kind @ ("all" | "any" | "none") => {
                    let e = self.entries(child, Some(&[]));
                    self.expect_args(child, &e, 0, &format!("{kind} {{ check ... }}"));
                    let (nested, _) = self.combinator_body(child, scope, false);
                    conditions.push(combine(kind, nested));
                }
                "then" if allow_then => {
                    let e = self.entries(child, Some(&[]));
                    self.expect_args(child, &e, 0, "then { ... }");
                    if then.is_some() {
                        self.err(node_span(child), "`then` appears more than once");
                    }
                    then = self
                        .children(child, "then { ... }")
                        .map(|c| self.block(Some(c), scope));
                }
                _ => self.unknown_node(child, &expected),
            }
        }
        if conditions.is_empty() {
            self.err(node_span(node), "needs at least one `check` line");
        }
        (conditions, then)
    }

    fn simple_condition(
        &mut self,
        node: &KdlNode,
        e: &Entries,
        scope: &mut VarScope,
    ) -> Option<Condition> {
        let ops: Vec<(&str, &KdlEntry)> = e
            .props
            .iter()
            .copied()
            .filter(|(n, _)| CompareOp::NAMES.contains(n))
            .collect();
        let first_is_run = e
            .args
            .first()
            .is_some_and(|a| matches!(a.value(), KdlValue::String(s) if s == "run"));
        for (prop, negate) in [("admin", false), ("not-admin", true)] {
            let Some(entry) = e.prop(prop) else {
                continue;
            };
            if !e.args.is_empty() || e.props.len() != 1 {
                self.err(
                    node_span(node),
                    format!("expected `{prop}=\"<who>\"` and nothing else"),
                );
                return None;
            }
            return Some(Condition::Admin {
                who: self.template(entry, scope)?,
                negate,
            });
        }
        if let Some(stored) = e.prop("stored") {
            if !e.args.is_empty() || !ops.is_empty() || e.prop("ignore-case").is_some() {
                self.err(
                    node_span(node),
                    "expected `stored=\"<store>\" key=\"<key>\"` and nothing else",
                );
                return None;
            }
            let store = self.store_ref(stored);
            let key =
                self.required_template(node, e, "key", "stored=\"<store>\" key=\"<key>\"", scope);
            return Some(Condition::Stored {
                store: store?,
                key: key?,
            });
        }
        if let Some(key) = e.prop("key") {
            self.err(entry_span(key), "`key` goes with `stored=\"<store>\"`");
            return None;
        }
        if first_is_run && ops.is_empty() {
            return self.argv(node, &e.args[1..], scope).map(Condition::Run);
        }
        if let ([value], [(op, operand)]) = (e.args.as_slice(), ops.as_slice()) {
            return self.compare(e, value, op, operand, scope);
        }
        self.err(node_span(node), CONDITION_USAGE);
        None
    }

    fn compare(
        &mut self,
        e: &Entries,
        value: &KdlEntry,
        op: &str,
        operand: &KdlEntry,
        scope: &mut VarScope,
    ) -> Option<Condition> {
        let ignore_case = match e.prop("ignore-case") {
            Some(entry) => self.boolean(entry)?,
            None => false,
        };
        let value_t = self.template(value, scope);
        let operand_t = self.template(operand, scope)?;
        if matches!(op, "gt" | "gte" | "lt" | "lte")
            && let Some(lit) = value_t.as_ref().and_then(Template::as_literal)
            && super::model::number(&lit).is_none()
        {
            self.err(
                entry_span(value),
                format!("`{lit}` is not a number, so `{op}` cannot compare it"),
            );
        }
        let op = self.compare_op(op, operand, &operand_t, ignore_case);
        Some(Condition::Compare {
            value: value_t?,
            op,
            operand: operand_t,
            ignore_case,
        })
    }

    /// The operator of a comparison, shared by conditions and `where`: a
    /// literal pattern is compiled now, a literal number is checked now.
    fn compare_op(
        &mut self,
        op: &str,
        operand: &KdlEntry,
        operand_t: &Template,
        ignore_case: bool,
    ) -> CompareOp {
        if matches!(op, "gt" | "gte" | "lt" | "lte") {
            if ignore_case {
                self.err(
                    entry_span(operand),
                    "`ignore-case` does not apply to numbers",
                );
            }
            if let Some(lit) = operand_t.as_literal()
                && super::model::number(&lit).is_none()
            {
                self.err(
                    entry_span(operand),
                    format!("`{lit}` is not a number, so `{op}` cannot compare it"),
                );
            }
        }
        match op {
            "equals" => CompareOp::Equals,
            "not-equals" => CompareOp::NotEquals,
            "contains" => CompareOp::Contains,
            "not-contains" => CompareOp::NotContains,
            "starts-with" => CompareOp::StartsWith,
            "ends-with" => CompareOp::EndsWith,
            "matches" => CompareOp::Matches(self.regex(operand, operand_t, ignore_case)),
            "not-matches" => CompareOp::NotMatches(self.regex(operand, operand_t, ignore_case)),
            "gt" => CompareOp::Gt,
            "gte" => CompareOp::Gte,
            "lt" => CompareOp::Lt,
            _ => CompareOp::Lte,
        }
    }

    fn regex(&mut self, entry: &KdlEntry, pattern: &Template, ignore_case: bool) -> Option<Regex> {
        let literal = pattern.as_literal()?;
        match RegexBuilder::new(&literal)
            .case_insensitive(ignore_case)
            .build()
        {
            Ok(re) => Some(re),
            Err(err) => {
                let detail = err.to_string();
                let last = detail.lines().last().unwrap_or("invalid");
                self.err(
                    entry_span(entry),
                    format!("invalid regular expression: {last}"),
                );
                None
            }
        }
    }

    // ---- entries and values ----

    /// Splits a node's entries into arguments and settings, reporting
    /// settings the node does not take. `allowed: None` takes any setting.
    fn entries<'a>(&mut self, node: &'a KdlNode, allowed: Option<&[&str]>) -> Entries<'a> {
        if let Some(ty) = node.ty() {
            self.err(
                (ty.span().offset(), ty.span().len()),
                "type annotations are not part of the bot contract",
            );
        }
        let mut entries = Entries {
            args: Vec::new(),
            props: Vec::new(),
        };
        for entry in node.entries() {
            if let Some(ty) = entry.ty() {
                self.err(
                    (ty.span().offset(), ty.span().len()),
                    "type annotations are not part of the bot contract",
                );
            }
            let Some(id) = entry.name() else {
                entries.args.push(entry);
                continue;
            };
            let prop = id.value();
            if entries.props.iter().any(|(n, _)| *n == prop) {
                self.err(entry_span(entry), format!("`{prop}` is set more than once"));
            } else if let Some(allowed) = allowed
                && !allowed.contains(&prop)
            {
                let msg = if allowed.is_empty() {
                    format!("`{}` takes no `{prop}=` setting", name(node))
                } else {
                    let mut msg = format!(
                        "`{}` has no `{prop}=` setting; it takes: {}",
                        name(node),
                        allowed.join(", ")
                    );
                    msg.push_str(&did_you_mean(suggest(prop, allowed.iter().copied())));
                    msg
                };
                self.err(entry_span(entry), msg);
            } else {
                entries.props.push((prop, entry));
            }
        }
        entries
    }

    fn expect_args(&mut self, node: &KdlNode, e: &Entries, count: usize, usage: &str) -> bool {
        if e.args.len() == count {
            return true;
        }
        self.err(node_span(node), format!("expected `{usage}`"));
        false
    }

    fn children<'a>(&mut self, node: &'a KdlNode, usage: &str) -> Option<&'a KdlDocument> {
        let children = node.children();
        if children.is_none() {
            self.err(
                node_span(node),
                format!("`{}` needs a `{{ }}` block: `{usage}`", name(node)),
            );
        }
        children
    }

    fn no_children(&mut self, node: &KdlNode) {
        if let Some(children) = node.children() {
            let s = children.span();
            self.err(
                (s.offset(), s.len()),
                format!("`{}` takes no `{{ }}` block", name(node)),
            );
        }
    }

    fn unknown_node(&mut self, node: &KdlNode, expected: &[&str]) {
        let found = name(node);
        let mut msg = format!(
            "`{found}` does not belong here; expected one of: {}",
            expected.join(", ")
        );
        if let Some(s) = suggest(found, expected.iter().copied()) {
            msg = format!(
                "`{found}` does not belong here (did you mean `{s}`?); expected one of: {}",
                expected.join(", ")
            );
        }
        self.err(node_span(node), msg);
    }

    fn one_text(&mut self, node: &KdlNode, usage: &str) -> Option<String> {
        let e = self.entries(node, Some(&[]));
        self.no_children(node);
        if !self.expect_args(node, &e, 1, usage) {
            return None;
        }
        self.text(e.args[0])
    }

    fn one_name(&mut self, node: &KdlNode, usage: &str) -> Option<String> {
        let e = self.entries(node, Some(&[]));
        self.no_children(node);
        if !self.expect_args(node, &e, 1, usage) {
            return None;
        }
        self.name_value(e.args[0])
    }

    fn one_keyword<T: Copy>(
        &mut self,
        node: &KdlNode,
        usage: &str,
        options: &[(&str, T)],
    ) -> Option<T> {
        let e = self.entries(node, Some(&[]));
        self.no_children(node);
        if !self.expect_args(node, &e, 1, usage) {
            return None;
        }
        self.keyword(e.args[0], options)
    }

    fn one_duration(&mut self, node: &KdlNode, usage: &str) -> Option<Duration> {
        let e = self.entries(node, Some(&[]));
        self.no_children(node);
        if !self.expect_args(node, &e, 1, usage) {
            return None;
        }
        self.duration(e.args[0])
    }

    fn text(&mut self, entry: &KdlEntry) -> Option<String> {
        if let KdlValue::String(s) = entry.value() {
            return Some(s.clone());
        }
        self.err(
            entry_span(entry),
            format!("expected text in quotes, found {}", describe(entry.value())),
        );
        None
    }

    /// Text, numbers and booleans all become text in a template.
    fn scalar(&mut self, entry: &KdlEntry) -> Option<String> {
        match entry.value() {
            KdlValue::String(s) => Some(s.clone()),
            KdlValue::Integer(i) => Some(i.to_string()),
            KdlValue::Float(f) => Some(f.to_string()),
            KdlValue::Bool(b) => Some(b.to_string()),
            KdlValue::Null => {
                self.err(entry_span(entry), "`#null` is not a value here");
                None
            }
        }
    }

    fn name_value(&mut self, entry: &KdlEntry) -> Option<String> {
        let value = self.text(entry)?;
        if is_name(&value) {
            return Some(value);
        }
        self.err(
            entry_span(entry),
            format!("`{value}` is not a valid name: use letters, digits, `_` and `-`"),
        );
        None
    }

    fn var_name(&mut self, entry: &KdlEntry) -> Option<String> {
        let var = self.name_value(entry)?;
        if is_reserved(&var) {
            self.err(
                entry_span(entry),
                format!("`{var}` is a built-in name; pick another"),
            );
            return None;
        }
        Some(var)
    }

    /// `into=` of `ask`, `poll` and `search`.
    fn target_var(&mut self, node: &KdlNode, e: &Entries, usage: &str) -> Option<String> {
        if let Some(entry) = e.prop("into") {
            return self.var_name(entry);
        }
        self.err(
            node_span(node),
            format!("`{}` needs into=\"<name>\": expected `{usage}`", name(node)),
        );
        None
    }

    fn var_ref(&mut self, entry: &KdlEntry, scope: &VarScope) -> Option<String> {
        let var = self.name_value(entry)?;
        if scope.vars.contains(&var) {
            return Some(var);
        }
        self.err(entry_span(entry), unset_message(&var, scope));
        None
    }

    fn store_ref(&mut self, entry: &KdlEntry) -> Option<String> {
        let store = self.text(entry)?;
        if self.stores.contains(&store) {
            return Some(store);
        }
        let mut msg =
            format!("there is no store `{store}`; declare it with `store \"{store}\" {{ }}`");
        msg.push_str(&did_you_mean(suggest(
            &store,
            self.stores.iter().map(String::as_str),
        )));
        self.err(entry_span(entry), msg);
        None
    }

    fn required_template(
        &mut self,
        node: &KdlNode,
        e: &Entries,
        prop: &str,
        usage: &str,
        scope: &mut VarScope,
    ) -> Option<Template> {
        if let Some(entry) = e.prop(prop) {
            return self.template(entry, scope);
        }
        self.err(
            node_span(node),
            format!("`{}` needs {prop}=\"...\": expected `{usage}`", name(node)),
        );
        None
    }

    fn template(&mut self, entry: &KdlEntry, scope: &mut VarScope) -> Option<Template> {
        let source = self.scalar(entry)?;
        let template = match Template::parse(&source) {
            Ok(t) => t,
            Err(err) => {
                self.err(entry_span(entry), err.message);
                return None;
            }
        };
        let mut ok = true;
        for path in template.paths() {
            if let Err(msg) = check_path(path, scope) {
                self.err(entry_span(entry), msg);
                ok = false;
            }
        }
        ok.then_some(template)
    }

    fn keyword<T: Copy>(&mut self, entry: &KdlEntry, options: &[(&str, T)]) -> Option<T> {
        let value = self.text(entry)?;
        if let Some((_, v)) = options.iter().find(|(n, _)| *n == value) {
            return Some(*v);
        }
        let names: Vec<&str> = options.iter().map(|(n, _)| *n).collect();
        let mut msg = format!("`{value}` is not one of: {}", names.join(", "));
        msg.push_str(&did_you_mean(suggest(&value, names.iter().copied())));
        self.err(entry_span(entry), msg);
        None
    }

    fn duration(&mut self, entry: &KdlEntry) -> Option<Duration> {
        let value = self.text(entry)?;
        let parsed = parse_duration(&value);
        if parsed.is_none() {
            self.err(
                entry_span(entry),
                format!("`{value}` is not a duration: write a number and a unit, like 30s, 15m, 2h or 1d"),
            );
        }
        parsed
    }

    fn boolean(&mut self, entry: &KdlEntry) -> Option<bool> {
        if let KdlValue::Bool(b) = entry.value() {
            return Some(*b);
        }
        self.err(
            entry_span(entry),
            format!(
                "expected #true or #false, found {}",
                describe(entry.value())
            ),
        );
        None
    }

    fn positive(&mut self, entry: &KdlEntry) -> Option<u32> {
        if let KdlValue::Integer(i) = entry.value()
            && let Ok(n) = u32::try_from(*i)
            && n > 0
        {
            return Some(n);
        }
        self.err(entry_span(entry), "expected a whole number greater than 0");
        None
    }
}

#[derive(Default)]
struct BotParts {
    account: Option<String>,
    listen: Option<Listen>,
    memory: Option<Memory>,
    presence: Vec<String>,
    handler: Option<Handler>,
    on: Vec<EventHandler>,
}

fn condition_props() -> Vec<&'static str> {
    let mut props = CompareOp::NAMES.to_vec();
    props.extend_from_slice(&["ignore-case", "stored", "key", "admin", "not-admin"]);
    props
}

/// `if all { ... }`: one argument naming a combinator and no condition settings.
fn combinator_of(e: &Entries, extra: &[&str]) -> Option<&'static str> {
    let [arg] = e.args.as_slice() else {
        return None;
    };
    let KdlValue::String(s) = arg.value() else {
        return None;
    };
    let only_extra = e.props.iter().all(|(n, _)| extra.contains(n));
    COMBINATORS
        .iter()
        .copied()
        .find(|c| *c == s.as_str())
        .filter(|_| only_extra)
}

fn combine(kind: &str, conditions: Vec<Condition>) -> Condition {
    match kind {
        "all" => Condition::All(conditions),
        "any" => Condition::Any(conditions),
        _ => Condition::None(conditions),
    }
}

fn check_path(path: &Path, scope: &VarScope) -> Result<(), String> {
    let root = path.root();
    let field = path.segments[1..].join(".");
    if root == "error" && scope.vars.contains("error") {
        return check_field(path, root, &field, &["message"]);
    }
    if root == "command" {
        if !scope.command {
            return Err(format!("`{{{{{path}}}}}` only exists inside a `command`"));
        }
        // `word.N` and `after.N`: the Nth word of the arguments, and the
        // text after it.
        if let Some((part, n)) = field.split_once('.')
            && matches!(part, "word" | "after")
            && n.parse::<u32>().is_ok_and(|n| n > 0)
        {
            return Ok(());
        }
        return check_field(path, root, &field, COMMAND_FIELDS)
            .map_err(|e| format!("{e}, `word.N` or `after.N` (N from 1)"));
    }
    if let Some((_, fields)) = BASE_ROOTS.iter().find(|(r, _)| *r == root) {
        return check_field(path, root, &field, fields);
    }
    if let Some((_, kind, fields)) = EVENT_ROOTS.iter().find(|(r, _, _)| *r == root) {
        if !scope.events.contains(kind) {
            return Err(format!(
                "`{{{{{path}}}}}` only exists while handling `{}` events",
                kind.name()
            ));
        }
        return check_field(path, root, &field, fields);
    }
    if scope.vars.contains(root) {
        return Ok(());
    }
    Err(unset_message(root, scope))
}

fn check_field(path: &Path, root: &str, field: &str, fields: &[&str]) -> Result<(), String> {
    if fields.contains(&field) {
        return Ok(());
    }
    let mut msg = format!(
        "`{{{{{path}}}}}` does not exist; `{root}` has: {}",
        fields.join(", ")
    );
    let close = suggest(field, fields.iter().copied()).map(|s| format!("{root}.{s}"));
    msg.push_str(&did_you_mean(close.as_deref()));
    Err(msg)
}

fn unset_message(var: &str, scope: &VarScope) -> String {
    let mut msg = format!(
        "`{var}` is used before anything sets it (`ask`, `poll`, `set`, `search`, `run into=` or `for each=`)"
    );
    let known = scope
        .vars
        .iter()
        .map(String::as_str)
        .chain(BASE_ROOTS.iter().map(|(r, _)| *r))
        .chain(EVENT_ROOTS.iter().map(|(r, _, _)| *r));
    msg.push_str(&did_you_mean(suggest(var, known)));
    msg
}

fn is_name(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
}

fn is_reserved(var: &str) -> bool {
    var == "command"
        || var == "error"
        || BASE_ROOTS.iter().any(|(r, _)| *r == var)
        || EVENT_ROOTS.iter().any(|(r, _, _)| *r == var)
}

fn describe(value: &KdlValue) -> &'static str {
    match value {
        KdlValue::String(_) => "text",
        KdlValue::Integer(_) | KdlValue::Float(_) => "a number",
        KdlValue::Bool(_) => "#true/#false",
        KdlValue::Null => "#null",
    }
}

fn parse_duration(s: &str) -> Option<Duration> {
    let unit = s.chars().last()?;
    let secs_per = match unit {
        's' => 1,
        'm' => 60,
        'h' => 3600,
        'd' => 86_400,
        _ => return None,
    };
    let n: u64 = s[..s.len() - 1].parse().ok().filter(|n| *n > 0)?;
    n.checked_mul(secs_per).map(Duration::from_secs)
}

fn nodes_of(doc: Option<&KdlDocument>) -> &[KdlNode] {
    match doc {
        Some(doc) => doc.nodes(),
        None => &[],
    }
}

fn did_you_mean(candidate: Option<&str>) -> String {
    candidate.map_or_else(String::new, |s| format!(" (did you mean `{s}`?)"))
}

/// The closest candidate within two edits, for "did you mean" hints.
fn suggest<'a>(word: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    candidates
        .into_iter()
        .map(|c| (edit_distance(word, c), c))
        .filter(|(d, c)| *d > 0 && *d <= 2 && *d < word.chars().count().max(c.chars().count()))
        .min_by_key(|(d, _)| *d)
        .map(|(_, c)| c)
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let next = (prev + usize::from(ca != *cb))
                .min(row[j] + 1)
                .min(row[j + 1] + 1);
            prev = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}

#[cfg(test)]
#[path = "parse_tests.rs"]
mod tests;
