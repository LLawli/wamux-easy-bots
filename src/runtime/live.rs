//! The real [`Effects`]: wamux for sending, SQLite for the stores, child
//! processes for scripts.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::event::MessageRef;
use crate::jid;

use crate::flow::{Context, Effects, OutBody, Outgoing, Record, ScriptCall, ScriptResult, Sent};
use crate::relay::Relay;
use crate::router::Router;
use crate::script;
use crate::sticker;
use crate::store::{SavedPoll, Store, StoreError};

use super::acks::{ACK_TIMEOUT, Acks};
use super::handle::now_ms;

/// What every bot's runs share.
pub struct Shared {
    pub relay: Relay,
    pub store: Arc<Store>,
    pub acks: Acks,
    pub router: Mutex<Router>,
    /// Each group's admins, by account and group, with when they were read.
    pub admins: Mutex<HashMap<(String, String), AdminList>>,
}

/// A group's admins, and when they were read.
pub type AdminList = (Instant, Vec<String>);

/// How long a group's admin list is trusted before it is read again.
const ADMINS_FRESH: Duration = Duration::from_secs(30);

/// WhatsApp's error code for one participant of a group change, with what
/// it usually means.
fn participant_error(code: &str) -> String {
    let meaning = match code {
        "401" | "403" => Some("not allowed (is the bot an admin of the group?)"),
        "404" => Some("not in the group"),
        "406" => Some("not acceptable"),
        "409" => Some("already in that state"),
        _ => None,
    };
    meaning.map_or_else(|| format!("error {code}"), |m| format!("{m}, error {code}"))
}

/// Whether wamux deletes another person's message as a group admin. Until it
/// does (LLawli/wamux#276) it deletes as the sender, which WhatsApp ignores
/// for someone else's message, so that is refused here with the reason.
const ADMIN_REVOKE: bool = false;

/// The effects of one run of one bot, for one event.
pub struct Live<'a> {
    pub shared: &'a Shared,
    /// The bot's index in the router.
    pub bot: usize,
    pub bot_name: &'a str,
    pub account: &'a str,
    /// The bot file's directory, where scripts run.
    pub dir: PathBuf,
    pub ctx: &'a Context,
}

impl Live<'_> {
    async fn deliver(&self, out: Outgoing) -> Result<Sent, String> {
        let relay = &self.shared.relay;
        let name = out.name.clone();
        let to = out.to.clone().unwrap_or_else(|| self.ctx.chat.clone());
        if to.is_empty() {
            return Err("this event has no conversation to answer in".into());
        }
        // A quote only makes sense in the conversation the message is in.
        let quote = self
            .ctx
            .message
            .as_ref()
            .filter(|_| out.quote && out.to.is_none());
        let key = match out.body {
            OutBody::Text(text) => relay
                .send_text(self.account, &to, &text, quote)
                .await
                .map_err(|e| e.to_string())?,
            OutBody::React(emoji) => {
                let target = self
                    .ctx
                    .message
                    .as_ref()
                    .ok_or("this event has no message to react to")?;
                relay
                    .send_reaction(self.account, target, &emoji)
                    .await
                    .map_err(|e| e.to_string())?
            }
            OutBody::Poll {
                question,
                options,
                multiple,
            } => {
                let selectable = if multiple {
                    u32::try_from(options.len()).map_err(|_| "too many poll options")?
                } else {
                    1
                };
                let poll = relay
                    .send_poll(self.account, &to, &question, &options, selectable)
                    .await
                    .map_err(|e| e.to_string())?;
                // Its votes can only ever be opened with this secret.
                let saved = SavedPoll {
                    id: poll.key.id.clone(),
                    bot: self.bot_name.to_owned(),
                    account: self.account.to_owned(),
                    chat: to.clone(),
                    secret: poll.secret,
                    options,
                    multiple,
                };
                self.blocking(move |s, _| s.save_poll(&saved, now_ms()))
                    .await?;
                poll.key
            }
            OutBody::Sticker(media) => {
                let plan = sticker::plan(&media)?;
                let bytes = relay
                    .download_media(self.account, &media, sticker::MAX_INPUT)
                    .await
                    .map_err(|e| e.to_string())?;
                let made = sticker::make(bytes, plan).await?;
                relay
                    .send_sticker(self.account, &to, made.webp, quote)
                    .await
                    .map_err(|e| e.to_string())?
            }
        };
        self.shared
            .router
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .record_sent(self.bot, &key.id);
        let id = key.id.clone();
        self.blocking(move |s, bot| s.save_sent(&id, bot, name.as_deref(), now_ms()))
            .await?;
        if out.ordered {
            self.shared.acks.wait(&key.id, ACK_TIMEOUT).await?;
        }
        Ok(Sent { id: key.id })
    }

    async fn admins(&self, group: &str) -> Result<Vec<String>, String> {
        let at = (self.account.to_owned(), group.to_owned());
        let cached = self
            .shared
            .admins
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&at)
            .filter(|(read, _)| read.elapsed() < ADMINS_FRESH)
            .map(|(_, admins)| admins.clone());
        if let Some(admins) = cached {
            return Ok(admins);
        }
        let admins = self
            .shared
            .relay
            .group_admins(self.account, group)
            .await
            .map_err(|e| e.to_string())?;
        self.shared
            .admins
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(at, (Instant::now(), admins.clone()));
        Ok(admins)
    }

    /// Runs a store call off the async threads: SQLite blocks on fsync.
    async fn blocking<T: Send + 'static>(
        &self,
        call: impl FnOnce(&Store, &str) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, String> {
        let store = Arc::clone(&self.shared.store);
        let bot = self.bot_name.to_owned();
        tokio::task::spawn_blocking(move || call(&store, &bot))
            .await
            .map_err(|e| format!("the store call stopped: {e}"))?
            .map_err(|e| e.to_string())
    }
}

impl Effects for Live<'_> {
    fn send(&mut self, out: Outgoing) -> impl Future<Output = Result<Sent, String>> + Send {
        self.deliver(out)
    }

    fn store_get(
        &mut self,
        store: &str,
        key: &str,
    ) -> impl Future<Output = Result<Option<Record>, String>> + Send {
        let (store, key) = (store.to_owned(), key.to_owned());
        self.blocking(move |s, bot| s.get(bot, &store, &key))
    }

    fn store_put(
        &mut self,
        store: &str,
        key: &str,
        record: Record,
    ) -> impl Future<Output = Result<(), String>> + Send {
        let (store, key) = (store.to_owned(), key.to_owned());
        self.blocking(move |s, bot| s.put(bot, &store, &key, &record))
    }

    fn store_update(
        &mut self,
        store: &str,
        key: &str,
        fields: Record,
    ) -> impl Future<Output = Result<bool, String>> + Send {
        let (store, key) = (store.to_owned(), key.to_owned());
        self.blocking(move |s, bot| s.update(bot, &store, &key, &fields))
    }

    fn store_delete(
        &mut self,
        store: &str,
        key: &str,
    ) -> impl Future<Output = Result<(), String>> + Send {
        let (store, key) = (store.to_owned(), key.to_owned());
        self.blocking(move |s, bot| s.delete(bot, &store, &key))
    }

    fn store_search(
        &mut self,
        store: &str,
        filters: &[(String, String)],
    ) -> impl Future<Output = Result<Vec<(String, Record)>, String>> + Send {
        let (store, filters) = (store.to_owned(), filters.to_vec());
        self.blocking(move |s, bot| s.search(bot, &store, &filters))
    }

    fn run(
        &mut self,
        call: ScriptCall,
    ) -> impl Future<Output = Result<ScriptResult, String>> + Send {
        let setting = script::Setting {
            dir: self.dir.clone(),
            env: self.ctx.env(),
            stdin: self.ctx.to_json(&call.vars).to_string(),
        };
        let bot = self.bot_name.to_owned();
        async move {
            let started = std::time::Instant::now();
            let result = script::run(&call, &setting).await;
            if let Ok(r) = &result {
                tracing::debug!(
                    "bot `{bot}`: `{}` took {}ms: exit {}, {} bytes out",
                    call.argv.first().map_or("", String::as_str),
                    started.elapsed().as_millis(),
                    r.status
                        .map_or_else(|| "killed".to_owned(), |s| s.to_string()),
                    r.stdout.len()
                );
            }
            result
        }
    }

    fn delete_message(
        &mut self,
        target: MessageRef,
    ) -> impl Future<Output = Result<(), String>> + Send {
        let (relay, account) = (&self.shared.relay, self.account);
        async move {
            if !target.from_me && !ADMIN_REVOKE {
                return Err(
                    "deleting someone else's message needs a wamux that deletes as a \
                    group admin (LLawli/wamux#276)"
                        .into(),
                );
            }
            relay
                .delete_message(account, &target)
                .await
                .map_err(|e| e.to_string())
        }
    }

    fn remove_member(
        &mut self,
        group: &str,
        who: &str,
    ) -> impl Future<Output = Result<(), String>> + Send {
        let (group, who) = (group.to_owned(), jid::person(who));
        async move {
            let refused = self
                .shared
                .relay
                .remove_participants(self.account, &group, std::slice::from_ref(&who))
                .await
                .map_err(|e| e.to_string())?;
            // Whoever was removed may have been an admin.
            self.shared
                .admins
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&(self.account.to_owned(), group));
            match refused.first() {
                None => Ok(()),
                Some((_, code)) => Err(format!(
                    "WhatsApp did not remove {who}: {}",
                    participant_error(code)
                )),
            }
        }
    }

    fn is_admin(
        &mut self,
        group: &str,
        who: &str,
    ) -> impl Future<Output = Result<bool, String>> + Send {
        let (group, who) = (group.to_owned(), who.to_owned());
        async move {
            let admins = self.admins(&group).await?;
            Ok(admins.iter().any(|admin| jid::names(&who, admin)))
        }
    }
}
