//! Which bots an event goes to: the account each bot speaks through, its
//! `listen` rules and triggers (docs/contract.md, "listen").
//!
//! Routing is a pure function of the event and what the router remembers
//! (the accounts' identities and the messages the bots sent), so it is tested
//! without a socket.

use std::collections::{HashMap, VecDeque};

use crate::contract::Bot;
use crate::contract::model::{EventKind, Handler, Listen, ListenRule, Scope, Trigger};
use crate::event::{self, Event, EventBody, Message, Sender};
use crate::jid;
use crate::relay::Account;

/// How many sent message ids are remembered, to drop their echoes and to tell
/// which bot a reply is for. A reply to an older message reaches no bot.
const SENT_MEMORY: usize = 10_000;

/// An account's own identity, without device suffixes: the bots' "me".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Identity {
    pub phone: Option<String>,
    pub lid: Option<String>,
}

impl Identity {
    /// Adds a jid of the account (either namespace).
    pub fn learn(&mut self, jid: &str) {
        if jid.is_empty() {
            return;
        }
        let bare = jid::bare(jid);
        if jid::is_lid(&bare) {
            self.lid = Some(bare);
        } else if jid::is_phone(&bare) {
            self.phone = Some(bare);
        }
    }

    pub fn is(&self, jid: &str) -> bool {
        let bare = jid::bare(jid);
        self.phone.as_deref() == Some(bare.as_str()) || self.lid.as_deref() == Some(bare.as_str())
    }

    /// The user parts a mention of the account is written with (`@<user>`).
    fn users(&self) -> impl Iterator<Item = &str> {
        self.phone.iter().chain(&self.lid).map(|j| jid::user(j))
    }
}

/// One event for one bot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivery {
    /// The bot's index, in the order given to [`Router::new`].
    pub bot: usize,
    pub kind: EventKind,
    /// Whether the message passed its conversation's trigger. A message that
    /// did not is still delivered: it may answer a waiting `ask`. Always true
    /// for events other than messages.
    pub triggered: bool,
    /// For a message, its text without the leading mention of the bot.
    pub text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("bot `{bot}`: wamux has no account `{account}` (it has: {known})")]
pub struct UnknownAccount {
    pub bot: String,
    pub account: String,
    pub known: String,
}

struct Routed {
    account: String,
    listen: Listen,
    handles: Vec<EventKind>,
    presence: Vec<String>,
}

pub struct Router {
    bots: Vec<Routed>,
    identities: HashMap<String, Identity>,
    sent: SentLog,
}

impl Router {
    /// Matches each bot's `account` with a wamux account, by uuid or by the
    /// name the operator gave it.
    pub fn new(bots: &[Bot], accounts: &[Account]) -> Result<Self, Vec<UnknownAccount>> {
        let mut routed = Vec::new();
        let mut unknown = Vec::new();
        for bot in bots {
            let found = accounts.iter().find(|a| {
                a.uuid == bot.account
                    || (!a.external_ref.is_empty() && a.external_ref == bot.account)
            });
            match found {
                Some(account) => routed.push(Routed {
                    account: account.uuid.clone(),
                    listen: bot.listen.clone(),
                    handles: handled_events(bot),
                    presence: bot.presence.clone(),
                }),
                None => unknown.push(UnknownAccount {
                    bot: bot.name.clone(),
                    account: bot.account.clone(),
                    known: known_accounts(accounts),
                }),
            }
        }
        if !unknown.is_empty() {
            return Err(unknown);
        }
        let identities = accounts
            .iter()
            .map(|a| {
                let mut identity = Identity::default();
                identity.learn(&a.jid);
                (a.uuid.clone(), identity)
            })
            .collect();
        Ok(Self {
            bots: routed,
            identities,
            sent: SentLog::default(),
        })
    }

    /// The account uuid a bot speaks through.
    pub fn account_of(&self, bot: usize) -> &str {
        &self.bots[bot].account
    }

    pub fn identity(&self, account: &str) -> Option<&Identity> {
        self.identities.get(account)
    }

    /// Adds a jid of an account, such as its `@lid` once wamux resolves it.
    pub fn learn_identity(&mut self, account: &str, jid: &str) {
        self.identities
            .entry(account.to_owned())
            .or_default()
            .learn(jid);
    }

    /// Remembers a message a bot sent: its echo is dropped, and a reply to it
    /// is a reply to that bot.
    pub fn record_sent(&mut self, bot: usize, id: &str) {
        self.sent.record(id, bot);
    }

    pub fn route(&self, event: &Event) -> Vec<Delivery> {
        let me = self
            .identities
            .get(&event.account)
            .cloned()
            .unwrap_or_default();
        match &event.body {
            EventBody::Message(m) => self.route_message(&event.account, m, &me),
            // A reaction taken back arrives with no emoji: nothing was chosen.
            EventBody::Reaction(r)
                if !r.key.from_me && !r.emoji.is_empty() && !self.sent.has(&r.key.id) =>
            {
                self.route_in_conversation(
                    &event.account,
                    EventKind::Reaction,
                    &r.key.chat,
                    &r.sender,
                )
            }
            EventBody::Receipt(r) => {
                let reader = Sender {
                    jid: r.sender.clone(),
                    ..Sender::default()
                };
                self.route_in_conversation(&event.account, EventKind::Receipt, &r.chat, &reader)
            }
            EventBody::Call(c) => {
                let caller = Sender {
                    jid: c.from.clone(),
                    ..Sender::default()
                };
                self.route_in_conversation(&event.account, EventKind::Call, &c.from, &caller)
            }
            EventBody::Presence(p) => self
                .candidates(&event.account, EventKind::Presence)
                .filter(|(_, bot)| bot.presence.iter().any(|c| jid::names(c, &p.jid)))
                .map(|(i, _)| delivery(i, EventKind::Presence, true, None))
                .collect(),
            // A vote goes to the bot that sent the poll, which only the store
            // remembers for long enough; the runtime routes it.
            EventBody::Reaction(_)
            | EventBody::PollVote(_)
            | EventBody::ServerAck(_)
            | EventBody::Connection(_) => Vec::new(),
        }
    }

    fn route_message(&self, account: &str, m: &Message, me: &Identity) -> Vec<Delivery> {
        // Our own sends come back as messages; edits and deletions are not
        // new messages to act on.
        if m.key.from_me || self.sent.has(&m.key.id) || m.is_edit || m.is_delete {
            return Vec::new();
        }
        let replied_to = m.quoted.as_ref().and_then(|q| self.sent.bot(&q.id));
        let text = strip_mention(&m.text, me);
        self.candidates(account, EventKind::Message)
            .filter_map(|(i, bot)| {
                let rule = scope_rule(&bot.listen, &m.key.chat, &m.sender)?;
                let triggered = fires(rule.trigger, m, me, replied_to == Some(i));
                Some(delivery(
                    i,
                    EventKind::Message,
                    triggered,
                    Some(text.clone()),
                ))
            })
            .collect()
    }

    fn route_in_conversation(
        &self,
        account: &str,
        kind: EventKind,
        chat: &str,
        sender: &Sender,
    ) -> Vec<Delivery> {
        self.candidates(account, kind)
            .filter(|(_, bot)| scope_rule(&bot.listen, chat, sender).is_some())
            .map(|(i, _)| delivery(i, kind, true, None))
            .collect()
    }

    /// The bots on `account` that handle `kind`.
    fn candidates<'a>(
        &'a self,
        account: &'a str,
        kind: EventKind,
    ) -> impl Iterator<Item = (usize, &'a Routed)> + 'a {
        self.bots
            .iter()
            .enumerate()
            .filter(move |(_, bot)| bot.account == account && bot.handles.contains(&kind))
    }
}

fn delivery(bot: usize, kind: EventKind, triggered: bool, text: Option<String>) -> Delivery {
    Delivery {
        bot,
        kind,
        triggered,
        text,
    }
}

fn handled_events(bot: &Bot) -> Vec<EventKind> {
    let mut kinds: Vec<EventKind> = bot.on.iter().map(|h| h.event).collect();
    match &bot.handler {
        Some(Handler::Commands(_) | Handler::Flow(_)) => kinds.push(EventKind::Message),
        Some(Handler::Forward(f)) => kinds.extend(&f.events),
        None => {}
    }
    kinds
}

fn known_accounts(accounts: &[Account]) -> String {
    if accounts.is_empty() {
        return "none".to_owned();
    }
    accounts
        .iter()
        .map(|a| {
            if a.external_ref.is_empty() {
                a.uuid.clone()
            } else {
                format!("{} ({})", a.external_ref, a.uuid)
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The `listen` line that covers a conversation: the most specific one.
fn scope_rule<'a>(listen: &'a Listen, chat: &str, sender: &Sender) -> Option<&'a ListenRule> {
    let rules = &listen.rules;
    if event::is_group(chat) {
        let chat = jid::bare(chat);
        rules
            .iter()
            .find(|r| matches!(&r.scope, Scope::Group(g) if jid::bare(g) == chat))
            .or_else(|| rules.iter().find(|r| r.scope == Scope::Groups))
    } else {
        let people: Vec<&str> = [Some(chat), Some(sender.jid.as_str()), sender.alt.as_deref()]
            .into_iter()
            .flatten()
            .filter(|j| !j.is_empty())
            .collect();
        rules
            .iter()
            .find(|r| matches!(&r.scope, Scope::Contact(c) if people.iter().any(|j| jid::names(c, j))))
            .or_else(|| rules.iter().find(|r| r.scope == Scope::Dm))
    }
}

fn fires(trigger: Trigger, m: &Message, me: &Identity, replied_to_this_bot: bool) -> bool {
    let mentioned = m.mentions.iter().any(|j| me.is(j));
    match trigger {
        Trigger::All => true,
        Trigger::Mention => mentioned,
        Trigger::Reply => replied_to_this_bot,
        Trigger::MentionOrReply => mentioned || replied_to_this_bot,
    }
}

/// `@5561999990000 !cadastro` becomes `!cadastro` when the mention is of the
/// bot's account. A mention of anyone else is left alone.
fn strip_mention(text: &str, me: &Identity) -> String {
    let Some(after_at) = text.trim_start().strip_prefix('@') else {
        return text.to_owned();
    };
    for user in me.users() {
        let Some(rest) = after_at.strip_prefix(user) else {
            continue;
        };
        // `@123` must not match the start of `@1234`.
        if rest.chars().next().is_none_or(|c| !c.is_alphanumeric()) {
            return rest
                .trim_start_matches(|c: char| c.is_whitespace() || c == ',' || c == ':')
                .to_owned();
        }
    }
    text.to_owned()
}

/// Message ids the bots sent, oldest first, capped at [`SENT_MEMORY`].
#[derive(Default)]
struct SentLog {
    order: VecDeque<String>,
    by_id: HashMap<String, usize>,
}

impl SentLog {
    fn record(&mut self, id: &str, bot: usize) {
        if self.by_id.insert(id.to_owned(), bot).is_some() {
            return;
        }
        self.order.push_back(id.to_owned());
        if self.order.len() > SENT_MEMORY
            && let Some(oldest) = self.order.pop_front()
        {
            self.by_id.remove(&oldest);
        }
    }

    fn has(&self, id: &str) -> bool {
        self.by_id.contains_key(id)
    }

    fn bot(&self, id: &str) -> Option<usize> {
        self.by_id.get(id).copied()
    }
}

#[cfg(test)]
#[path = "router_tests.rs"]
mod tests;
