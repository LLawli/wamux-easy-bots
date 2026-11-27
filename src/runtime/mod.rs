//! Runs every bot against wamux: reads the events, routes them, and gives
//! each position (one person in one bot, or one chat, per `memory`) its own
//! queue, so a person's messages are handled in order while different
//! people are handled in parallel.

mod acks;
mod handle;
mod live;
mod recent_media;

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio_stream::StreamExt;
use tracing::{debug, info, warn};

use crate::contract::Bot;
use crate::contract::model::{EventKind, MemoryMode};
use crate::event::{Connection, Event, EventBody};
use crate::jid;
use crate::relay::{Relay, RelayError};
use crate::router::{Delivery, Router, UnknownAccount};
use crate::store::{Store, StoreError};

use recent_media::RecentMedia;

pub use acks::{ACK_TIMEOUT, Acks};
pub use live::{Live, Shared};

/// A bot and the directory of its file (where its scripts run).
#[derive(Debug, Clone)]
pub struct LoadedBot {
    pub bot: Bot,
    pub dir: PathBuf,
}

#[derive(Debug, Clone)]
pub struct Options {
    /// How often waiting positions are checked for expiry.
    pub sweep_every: Duration,
    /// How long to wait before subscribing again after the stream drops.
    pub reconnect_after: Duration,
    /// How long a position's queue stays open with nothing to do.
    pub idle_queue: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            sweep_every: Duration::from_secs(30),
            reconnect_after: Duration::from_secs(2),
            idle_queue: Duration::from_mins(1),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error(transparent)]
    Relay(#[from] RelayError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("{}", .0.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n"))]
    Accounts(Vec<UnknownAccount>),
}

/// Work for one position's queue.
enum Job {
    Event(Arc<Event>, Delivery),
    /// Drop the position if it was last saved at `updated_ms` (it may have
    /// moved on since the sweep looked).
    Expire {
        updated_ms: i64,
    },
}

type QueueKey = (usize, String);

/// How long the bot that sent a message is remembered: a reaction to an
/// older message reaches only `on "reaction" scope="all"`.
const SENT_KEPT: Duration = Duration::from_hours(24 * 30);

pub struct Runtime {
    bots: Arc<Vec<LoadedBot>>,
    shared: Arc<Shared>,
    options: Options,
    queues: HashMap<QueueKey, UnboundedSender<Job>>,
    recent_media: RecentMedia,
}

impl Runtime {
    /// Matches the bots with wamux's accounts, learns the accounts'
    /// identities and prepares the stores.
    pub async fn start(
        bots: Vec<LoadedBot>,
        relay: Relay,
        store: Store,
        options: Options,
    ) -> Result<Self, StartError> {
        let mut accounts = relay.accounts().await?;
        // The listing may leave an account's own jid empty; its status has it.
        for account in accounts.iter_mut().filter(|a| a.jid.is_empty()) {
            account.jid = relay.own_jid(&account.uuid).await.unwrap_or_default();
        }
        let plain: Vec<Bot> = bots.iter().map(|b| b.bot.clone()).collect();
        let mut router = Router::new(&plain, &accounts).map_err(StartError::Accounts)?;
        for account in accounts.iter().filter(|a| !a.jid.is_empty()) {
            if let Ok(Some(other)) = relay
                .counterpart(&account.uuid, &jid::bare(&account.jid))
                .await
            {
                router.learn_identity(&account.uuid, &other);
            }
            let me = router.identity(&account.uuid).cloned().unwrap_or_default();
            info!(
                "account {}: {} / {}",
                account.uuid,
                me.phone.as_deref().unwrap_or("no phone jid"),
                me.lid.as_deref().unwrap_or("no @lid")
            );
        }
        for loaded in &bots {
            store.prepare(&loaded.bot)?;
        }
        let runtime = Self {
            bots: Arc::new(bots),
            shared: Arc::new(Shared {
                relay,
                store: Arc::new(store),
                acks: Acks::default(),
                router: std::sync::Mutex::new(router),
                admins: std::sync::Mutex::default(),
            }),
            options,
            queues: HashMap::new(),
            recent_media: RecentMedia::default(),
        };
        for account in runtime.accounts() {
            runtime.follow_presence(&account).await;
        }
        Ok(runtime)
    }

    /// Reads wamux's events until the process stops, subscribing again
    /// whenever the stream drops.
    pub async fn run(mut self) {
        let (sweeps, mut swept) = unbounded_channel();
        tokio::spawn(sweep(
            Arc::clone(&self.bots),
            Arc::clone(&self.shared),
            self.options.sweep_every,
            sweeps,
        ));
        loop {
            match self.shared.relay.events().await {
                Ok(mut events) => {
                    info!("listening to wamux");
                    loop {
                        tokio::select! {
                            item = events.next() => match item {
                                Some(Ok(event)) => self.on_event(event).await,
                                Some(Err(e)) => { warn!("the event stream failed: {e}"); break; }
                                None => { warn!("wamux closed the event stream"); break; }
                            },
                            Some((key, job)) = swept.recv() => self.enqueue(key, job),
                        }
                    }
                }
                Err(e) => warn!("cannot subscribe to wamux's events: {e}"),
            }
            tokio::time::sleep(self.options.reconnect_after).await;
        }
    }

    async fn on_event(&mut self, mut event: Event) {
        self.recent_media.see(&mut event);
        match &event.body {
            EventBody::ServerAck(ack) => self.shared.acks.arrived(ack),
            EventBody::Connection(Connection::Connected) => {
                // wamux may have restarted, forgetting its presence
                // subscriptions; the library keeps them across reconnects.
                self.follow_presence(&event.account).await;
            }
            // A vote the account cast itself (its phone) is not a person's answer.
            EventBody::PollVote(vote) if vote.key.from_me => {}
            EventBody::PollVote(vote) => {
                let Some(bot) = self.poll_owner(&event.account, &vote.poll.id).await else {
                    return;
                };
                let delivery = Delivery {
                    bot,
                    kind: EventKind::PollVote,
                    triggered: true,
                    text: None,
                };
                let position = position_of(&self.bots[bot].bot, &event, &delivery);
                self.enqueue((bot, position), Job::Event(Arc::new(event), delivery));
            }
            _ => {
                let deliveries = self
                    .shared
                    .router
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .route(&event);
                let event = Arc::new(event);
                for delivery in deliveries {
                    let position = position_of(&self.bots[delivery.bot].bot, &event, &delivery);
                    let key = (delivery.bot, position);
                    self.enqueue(key, Job::Event(Arc::clone(&event), delivery));
                }
            }
        }
    }

    /// Hands a job to its position's queue, opening one when there is none
    /// (or the last one closed for being idle).
    fn enqueue(&mut self, key: QueueKey, job: Job) {
        let job = match self.queues.get(&key) {
            Some(queue) => match queue.send(job) {
                Ok(()) => return,
                Err(returned) => returned.0,
            },
            None => job,
        };
        let (queue, jobs) = unbounded_channel();
        // The receiver is alive: it is moved into the worker below.
        let _ = queue.send(job);
        self.queues.insert(key.clone(), queue);
        tokio::spawn(worker(
            Arc::clone(&self.bots),
            Arc::clone(&self.shared),
            key,
            jobs,
            self.options.idle_queue,
        ));
    }

    /// The bot that sent a poll, on that account. The store keeps polls for
    /// as long as votes can come, longer than the router remembers sends.
    async fn poll_owner(&self, account: &str, poll: &str) -> Option<usize> {
        let store = Arc::clone(&self.shared.store);
        let id = poll.to_owned();
        let saved = tokio::task::spawn_blocking(move || store.poll(&id)).await;
        let saved = match saved {
            Ok(Ok(Some(saved))) => saved,
            // A poll no bot sent (someone else's, or this account's own).
            Ok(Ok(None)) => {
                debug!("a vote on poll {poll}, which no bot sent");
                return None;
            }
            Ok(Err(e)) => {
                warn!("cannot look up poll {poll}: {e}");
                return None;
            }
            Err(e) => {
                warn!("looking up poll {poll} stopped: {e}");
                return None;
            }
        };
        let router = self
            .shared
            .router
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        self.bots
            .iter()
            .enumerate()
            .find(|(i, b)| b.bot.name == saved.bot && router.account_of(*i) == account)
            .map(|(i, _)| i)
    }

    fn accounts(&self) -> BTreeSet<String> {
        let router = self
            .shared
            .router
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        (0..self.bots.len())
            .map(|i| router.account_of(i).to_owned())
            .collect()
    }

    /// Subscribes to every contact the bots on `account` follow, once each.
    async fn follow_presence(&self, account: &str) {
        let contacts: BTreeSet<String> = {
            let router = self
                .shared
                .router
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            self.bots
                .iter()
                .enumerate()
                .filter(|(i, _)| router.account_of(*i) == account)
                .flat_map(|(_, b)| b.bot.presence.iter().map(|c| contact_jid(c)))
                .collect()
        };
        for contact in contacts {
            if let Err(e) = self
                .shared
                .relay
                .subscribe_presence(account, &contact)
                .await
            {
                warn!("cannot follow the presence of {contact}: {e}");
            }
        }
    }
}

/// Runs one position's jobs in order. Closes after `idle` with nothing to
/// do, finishing whatever arrived in the meantime, so no job is lost.
async fn worker(
    bots: Arc<Vec<LoadedBot>>,
    shared: Arc<Shared>,
    (bot, position): QueueKey,
    mut jobs: UnboundedReceiver<Job>,
    idle: Duration,
) {
    let loaded = &bots[bot];
    loop {
        match tokio::time::timeout(idle, jobs.recv()).await {
            Ok(Some(job)) => handle::job(loaded, bot, &position, job, &shared).await,
            Ok(None) => return,
            Err(_) => {
                jobs.close();
                while let Ok(job) = jobs.try_recv() {
                    handle::job(loaded, bot, &position, job, &shared).await;
                }
                return;
            }
        }
    }
}

/// Finds positions past their time and sends them to their queues.
async fn sweep(
    bots: Arc<Vec<LoadedBot>>,
    shared: Arc<Shared>,
    every: Duration,
    jobs: UnboundedSender<(QueueKey, Job)>,
) {
    let mut ticks = tokio::time::interval(every);
    loop {
        ticks.tick().await;
        let now = handle::now_ms();
        let store = Arc::clone(&shared.store);
        let cutoff = now - i64::try_from(SENT_KEPT.as_millis()).unwrap_or(i64::MAX);
        if let Ok(Err(e)) = tokio::task::spawn_blocking(move || store.forget_sent(cutoff)).await {
            warn!("cannot forget old sends: {e}");
        }
        for (i, loaded) in bots.iter().enumerate() {
            let store = Arc::clone(&shared.store);
            let name = loaded.bot.name.clone();
            let positions =
                tokio::task::spawn_blocking(move || store.positions_older_than(&name, now)).await;
            let positions = match positions {
                Ok(Ok(positions)) => positions,
                Ok(Err(e)) => {
                    warn!("bot `{}`: cannot read its positions: {e}", loaded.bot.name);
                    continue;
                }
                Err(e) => {
                    warn!("bot `{}`: the position sweep stopped: {e}", loaded.bot.name);
                    continue;
                }
            };
            for saved in positions {
                if handle::expired(&loaded.bot, &saved, now) {
                    let job = Job::Expire {
                        updated_ms: saved.updated_ms,
                    };
                    if jobs.send(((i, saved.position), job)).is_err() {
                        return;
                    }
                }
            }
        }
    }
}

/// Whose turn a delivery is: one person in one chat, the chat, or everyone,
/// per the bot's `memory`. `on` handlers keep their own positions, apart
/// from the flow a person may be in the middle of.
fn position_of(bot: &Bot, event: &Event, delivery: &Delivery) -> String {
    let (chat, person) = match &event.body {
        EventBody::Message(m) => (m.key.chat.as_str(), m.sender.lid().unwrap_or(&m.sender.jid)),
        EventBody::Reaction(r) => (r.key.chat.as_str(), r.sender.lid().unwrap_or(&r.sender.jid)),
        EventBody::PollVote(v) => (v.key.chat.as_str(), v.sender.lid().unwrap_or(&v.sender.jid)),
        EventBody::Receipt(r) => (r.chat.as_str(), r.sender.as_str()),
        EventBody::Presence(p) => (p.jid.as_str(), p.jid.as_str()),
        EventBody::Call(c) => (c.from.as_str(), c.from.as_str()),
        EventBody::ServerAck(_) | EventBody::Connection(_) => ("", ""),
    };
    let base = match bot.memory.mode {
        MemoryMode::PerUser => format!("{}/{}", jid::bare(chat), jid::bare(person)),
        MemoryMode::PerChat => jid::bare(chat),
        MemoryMode::Shared => "*".to_owned(),
    };
    // A vote may answer the poll the person's flow waits on, so it shares
    // their position; an `on "poll-vote"` run gets its own when it starts.
    if matches!(delivery.kind, EventKind::Message | EventKind::PollVote)
        || handle::forwards(bot, delivery.kind)
    {
        base
    } else {
        format!("on:{}:{base}", delivery.kind.name())
    }
}

/// A contact as a bot file writes it, as a jid.
fn contact_jid(contact: &str) -> String {
    if contact.contains('@') {
        return jid::bare(contact);
    }
    let digits: String = contact.chars().filter(char::is_ascii_digit).collect();
    format!("{digits}@s.whatsapp.net")
}

#[cfg(test)]
mod tests {
    use super::contact_jid;

    #[test]
    fn contacts_become_jids() {
        assert_eq!(
            contact_jid("+55 61 99999-0000"),
            "5561999990000@s.whatsapp.net"
        );
        assert_eq!(contact_jid("123:4@lid"), "123@lid");
    }
}
