//! What a position's queue does with each job.

use std::sync::{Arc, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use tracing::{debug, warn};

use crate::contract::Bot;
use crate::contract::model::{AnswerMode, EventKind, Forward, Handler, Unknown};
use crate::event::{Event, EventBody, PollVote};
use crate::flow::engine::{
    command_vars, entry_for_event, entry_for_message, entry_for_reaction, render_plain, resume,
    script_messages, start, start_with,
};
use crate::flow::{
    Awaiting, Context, Cursor, Effects, Entry, Outcome, Outgoing, ScriptCall, Value,
};
use crate::router::Delivery;
use crate::store::{Position, SavedPoll};

use super::live::{Live, Shared};
use super::{Job, LoadedBot};

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Whether the bot hands events of this kind to its `forward` script.
pub fn forwards(bot: &Bot, kind: EventKind) -> bool {
    matches!(&bot.handler, Some(Handler::Forward(f)) if f.events.contains(&kind))
}

/// Whether a saved position is past its time: the `timeout` of the `ask` it
/// waits on, or else the bot's `expire-after`.
pub fn expired(bot: &Bot, saved: &Position, now: i64) -> bool {
    let wait_timeout = serde_json::from_str::<Cursor>(&saved.cursor)
        .ok()
        .and_then(|c| c.waiting.and_then(|w| w.timeout));
    let Some(limit) = wait_timeout.or_else(|| bot.memory.expire.as_ref().map(|e| e.after)) else {
        return false;
    };
    let limit_ms = i64::try_from(limit.as_millis()).unwrap_or(i64::MAX);
    now.saturating_sub(saved.updated_ms) >= limit_ms
}

pub async fn job(loaded: &LoadedBot, bot: usize, position: &str, job: Job, shared: &Shared) {
    match job {
        Job::Event(event, delivery) => {
            on_event(loaded, bot, position, &event, &delivery, shared).await;
        }
        Job::Expire { updated_ms } => expire(loaded, bot, position, updated_ms, shared).await,
    }
}

async fn on_event(
    loaded: &LoadedBot,
    bot: usize,
    position: &str,
    event: &Arc<Event>,
    delivery: &Delivery,
    shared: &Shared,
) {
    let spec = &loaded.bot;
    debug!(
        "bot `{}`: {} for {position}",
        spec.name,
        delivery.kind.name()
    );
    if delivery.kind == EventKind::PollVote {
        on_vote(loaded, bot, position, event, shared).await;
        return;
    }
    if delivery.kind == EventKind::Reaction {
        on_reaction(loaded, bot, position, event, shared).await;
        return;
    }
    let mut ctx = Context::new(&spec.name, &event.account, event, delivery.text.as_deref());
    let identity = shared
        .router
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .identity(&event.account)
        .cloned()
        .unwrap_or_default();
    ctx.know_self(|j| identity.is(j));
    let mut live = Live {
        shared,
        bot,
        bot_name: &spec.name,
        account: &event.account,
        dir: loaded.dir.clone(),
        ctx: &ctx,
    };
    match &spec.handler {
        Some(Handler::Forward(forward)) if forward.events.contains(&delivery.kind) => {
            if delivery.triggered {
                run_forward(spec, forward, &ctx, &mut live).await;
            }
        }
        _ if delivery.kind == EventKind::Message => {
            on_message(spec, position, event, delivery, &ctx, &mut live).await;
        }
        _ => {
            if let Some(root) = entry_for_event(spec, delivery.kind) {
                let (cursor, outcome) = start(spec, root, &ctx, &mut live).await;
                save(&live, position, &cursor, outcome).await;
            }
        }
    }
}

async fn on_message(
    bot: &Bot,
    position: &str,
    event: &Event,
    delivery: &Delivery,
    ctx: &Context,
    live: &mut Live<'_>,
) {
    let text = delivery.text.clone().unwrap_or_default();
    let entry = if delivery.triggered {
        entry_for_message(bot, &text)
    } else {
        Entry::Ignore
    };
    // A command always starts over, abandoning a question not yet answered;
    // otherwise `answers any` would hold a person in an `ask` until it expires.
    let is_command =
        matches!(entry, Entry::Run(_)) && matches!(bot.handler, Some(Handler::Commands(_)));
    let saved = if is_command {
        None
    } else {
        load(live, position).await
    };
    if let Some(mut cursor) = saved {
        if answers(bot, &cursor, event, delivery) {
            let into = cursor
                .waiting
                .as_ref()
                .map_or("", |w| w.into.as_str())
                .to_owned();
            debug!(
                "bot `{}`: the message answers the wait for `{into}`",
                bot.name
            );
            let outcome = resume(bot, &mut cursor, Value::text(text), ctx, live).await;
            save(live, position, &cursor, outcome).await;
            return;
        }
        // A flow has no command to start over with: a question waits for its
        // answer (or for the position to expire) instead of being dropped by
        // a message that does not answer it.
        if matches!(bot.handler, Some(Handler::Flow(_))) && cursor.waiting.is_some() {
            debug!(
                "bot `{}`: ignored: a question waits, and this message does not answer it",
                bot.name
            );
            return;
        }
    }
    match entry {
        Entry::Run(root) => {
            debug!("bot `{}`: runs {}", bot.name, describe(bot, root));
            let vars = command_vars(bot, &text).unwrap_or_default();
            let (cursor, outcome) = start_with(bot, root, vars, ctx, live).await;
            save(live, position, &cursor, outcome).await;
        }
        Entry::Reply(reply) => {
            debug!(
                "bot `{}`: unknown command, sending the `unknown` reply",
                bot.name
            );
            let text = render_plain(&reply, ctx);
            if let Err(e) = live.send(Outgoing::text(text, true)).await {
                warn!("bot `{}`: cannot answer an unknown command: {e}", bot.name);
            }
        }
        Entry::Ignore if !delivery.triggered => {
            debug!(
                "bot `{}`: ignored: the message did not pass the trigger and answers nothing",
                bot.name
            );
        }
        Entry::Ignore => {
            debug!(
                "bot `{}`: ignored: not a command, and nothing waits for an answer",
                bot.name
            );
        }
    }
}

/// A reaction: to this bot's messages by default, to one of its named
/// messages with `message=`, to anything with `scope="all"`. A `forward`
/// script gets reactions to the bot's own messages.
async fn on_reaction(
    loaded: &LoadedBot,
    bot: usize,
    position: &str,
    event: &Event,
    shared: &Shared,
) {
    let spec = &loaded.bot;
    let EventBody::Reaction(reaction) = &event.body else {
        return;
    };
    let store = Arc::clone(&shared.store);
    let target = reaction.target.id.clone();
    let sent =
        if let Ok(Ok(sent)) = tokio::task::spawn_blocking(move || store.sent_by(&target)).await {
            sent
        } else {
            warn!(
                "bot `{}`: cannot tell who sent the reacted message",
                spec.name
            );
            None
        };
    let (own, name) = match &sent {
        Some((sender, name)) => (*sender == spec.name, name.as_deref()),
        None => (false, None),
    };
    let ctx =
        Context::new(&spec.name, &event.account, event, None).with_reacted(name.filter(|_| own));
    let mut live = Live {
        shared,
        bot,
        bot_name: &spec.name,
        account: &event.account,
        dir: loaded.dir.clone(),
        ctx: &ctx,
    };
    if let Some(Handler::Forward(forward)) = &spec.handler {
        if own && forward.events.contains(&EventKind::Reaction) {
            run_forward(spec, forward, &ctx, &mut live).await;
        }
        return;
    }
    let Some(root) = entry_for_reaction(spec, own, name) else {
        debug!(
            "bot `{}`: no `on \"reaction\"` takes {} to {} (sent by this bot: {own})",
            spec.name, reaction.emoji, reaction.target.id
        );
        return;
    };
    debug!(
        "bot `{}`: {} to {} (sent by this bot: {own}, name: {}) runs {}",
        spec.name,
        reaction.emoji,
        reaction.target.id,
        name.unwrap_or("-"),
        describe(spec, root)
    );
    let (cursor, outcome) = start(spec, root, &ctx, &mut live).await;
    save(&live, position, &cursor, outcome).await;
}

/// A vote on one of this bot's polls: it answers the `poll` the voter's flow
/// waits on, or else goes to `on "poll-vote"` or the `forward` script.
async fn on_vote(loaded: &LoadedBot, bot: usize, position: &str, event: &Event, shared: &Shared) {
    let spec = &loaded.bot;
    let EventBody::PollVote(vote) = &event.body else {
        return;
    };
    let store = Arc::clone(&shared.store);
    let id = vote.poll.id.clone();
    let Ok(Ok(Some(poll))) = tokio::task::spawn_blocking(move || store.poll(&id)).await else {
        warn!(
            "bot `{}`: poll {} is not on record",
            spec.name, vote.poll.id
        );
        return;
    };
    let Some(chosen) = open_vote(shared, &poll, vote).await else {
        warn!(
            "bot `{}`: a vote on poll {} does not open",
            spec.name, poll.id
        );
        return;
    };
    debug!(
        "bot `{}`: vote on poll {} from {}: {chosen:?}",
        spec.name, poll.id, vote.sender.jid
    );
    // Taking a vote back leaves nothing chosen; the flow keeps waiting.
    if chosen.is_empty() {
        return;
    }
    let ctx = Context::new(&spec.name, &event.account, event, None).with_vote(&chosen);
    let mut live = Live {
        shared,
        bot,
        bot_name: &spec.name,
        account: &event.account,
        dir: loaded.dir.clone(),
        ctx: &ctx,
    };
    if let Some(Handler::Forward(forward)) = &spec.handler {
        if forward.events.contains(&EventKind::PollVote) {
            run_forward(spec, forward, &ctx, &mut live).await;
        }
        return;
    }
    if let Some(mut cursor) = load(&live, position).await
        && matches!(
            cursor.waiting.as_ref().map(|w| &w.awaiting),
            Some(Awaiting::Vote { poll: waited, .. }) if *waited == poll.id
        )
    {
        let answer = if poll.multiple {
            Value::List(chosen.iter().map(Value::text).collect())
        } else {
            Value::text(&chosen[0])
        };
        debug!(
            "bot `{}`: the vote answers the flow at {position}",
            spec.name
        );
        let outcome = resume(spec, &mut cursor, answer, &ctx, &mut live).await;
        save(&live, position, &cursor, outcome).await;
        return;
    }
    if let Some(root) = entry_for_event(spec, EventKind::PollVote) {
        let (cursor, outcome) = start(spec, root, &ctx, &mut live).await;
        save(&live, &format!("on:poll-vote:{position}"), &cursor, outcome).await;
    }
}

/// The options the voter chose. The vote's key is derived from the poll's
/// creator and the voter, in the namespace WhatsApp used: a poll this account
/// sent is created under its `@lid` (measured by wamux-omarchy on live
/// accounts), so that pair is tried first and the phone pair after.
async fn open_vote(shared: &Shared, poll: &SavedPoll, vote: &PollVote) -> Option<Vec<String>> {
    let me = shared
        .router
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .identity(&poll.account)
        .cloned()
        .unwrap_or_default();
    let voter_phone = [Some(vote.sender.jid.as_str()), vote.sender.alt.as_deref()]
        .into_iter()
        .flatten()
        .find(|j| crate::jid::is_phone(j))
        .map(crate::jid::bare);
    let pairs = [
        (me.lid.clone(), vote.sender.lid().map(crate::jid::bare)),
        (me.phone.clone(), voter_phone),
    ];
    for (creator, voter) in pairs {
        let (Some(creator), Some(voter)) = (creator, voter) else {
            continue;
        };
        let opened = shared
            .relay
            .open_vote(
                &poll.account,
                &poll.id,
                &creator,
                &poll.secret,
                &poll.options,
                &voter,
                &vote.enc_payload,
                &vote.enc_iv,
            )
            .await;
        match opened {
            Ok(Some(chosen)) => return Some(chosen),
            Ok(None) => {}
            Err(e) => {
                warn!("cannot open a vote on poll {}: {e}", poll.id);
                return None;
            }
        }
    }
    None
}

/// Whether this message answers the `ask` the position waits on, per the
/// `answer=` of the ask or the bot's `answers`.
fn answers(bot: &Bot, cursor: &Cursor, event: &Event, delivery: &Delivery) -> bool {
    let Some(Awaiting::Answer { question, mode }) = cursor.waiting.as_ref().map(|w| &w.awaiting)
    else {
        return false;
    };
    match mode.unwrap_or(bot.listen.answers) {
        AnswerMode::Trigger => delivery.triggered,
        AnswerMode::Any => true,
        AnswerMode::Reply => matches!(
            &event.body,
            EventBody::Message(m) if m.quoted.as_ref().is_some_and(|q| &q.id == question)
        ),
    }
}

async fn run_forward(bot: &Bot, forward: &Forward, ctx: &Context, live: &mut Live<'_>) {
    let call = ScriptCall {
        argv: forward
            .script
            .argv
            .iter()
            .map(|t| render_plain(t, ctx))
            .collect(),
        timeout: forward.script.timeout,
        // A forwarded event has no flow around it.
        vars: std::collections::BTreeMap::new(),
    };
    let program = call.argv.first().cloned().unwrap_or_default();
    let timeout = call.timeout;
    let result = async {
        let result = live.run(call).await?;
        let messages = script_messages(&program, timeout, &result, forward.script.output)?;
        for message in messages {
            live.send(message).await?;
        }
        Ok::<(), String>(())
    }
    .await;
    if let Err(e) = result {
        warn!("bot `{}`: {e}", bot.name);
        if let Unknown::Reply(reply) = &forward.on_error {
            let text = render_plain(reply, ctx);
            if let Err(e) = live.send(Outgoing::text(text, true)).await {
                warn!("bot `{}`: cannot send the on-error reply: {e}", bot.name);
            }
        }
    }
}

async fn expire(loaded: &LoadedBot, bot: usize, position: &str, updated_ms: i64, shared: &Shared) {
    let spec = &loaded.bot;
    let store = Arc::clone(&shared.store);
    let (name, key) = (spec.name.clone(), position.to_owned());
    // Only if it did not move since the sweep: the person may have answered.
    let still =
        tokio::task::spawn_blocking(move || store.drop_position_saved_at(&name, &key, updated_ms))
            .await;
    if !matches!(still, Ok(Ok(true))) {
        return;
    }
    let Some(reply) = spec.memory.expire.as_ref().and_then(|e| e.reply.as_ref()) else {
        return;
    };
    // `chat/person` or `chat`; a `shared` position has no chat to answer in.
    let chat = position.split('/').next().filter(|c| c.contains('@'));
    let Some(chat) = chat else { return };
    let account = shared
        .router
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .account_of(bot)
        .to_owned();
    let ctx = Context::for_chat(&spec.name, &account, chat);
    let mut live = Live {
        shared,
        bot,
        bot_name: &spec.name,
        account: &account,
        dir: loaded.dir.clone(),
        ctx: &ctx,
    };
    let text = render_plain(reply, &ctx);
    if let Err(e) = live.send(Outgoing::text(text, false)).await {
        warn!("bot `{}`: cannot send the expiry message: {e}", spec.name);
    }
}

async fn load(live: &Live<'_>, position: &str) -> Option<Cursor> {
    let store = Arc::clone(&live.shared.store);
    let (bot, key) = (live.bot_name.to_owned(), position.to_owned());
    let saved = tokio::task::spawn_blocking(move || store.load_position(&bot, &key)).await;
    let text = match saved {
        Ok(Ok(Some(text))) => text,
        Ok(Ok(None)) => return None,
        Ok(Err(e)) => {
            warn!("bot `{}`: cannot read a position: {e}", live.bot_name);
            return None;
        }
        Err(e) => {
            warn!("bot `{}`: reading a position stopped: {e}", live.bot_name);
            return None;
        }
    };
    serde_json::from_str(&text)
        .inspect_err(|e| {
            warn!(
                "bot `{}`: a saved position does not load ({e}); starting over",
                live.bot_name
            );
        })
        .ok()
}

/// Which block a run starts in, for the log.
fn describe(bot: &Bot, root: crate::flow::Root) -> String {
    use crate::contract::model::ReactionTarget;
    use crate::flow::Root;
    match (root, &bot.handler) {
        (Root::Command(i), Some(Handler::Commands(c))) => c
            .commands
            .get(i)
            .map_or_else(String::new, |c| format!("command `{}`", c.name)),
        (Root::Flow, _) => "the flow".to_owned(),
        (Root::On(i), _) => bot.on.get(i).map_or_else(String::new, |h| match &h.target {
            ReactionTarget::Named(n) => format!("`on \"{}\" message=\"{n}\"`", h.event.name()),
            ReactionTarget::All if h.event == EventKind::Reaction => {
                "`on \"reaction\" scope=\"all\"`".to_owned()
            }
            _ => format!("`on \"{}\"`", h.event.name()),
        }),
        (Root::Command(_), _) => String::new(),
    }
}

/// Keeps a waiting position; forgets a finished or failed one.
async fn save(live: &Live<'_>, position: &str, cursor: &Cursor, outcome: Outcome) {
    match &outcome {
        Outcome::Done => debug!("bot `{}`: the run ended", live.bot_name),
        Outcome::Waiting => debug!(
            "bot `{}`: the run waits for `{}`",
            live.bot_name,
            cursor.waiting.as_ref().map_or("", |w| w.into.as_str())
        ),
        Outcome::Failed(_) => {}
    }
    let keep = match outcome {
        Outcome::Waiting => serde_json::to_string(cursor)
            .inspect_err(|e| warn!("bot `{}`: cannot save a position: {e}", live.bot_name))
            .ok(),
        Outcome::Done => None,
        Outcome::Failed(reason) => {
            warn!("bot `{}`: {reason}", live.bot_name);
            None
        }
    };
    let store = Arc::clone(&live.shared.store);
    let (bot, key) = (live.bot_name.to_owned(), position.to_owned());
    let written = tokio::task::spawn_blocking(move || match keep {
        Some(cursor) => store.save_position(&bot, &key, &cursor, now_ms()),
        None => store.drop_position(&bot, &key),
    })
    .await;
    if !matches!(written, Ok(Ok(()))) {
        warn!("bot `{}`: cannot write a position", live.bot_name);
    }
}
