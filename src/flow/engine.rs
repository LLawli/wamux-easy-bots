//! Runs a flow from where it is until it ends, stops, fails, or waits for
//! someone's answer.
//!
//! The position is a [`Cursor`]: a stack of the blocks being run, the loop
//! counters and the variables. It serializes, so a person's place in a flow
//! can be saved between their messages and survive a restart. A saved
//! cursor names blocks by their position in the bot file; if the file
//! changed meanwhile and the position no longer exists, the run fails
//! instead of resuming somewhere else.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

use crate::contract::Bot;
use crate::contract::model::{
    Action, AnswerMode, Block, CompareOp, Condition, DEFAULT_SCRIPT_TIMEOUT, EventKind, ForSource,
    Handler, MapCase, MediaSource, MessageTarget, Output, ReactionTarget, Script, Unknown, Where,
};
use crate::contract::template::{Part, Path, Template};
use crate::event::is_group;

use super::context::Context;
use super::effects::{Effects, OutBody, Outgoing, ScriptCall, ScriptResult};
use super::output;
use super::value::{Record, Value};

const CHANGED: &str = "the bot file changed while this conversation was in the middle of it";

/// The block a run starts in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Root {
    Command(usize),
    Flow,
    On(usize),
}

/// What an accepted message starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    Run(Root),
    /// An unrecognized command, answered by `unknown reply=`.
    Reply(Template),
    Ignore,
}

/// Which part of an action a block is: an `if` branch, its `else`, or the
/// body of a loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Sub {
    Branch(usize),
    Else,
    Body,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Step {
    action: usize,
    sub: Sub,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum FrameKind {
    Block,
    /// The body of a `try`: a failure inside unwinds to here.
    Try,
    While {
        turns: u32,
    },
    For {
        var: String,
        items: Vec<Value>,
        next: usize,
        /// A saved position from before `index=` existed has none.
        #[serde(default)]
        index: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Frame {
    /// From the root block down to this one.
    path: Vec<Step>,
    /// The next action to run in this block.
    index: usize,
    kind: FrameKind,
}

impl Frame {
    fn block(path: Vec<Step>) -> Self {
        Self {
            path,
            index: 0,
            kind: FrameKind::Block,
        }
    }
}

/// What a waiting flow needs to continue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Awaiting {
    /// An `ask`: the person's next message. `question` is the id of the
    /// message that asked, for `answer=reply`.
    Answer {
        question: String,
        mode: Option<AnswerMode>,
    },
    /// A `poll`: the person's vote on it.
    Vote {
        poll: String,
        options: Vec<String>,
        multiple: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wait {
    pub into: String,
    pub awaiting: Awaiting,
    pub timeout: Option<Duration>,
}

/// A position in a flow, with its variables.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor {
    pub root: Root,
    frames: Vec<Frame>,
    pub vars: BTreeMap<String, Value>,
    pub waiting: Option<Wait>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// The cursor's `waiting` says for what.
    Waiting,
    Failed(String),
}

/// What an accepted message starts in this bot (docs/contract.md,
/// "commands"). Command names are matched ignoring case, because phone
/// keyboards capitalize the first letter.
pub fn entry_for_message(bot: &Bot, text: &str) -> Entry {
    match &bot.handler {
        Some(Handler::Flow(_)) => Entry::Run(Root::Flow),
        Some(Handler::Commands(commands)) => {
            let Some(rest) = text.trim_start().strip_prefix(commands.prefix.as_str()) else {
                return Entry::Ignore;
            };
            let word = rest.split_whitespace().next().unwrap_or("").to_lowercase();
            let found = commands.commands.iter().position(|c| {
                c.name.to_lowercase() == word || c.aliases.iter().any(|a| a.to_lowercase() == word)
            });
            match (found, &commands.unknown) {
                (Some(i), _) => Entry::Run(Root::Command(i)),
                (None, Unknown::Reply(reply)) => Entry::Reply(reply.clone()),
                (None, Unknown::Ignore) => Entry::Ignore,
            }
        }
        Some(Handler::Forward(_)) | None => Entry::Ignore,
    }
}

/// `{{command.name}}` and `{{command.args}}` for a message that runs a
/// command: the command as written, and the text after it (`hb2/c 30` gives
/// `c` and `30`). `None` when the bot has no commands or the text has no
/// prefix.
pub fn command_vars(bot: &Bot, text: &str) -> Option<BTreeMap<String, Value>> {
    let Some(Handler::Commands(commands)) = &bot.handler else {
        return None;
    };
    let rest = text.trim_start().strip_prefix(commands.prefix.as_str())?;
    let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let mut fields: Record = [
        ("name".to_owned(), name.to_owned()),
        ("args".to_owned(), args.trim().to_owned()),
    ]
    .into();
    // `word.N` is the Nth word of the arguments, `after.N` what follows it.
    let mut remaining = args.trim();
    for n in 1.. {
        if remaining.is_empty() {
            break;
        }
        let (word, after) = remaining
            .split_once(char::is_whitespace)
            .unwrap_or((remaining, ""));
        remaining = after.trim();
        fields.insert(format!("word.{n}"), word.to_owned());
        fields.insert(format!("after.{n}"), remaining.to_owned());
    }
    Some([("command".to_owned(), Value::Record(fields))].into())
}

/// The `on` handler of this bot for an event kind.
pub fn entry_for_event(bot: &Bot, kind: EventKind) -> Option<Root> {
    bot.on.iter().position(|h| h.event == kind).map(Root::On)
}

/// The `on "reaction"` for a reaction to a message: the one naming that
/// message, else the one for the bot's own messages, else `scope="all"`.
/// `own` says whether this bot sent the message, `name` what it named it.
pub fn entry_for_reaction(bot: &Bot, own: bool, name: Option<&str>) -> Option<Root> {
    let rank = |target: &ReactionTarget| match target {
        ReactionTarget::Named(n) if own && Some(n.as_str()) == name => Some(0),
        ReactionTarget::Own if own => Some(1),
        ReactionTarget::All => Some(2),
        ReactionTarget::Named(_) | ReactionTarget::Own => None,
    };
    bot.on
        .iter()
        .enumerate()
        .filter(|(_, h)| h.event == EventKind::Reaction)
        .filter_map(|(i, h)| rank(&h.target).map(|r| (r, i)))
        .min()
        .map(|(_, i)| Root::On(i))
}

/// Starts a run at `root`.
pub async fn start<E: Effects>(
    bot: &Bot,
    root: Root,
    ctx: &Context,
    fx: &mut E,
) -> (Cursor, Outcome) {
    start_with(bot, root, BTreeMap::new(), ctx, fx).await
}

/// Starts a run with variables already set, such as `command` for a
/// command's name and arguments. They are kept in the position, so they
/// still read the same after an `ask`.
pub async fn start_with<E: Effects>(
    bot: &Bot,
    root: Root,
    vars: BTreeMap<String, Value>,
    ctx: &Context,
    fx: &mut E,
) -> (Cursor, Outcome) {
    let mut cursor = Cursor {
        root,
        frames: vec![Frame::block(Vec::new())],
        vars,
        waiting: None,
    };
    let outcome = Run { bot, ctx, fx }.drive(&mut cursor).await;
    (cursor, outcome)
}

/// Continues a waiting run with the answer, stored in the variable the
/// `ask` or `poll` named.
pub async fn resume<E: Effects>(
    bot: &Bot,
    cursor: &mut Cursor,
    answer: Value,
    ctx: &Context,
    fx: &mut E,
) -> Outcome {
    let Some(wait) = cursor.waiting.take() else {
        return Outcome::Failed("nothing was waiting for an answer".into());
    };
    cursor.vars.insert(wait.into, answer);
    Run { bot, ctx, fx }.drive(cursor).await
}

/// Renders a template with no flow variables, such as `unknown reply=`.
pub fn render_plain(template: &Template, ctx: &Context) -> String {
    render(template, ctx, &BTreeMap::new())
}

struct Run<'a, E> {
    bot: &'a Bot,
    ctx: &'a Context,
    fx: &'a mut E,
}

impl<E: Effects> Run<'_, E> {
    async fn drive(&mut self, cur: &mut Cursor) -> Outcome {
        match self.steps(cur).await {
            Ok(outcome) => outcome,
            Err(reason) => {
                cur.frames.clear();
                cur.waiting = None;
                Outcome::Failed(reason)
            }
        }
    }

    async fn steps(&mut self, cur: &mut Cursor) -> Result<Outcome, String> {
        let bot = self.bot;
        loop {
            let Some(frame) = cur.frames.last_mut() else {
                return Ok(Outcome::Done);
            };
            let block = resolve(bot, cur.root, &frame.path).ok_or(CHANGED)?;
            let Some(action) = block.get(frame.index) else {
                let finished = cur.frames.pop().ok_or(CHANGED)?;
                if let Err(reason) = self.finish(finished, cur).await {
                    catch(bot, cur, reason)?;
                }
                continue;
            };
            let at = (frame.path.clone(), frame.index);
            frame.index += 1;
            match self.act(action, at, cur).await {
                Ok(true) => return Ok(Outcome::Waiting),
                Ok(false) => {}
                Err(reason) => catch(bot, cur, reason)?,
            }
        }
    }

    /// The end of a block: a loop decides whether to go around again.
    async fn finish(&mut self, frame: Frame, cur: &mut Cursor) -> Result<(), String> {
        match frame.kind {
            FrameKind::Block | FrameKind::Try => Ok(()),
            FrameKind::While { turns } => {
                let (last, parent) = frame.path.split_last().ok_or(CHANGED)?;
                let Some(Action::While {
                    condition, limit, ..
                }) = resolve(self.bot, cur.root, parent).and_then(|b| b.get(last.action))
                else {
                    return Err(CHANGED.into());
                };
                if self.eval(condition, &cur.vars).await? {
                    if turns >= *limit {
                        return Err(format!("`while` stopped after {limit} turns"));
                    }
                    cur.frames.push(Frame {
                        path: frame.path,
                        index: 0,
                        kind: FrameKind::While { turns: turns + 1 },
                    });
                }
                Ok(())
            }
            FrameKind::For {
                var,
                items,
                next,
                index,
            } => {
                if let Some(item) = items.get(next).cloned() {
                    cur.vars.insert(var.clone(), item);
                    if let Some(index) = &index {
                        cur.vars
                            .insert(index.clone(), Value::text((next + 1).to_string()));
                    }
                    cur.frames.push(Frame {
                        path: frame.path,
                        index: 0,
                        kind: FrameKind::For {
                            var,
                            items,
                            next: next + 1,
                            index,
                        },
                    });
                }
                Ok(())
            }
        }
    }

    /// Runs one action. `Ok(true)` when the flow now waits for an answer.
    async fn act(
        &mut self,
        action: &Action,
        (path, index): (Vec<Step>, usize),
        cur: &mut Cursor,
    ) -> Result<bool, String> {
        let child = |sub| {
            let mut p = path.clone();
            p.push(Step { action: index, sub });
            p
        };
        match action {
            Action::If {
                branches,
                otherwise,
            } => {
                for (n, (condition, _)) in branches.iter().enumerate() {
                    if self.eval(condition, &cur.vars).await? {
                        cur.frames.push(Frame::block(child(Sub::Branch(n))));
                        return Ok(false);
                    }
                }
                if otherwise.is_some() {
                    cur.frames.push(Frame::block(child(Sub::Else)));
                }
            }
            Action::While { condition, .. } => {
                if self.eval(condition, &cur.vars).await? {
                    cur.frames.push(Frame {
                        path: child(Sub::Body),
                        index: 0,
                        kind: FrameKind::While { turns: 1 },
                    });
                }
            }
            Action::For {
                var, source, index, ..
            } => {
                let items = match source {
                    ForSource::Variable(v) => cur.vars.get(v).map_or_else(Vec::new, Value::items),
                    ForSource::Literal(items) => items
                        .iter()
                        .map(|t| Value::Text(self.render(t, &cur.vars)))
                        .collect(),
                };
                if let Some(first) = items.first().cloned() {
                    cur.vars.insert(var.clone(), first);
                    if let Some(index) = index {
                        cur.vars.insert(index.clone(), Value::text("1"));
                    }
                    cur.frames.push(Frame {
                        path: child(Sub::Body),
                        index: 0,
                        kind: FrameKind::For {
                            var: var.clone(),
                            items,
                            next: 1,
                            index: index.clone(),
                        },
                    });
                }
            }
            Action::Ask { .. } | Action::Poll { .. } => {
                cur.waiting = Some(self.wait_for(action, &cur.vars).await?);
                return Ok(true);
            }
            Action::Stop => cur.frames.clear(),
            Action::Try { .. } => cur.frames.push(Frame {
                path: child(Sub::Body),
                index: 0,
                kind: FrameKind::Try,
            }),
            other => self.effect(other, cur).await?,
        }
        Ok(false)
    }

    /// Sends the question or the poll and says what the flow now waits for.
    async fn wait_for(
        &mut self,
        action: &Action,
        vars: &BTreeMap<String, Value>,
    ) -> Result<Wait, String> {
        match action {
            Action::Ask {
                question,
                into,
                answer,
                timeout,
            } => {
                let text = self.render(question, vars);
                let sent = self.fx.send(Outgoing::text(text, true)).await?;
                Ok(Wait {
                    into: into.clone(),
                    awaiting: Awaiting::Answer {
                        question: sent.id,
                        mode: *answer,
                    },
                    timeout: *timeout,
                })
            }
            Action::Poll {
                question,
                into,
                multiple,
                options,
            } => {
                let options: Vec<String> = options.iter().map(|o| self.render(o, vars)).collect();
                let poll = Outgoing {
                    body: OutBody::Poll {
                        question: self.render(question, vars),
                        options: options.clone(),
                        multiple: *multiple,
                    },
                    quote: false,
                    to: None,
                    ordered: true,
                    name: None,
                };
                let sent = self.fx.send(poll).await?;
                Ok(Wait {
                    into: into.clone(),
                    awaiting: Awaiting::Vote {
                        poll: sent.id,
                        options,
                        multiple: *multiple,
                    },
                    timeout: None,
                })
            }
            _ => Err("only `ask` and `poll` wait for an answer".into()),
        }
    }

    /// The actions that do something outside the flow and then go on.
    async fn effect(&mut self, action: &Action, cur: &mut Cursor) -> Result<(), String> {
        match action {
            Action::Reply { text, name } => {
                let out = Outgoing {
                    name: name.clone(),
                    ..Outgoing::text(self.render(text, &cur.vars), true)
                };
                self.fx.send(out).await?;
            }
            Action::Send { text, to, name } => {
                let out = Outgoing {
                    to: to.as_ref().map(|t| self.render(t, &cur.vars)),
                    name: name.clone(),
                    ..Outgoing::text(self.render(text, &cur.vars), false)
                };
                self.fx.send(out).await?;
            }
            Action::React(emoji) => {
                let out = Outgoing {
                    body: OutBody::React(self.render(emoji, &cur.vars)),
                    quote: false,
                    to: None,
                    ordered: true,
                    name: None,
                };
                self.fx.send(out).await?;
            }
            Action::Sticker { from, name } => self.sticker(*from, name.clone()).await?,
            Action::DeleteMessage { target } => self.delete_message(*target).await?,
            Action::RemoveMember { who } => {
                let who = who.as_ref().map(|w| self.render(w, &cur.vars));
                self.remove_member(who).await?;
            }
            Action::Set { var, value } => {
                let value = Value::Text(self.render(value, &cur.vars));
                cur.vars.insert(var.clone(), value);
            }
            Action::Map {
                var,
                value,
                cases,
                otherwise,
                ignore_case,
            } => {
                let value = self.render(value, &cur.vars);
                let result = self
                    .map_case(&value, cases, *ignore_case, &cur.vars)?
                    .or(otherwise.as_ref())
                    .ok_or_else(|| format!("`map` into `{var}`: `{value}` matches no case"))?;
                let result = Value::Text(self.render(result, &cur.vars));
                cur.vars.insert(var.clone(), result);
            }
            Action::Add { var, amount } => {
                let current = cur.vars.get(var).map_or_else(String::new, Value::render);
                let current = if current.trim().is_empty() {
                    0.0
                } else {
                    number(&current)?
                };
                let sum = current + number(&self.render(amount, &cur.vars))?;
                cur.vars
                    .insert(var.clone(), Value::Text(format_number(sum)));
            }
            Action::Save { store, key, fields } => {
                let record: Record = fields
                    .iter()
                    .map(|(name, value)| (name.clone(), self.render(value, &cur.vars)))
                    .collect();
                let key = record_key("save", store, key, self.render(key, &cur.vars))?;
                self.fx.store_put(store, &key, record).await?;
            }
            Action::Search {
                store,
                filters,
                into,
                wheres,
            } => {
                let list = self.search(store, filters, wheres, &cur.vars).await?;
                cur.vars.insert(into.clone(), list);
            }
            Action::Update { store, key, fields } => {
                self.update(store, key, fields, &cur.vars).await?;
            }
            Action::Delete { store, key } => {
                let key = record_key("delete", store, key, self.render(key, &cur.vars))?;
                self.fx.store_delete(store, &key).await?;
            }
            Action::Run { script, into } => self.run_script(script, into.as_deref(), cur).await?,
            // Control flow and waiting are handled by `act`.
            Action::If { .. }
            | Action::Try { .. }
            | Action::While { .. }
            | Action::For { .. }
            | Action::Ask { .. }
            | Action::Poll { .. }
            | Action::Stop => {}
        }
        Ok(())
    }

    /// The records of a `search`, as a list of records with their `key`.
    /// Equality runs in SQL, on the indexes; `where` lines here, with the
    /// comparisons conditions use.
    async fn search(
        &mut self,
        store: &str,
        filters: &[(String, Template)],
        wheres: &[Where],
        vars: &BTreeMap<String, Value>,
    ) -> Result<Value, String> {
        let filters: Vec<(String, String)> = filters
            .iter()
            .map(|(field, value)| (field.clone(), self.render(value, vars)))
            .collect();
        let mut found = self.fx.store_search(store, &filters).await?;
        for w in wheres {
            let operand = self.render(&w.operand, vars);
            let mut kept = Vec::with_capacity(found.len());
            for (key, record) in found {
                let value = if w.field == "key" {
                    key.as_str()
                } else {
                    record.get(&w.field).map_or("", String::as_str)
                };
                if compare(&w.op, value, &operand, w.ignore_case)? {
                    kept.push((key, record));
                }
            }
            found = kept;
        }
        Ok(Value::List(
            found
                .into_iter()
                .map(|(key, mut record)| {
                    record.insert("key".to_owned(), key);
                    Value::Record(record)
                })
                .collect(),
        ))
    }

    /// The result of the first `map` line `value` matches: a text equal to
    /// it (spaces at either end ignored, and case when asked), or a `when`
    /// comparison it passes.
    fn map_case<'c>(
        &self,
        value: &str,
        cases: &'c [(MapCase, Template)],
        ignore_case: bool,
        vars: &BTreeMap<String, Value>,
    ) -> Result<Option<&'c Template>, String> {
        let fold = |s: &str| {
            let s = s.trim();
            if ignore_case {
                s.to_lowercase()
            } else {
                s.to_owned()
            }
        };
        for (case, result) in cases {
            let hit = match case {
                MapCase::Is(text) => fold(text) == fold(value),
                MapCase::When { op, operand } => {
                    compare(op, value, &self.render(operand, vars), ignore_case)?
                }
            };
            if hit {
                return Ok(Some(result));
            }
        }
        Ok(None)
    }

    /// `delete-message`: the message replied to, or the one being handled.
    async fn delete_message(&mut self, target: MessageTarget) -> Result<(), String> {
        let message = match target {
            MessageTarget::Quoted => self.ctx.quoted.as_ref(),
            MessageTarget::Message => self.ctx.message.as_ref(),
        };
        let message = message.ok_or("`delete-message`: the message does not reply to one")?;
        self.fx.delete_message(message.clone()).await
    }

    /// `remove-member`: the one named, else the first mentioned, else the
    /// author of the message replied to.
    async fn remove_member(&mut self, named: Option<String>) -> Result<(), String> {
        let group = self.ctx.chat.clone();
        if !is_group(&group) {
            return Err("`remove-member` only works in a group".into());
        }
        let who = match named {
            Some(who) if who.trim().is_empty() => {
                return Err("`remove-member`: the person to remove is empty".into());
            }
            Some(who) => who.trim().to_owned(),
            None => self
                .ctx
                .mentions
                .first()
                .cloned()
                .or_else(|| {
                    let quoted = self.ctx.quoted.as_ref().filter(|q| !q.from_me)?;
                    quoted.participant.clone()
                })
                .ok_or("`remove-member`: mention someone or reply to their message")?,
        };
        self.fx.remove_member(&group, &who).await
    }

    /// `sticker`: sends the media as a sticker, quoting the message.
    async fn sticker(&mut self, from: MediaSource, name: Option<String>) -> Result<(), String> {
        let media = self
            .ctx
            .media_from(from)
            .map_err(|why| format!("`sticker`: {why}"))?;
        let out = Outgoing {
            body: OutBody::Sticker(Box::new(media.clone())),
            quote: true,
            to: None,
            ordered: true,
            name,
        };
        self.fx.send(out).await.map(|_| ())
    }

    /// `update`: merges fields into an existing record; no record fails.
    async fn update(
        &mut self,
        store: &str,
        key: &Template,
        fields: &[(String, Template)],
        vars: &BTreeMap<String, Value>,
    ) -> Result<(), String> {
        let fields: Record = fields
            .iter()
            .map(|(name, value)| (name.clone(), self.render(value, vars)))
            .collect();
        let key = record_key("update", store, key, self.render(key, vars))?;
        if self.fx.store_update(store, &key, fields).await? {
            Ok(())
        } else {
            Err(format!(
                "`update` in store `{store}`: no record under key `{key}`"
            ))
        }
    }

    async fn run_script(
        &mut self,
        script: &Script,
        into: Option<&str>,
        cur: &mut Cursor,
    ) -> Result<(), String> {
        let (program, result) = self.script(&script.argv, script.timeout, &cur.vars).await?;
        if let Some(var) = into {
            if result.status != Some(0) {
                return Err(exit_failure(&program, &result));
            }
            cur.vars
                .insert(var.to_owned(), Value::text(result.stdout.trim()));
            return Ok(());
        }
        let messages = script_messages(&program, script.timeout, &result, script.output)?;
        for message in messages {
            self.fx.send(message).await?;
        }
        Ok(())
    }

    /// Starts a script and waits for it. A run that was killed (timeout or
    /// signal) is an error; any exit status is returned.
    async fn script(
        &mut self,
        argv: &[Template],
        timeout: Duration,
        vars: &BTreeMap<String, Value>,
    ) -> Result<(String, ScriptResult), String> {
        let argv: Vec<String> = argv.iter().map(|t| self.render(t, vars)).collect();
        let program = argv.first().cloned().unwrap_or_default();
        let call = ScriptCall {
            argv,
            timeout,
            vars: vars.clone(),
        };
        let result = self.fx.run(call).await?;
        if result.status.is_none() {
            return Err(stopped(&program, timeout));
        }
        Ok((program, result))
    }

    fn eval<'b>(
        &'b mut self,
        condition: &'b Condition,
        vars: &'b BTreeMap<String, Value>,
    ) -> Pin<Box<dyn Future<Output = Result<bool, String>> + Send + 'b>> {
        Box::pin(async move {
            match condition {
                Condition::Compare {
                    value,
                    op,
                    operand,
                    ignore_case,
                } => compare(
                    op,
                    &self.render(value, vars),
                    &self.render(operand, vars),
                    *ignore_case,
                ),
                Condition::Stored { store, key } => {
                    // No record has an empty key; an event with no sender
                    // (`{{sender.lid}}` empty) simply has nothing stored.
                    let key = self.render(key, vars);
                    if key.trim().is_empty() {
                        return Ok(false);
                    }
                    Ok(self.fx.store_get(store, &key).await?.is_some())
                }
                Condition::Admin { who, negate } => {
                    let group = self.ctx.chat.clone();
                    if !is_group(&group) {
                        return Err("`admin` only works in a group".into());
                    }
                    let who = self.render(who, vars);
                    let admin =
                        !who.trim().is_empty() && self.fx.is_admin(&group, who.trim()).await?;
                    Ok(admin != *negate)
                }
                Condition::Run(argv) => {
                    let (program, result) = self.script(argv, DEFAULT_SCRIPT_TIMEOUT, vars).await?;
                    match result.status {
                        Some(0) => Ok(true),
                        Some(1) => Ok(false),
                        _ => Err(exit_failure(&program, &result)),
                    }
                }
                Condition::All(all) => {
                    for c in all {
                        if !self.eval(c, vars).await? {
                            return Ok(false);
                        }
                    }
                    Ok(true)
                }
                Condition::Any(any) => {
                    for c in any {
                        if self.eval(c, vars).await? {
                            return Ok(true);
                        }
                    }
                    Ok(false)
                }
                Condition::None(none) => {
                    for c in none {
                        if self.eval(c, vars).await? {
                            return Ok(false);
                        }
                    }
                    Ok(true)
                }
            }
        })
    }

    fn render(&self, template: &Template, vars: &BTreeMap<String, Value>) -> String {
        render(template, self.ctx, vars)
    }
}

/// A record key, refused when it came out empty: a record under an empty key
/// is one nothing can find, and a `delete` of it removes the wrong one.
fn record_key(
    action: &str,
    store: &str,
    template: &Template,
    key: String,
) -> Result<String, String> {
    if key.trim().is_empty() {
        let written: String = template
            .parts()
            .iter()
            .map(|p| match p {
                Part::Text(t) => t.clone(),
                Part::Path(path) => format!("{{{{{path}}}}}"),
            })
            .collect();
        return Err(format!(
            "`{action}` in store `{store}`: key=\"{written}\" came out empty"
        ));
    }
    Ok(key)
}

fn render(template: &Template, ctx: &Context, vars: &BTreeMap<String, Value>) -> String {
    template
        .parts()
        .iter()
        .map(|part| match part {
            Part::Text(text) => text.clone(),
            Part::Path(path) => lookup(path, ctx, vars).render(),
        })
        .collect()
}

/// A built-in (`sender.name`) or a flow variable (`p.nome`); a value that
/// does not exist for this event reads as empty text.
fn lookup(path: &Path, ctx: &Context, vars: &BTreeMap<String, Value>) -> Value {
    if let Some(value) = ctx.builtin(&path.to_string()) {
        return value.clone();
    }
    vars.get(path.root())
        .and_then(|v| v.get(&path.segments[1..]))
        .unwrap_or_else(|| Value::text(""))
}

/// What a finished script sends (docs/contract.md, "Output"): nothing
/// unless it exited 0, then its stdout read as `output` says. Shared by the
/// `run` action and by `forward`.
pub fn script_messages(
    program: &str,
    timeout: Duration,
    result: &ScriptResult,
    output: Output,
) -> Result<Vec<Outgoing>, String> {
    match result.status {
        None => return Err(stopped(program, timeout)),
        Some(0) => {}
        Some(_) => return Err(exit_failure(program, result)),
    }
    match output {
        Output::Text => Ok(output::text(&result.stdout)),
        Output::Json => output::json(&result.stdout).map_err(|e| format!("`{program}`: {e}")),
    }
}

fn stopped(program: &str, timeout: Duration) -> String {
    format!(
        "`{program}` was stopped before it finished (timeout: {}s)",
        timeout.as_secs()
    )
}

fn exit_failure(program: &str, result: &ScriptResult) -> String {
    let status = result
        .status
        .map_or_else(|| "a signal".to_owned(), |s| format!("status {s}"));
    // The last thing a failing script printed is usually why it failed.
    match result.stderr.lines().rev().find(|l| !l.trim().is_empty()) {
        Some(why) => format!("`{program}` exited with {status}: {}", why.trim()),
        None => format!("`{program}` exited with {status}"),
    }
}

fn compare(op: &CompareOp, value: &str, operand: &str, ignore_case: bool) -> Result<bool, String> {
    let fold = |s: &str| {
        if ignore_case {
            s.to_lowercase()
        } else {
            s.to_owned()
        }
    };
    let (v, o) = (fold(value), fold(operand));
    Ok(match op {
        // Text typed on a phone often ends in a space; it is not part of the answer.
        CompareOp::Equals => v.trim() == o.trim(),
        CompareOp::NotEquals => v.trim() != o.trim(),
        CompareOp::Contains => v.contains(&o),
        CompareOp::NotContains => !v.contains(&o),
        CompareOp::StartsWith => v.starts_with(&o),
        CompareOp::EndsWith => v.ends_with(&o),
        CompareOp::Matches(re) => matches(re.as_ref(), value, operand, ignore_case)?,
        CompareOp::NotMatches(re) => !matches(re.as_ref(), value, operand, ignore_case)?,
        CompareOp::Gt => number(value)? > number(operand)?,
        CompareOp::Gte => number(value)? >= number(operand)?,
        CompareOp::Lt => number(value)? < number(operand)?,
        CompareOp::Lte => number(value)? <= number(operand)?,
    })
}

/// A pattern compiled at load, or one with placeholders compiled now.
fn matches(
    re: Option<&Regex>,
    value: &str,
    pattern: &str,
    ignore_case: bool,
) -> Result<bool, String> {
    if let Some(re) = re {
        return Ok(re.is_match(value));
    }
    RegexBuilder::new(pattern)
        .case_insensitive(ignore_case)
        .build()
        .map(|re| re.is_match(value))
        .map_err(|e| format!("`{pattern}` is not a valid regular expression: {e}"))
}

/// A number as text: no `.0` on a whole number, and no float noise
/// (0.1 + 0.2 is `0.3`).
fn format_number(x: f64) -> String {
    let rounded = format!("{x:.10}");
    let trimmed = rounded.trim_end_matches('0').trim_end_matches('.');
    if trimmed == "-0" {
        "0".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn number(text: &str) -> Result<f64, String> {
    crate::contract::model::number(text).ok_or_else(|| format!("`{text}` is not a number"))
}

fn root_block(bot: &Bot, root: Root) -> Option<&Block> {
    match (root, &bot.handler) {
        (Root::Command(i), Some(Handler::Commands(c))) => c.commands.get(i).map(|c| &c.body),
        (Root::Flow, Some(Handler::Flow(block))) => Some(block),
        (Root::On(i), _) => bot.on.get(i).map(|h| &h.body),
        _ => None,
    }
}

/// A failure: unwinds to the innermost `try` around it and runs its `catch`
/// with `{{error.message}}`, or goes on after the `try` when it has none. With
/// no `try` around, the run fails.
fn catch(bot: &Bot, cur: &mut Cursor, reason: String) -> Result<(), String> {
    let Some(at) = cur.frames.iter().rposition(|f| f.kind == FrameKind::Try) else {
        return Err(reason);
    };
    let body = cur.frames[at].path.clone();
    cur.frames.truncate(at);
    let (step, parent) = body.split_last().ok_or(CHANGED)?;
    let has_catch = matches!(
        resolve(bot, cur.root, parent).and_then(|b| b.get(step.action)),
        Some(Action::Try { catch: Some(_), .. })
    );
    if has_catch {
        let mut path = parent.to_vec();
        path.push(Step {
            action: step.action,
            sub: Sub::Else,
        });
        cur.frames.push(Frame::block(path));
        let error: Record = [("message".to_owned(), reason)].into();
        cur.vars.insert("error".to_owned(), Value::Record(error));
    }
    Ok(())
}

fn resolve<'b>(bot: &'b Bot, root: Root, path: &[Step]) -> Option<&'b Block> {
    let mut block = root_block(bot, root)?;
    for step in path {
        block = match (block.get(step.action)?, step.sub) {
            (Action::If { branches, .. }, Sub::Branch(n)) => &branches.get(n)?.1,
            (
                Action::If {
                    otherwise: Some(otherwise),
                    ..
                },
                Sub::Else,
            ) => otherwise,
            (
                Action::While { body, .. } | Action::For { body, .. } | Action::Try { body, .. },
                Sub::Body,
            ) => body,
            (
                Action::Try {
                    catch: Some(catch), ..
                },
                Sub::Else,
            ) => catch,
            _ => return None,
        };
    }
    Some(block)
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
