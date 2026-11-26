//! What a position's queue does with each job.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use tracing::warn;

use crate::contract::Bot;
use crate::contract::model::{AnswerMode, EventKind, Forward, Handler, Output, Unknown};
use crate::event::{Event, EventBody};
use crate::flow::engine::{entry_for_event, entry_for_message, render_plain, resume, start};
use crate::flow::{
    Awaiting, Context, Cursor, Effects, Entry, Outcome, Outgoing, ScriptCall, Value, output,
};
use crate::router::Delivery;
use crate::store::Position;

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
    let ctx = Context::new(&spec.name, &event.account, event, delivery.text.as_deref());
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
    if !is_command
        && let Some(mut cursor) = load(live, position).await
        && answers(bot, &cursor, event, delivery)
    {
        let outcome = resume(bot, &mut cursor, Value::text(text), ctx, live).await;
        save(live, position, &cursor, outcome).await;
        return;
    }
    match entry {
        Entry::Run(root) => {
            let (cursor, outcome) = start(bot, root, ctx, live).await;
            save(live, position, &cursor, outcome).await;
        }
        Entry::Reply(reply) => {
            let text = render_plain(&reply, ctx);
            if let Err(e) = live.send(Outgoing::text(text, true)).await {
                warn!("bot `{}`: cannot answer an unknown command: {e}", bot.name);
            }
        }
        Entry::Ignore => {}
    }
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
    };
    let program = call.argv.first().cloned().unwrap_or_default();
    let result = async {
        let result = live.run(call).await?;
        if result.status != Some(0) {
            let why = result
                .stderr
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("");
            return Err(format!(
                "`{program}` failed ({:?}): {}",
                result.status,
                why.trim()
            ));
        }
        let messages = match forward.script.output {
            Output::Text => output::text(&result.stdout),
            Output::Json => output::json(&result.stdout)?,
        };
        for message in messages {
            live.send(message).await?;
        }
        Ok(())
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

/// Keeps a waiting position; forgets a finished or failed one.
async fn save(live: &Live<'_>, position: &str, cursor: &Cursor, outcome: Outcome) {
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
