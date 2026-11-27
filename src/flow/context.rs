//! The built-in template variables of one event (`sender.name`,
//! `message.text`, ...), and where the bot answers it.

use std::collections::BTreeMap;

use crate::contract::model::{EventKind, MediaSource};
use crate::event::{Event, EventBody, Media, MessageRef, Sender, is_group};
use crate::jid;

use super::value::Value;

/// What a run knows about the event it is handling.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Context {
    /// Dotted path (`sender.name`) to value.
    builtins: BTreeMap<String, Value>,
    /// The conversation the bot answers in.
    pub chat: String,
    /// The message a `reply` quotes and a `react` reacts to, when there is one.
    pub message: Option<MessageRef>,
    /// The event's name, as `on` and `events` write it.
    pub kind: &'static str,
    /// The message's own media (`sticker` makes one of it).
    pub media: Option<Media>,
    /// The message this one quotes: `delete-message` and `remove-member`
    /// act on it. `from_me` is not known here.
    pub quoted: Option<MessageRef>,
    pub quoted_media: Option<Media>,
    /// Who the message mentions.
    pub mentions: Vec<String>,
}

/// The environment variables a script gets, and the built-in each holds.
const SCRIPT_ENV: &[(&str, &str)] = &[
    ("WAMUX_BOT", "bot.name"),
    ("WAMUX_CHAT", "chat.jid"),
    ("WAMUX_SENDER_LID", "sender.lid"),
    ("WAMUX_SENDER_PHONE", "sender.phone"),
    ("WAMUX_SENDER_NAME", "sender.name"),
    ("WAMUX_MESSAGE_ID", "message.id"),
    ("WAMUX_TEXT", "message.text"),
];

impl Context {
    /// `text` is the message text as the router left it (without the bot's
    /// own leading mention).
    pub fn new(bot: &str, account: &str, event: &Event, text: Option<&str>) -> Self {
        let mut ctx = Self {
            kind: kind_of(&event.body).map_or("", EventKind::name),
            ..Self::default()
        };
        ctx.set("bot.name", Value::text(bot));
        ctx.set("bot.account", Value::text(account));
        match &event.body {
            // `vote.options` comes once the vote is opened (`with_vote`).
            EventBody::PollVote(v) => {
                ctx.conversation(&v.key.chat);
                ctx.sender(&v.sender);
            }
            EventBody::Message(m) => {
                ctx.conversation(&m.key.chat);
                ctx.sender(&m.sender);
                ctx.set("message.id", Value::text(&m.key.id));
                ctx.set("message.full-text", Value::text(&m.text));
                ctx.set("message.text", Value::text(text.unwrap_or(&m.text)));
                ctx.set("message.mentions", texts(&m.mentions));
                ctx.media_vars("message.media", m.media.as_deref());
                let q = m.quoted.as_ref();
                ctx.set(
                    "message.quoted.id",
                    Value::text(q.map_or("", |q| q.id.as_str())),
                );
                let author = q.and_then(|q| q.participant.as_deref());
                ctx.set(
                    "message.quoted.sender",
                    Value::text(author.unwrap_or_default()),
                );
                let quoted_media = q.and_then(|q| q.media.as_deref());
                ctx.media_vars("message.quoted.media", quoted_media);
                ctx.message = Some(m.key.clone());
                ctx.media = m.media.as_deref().cloned();
                ctx.quoted = q.map(|q| MessageRef {
                    chat: m.key.chat.clone(),
                    id: q.id.clone(),
                    from_me: false,
                    participant: q.participant.clone(),
                });
                ctx.quoted_media = quoted_media.cloned();
                ctx.mentions.clone_from(&m.mentions);
            }
            EventBody::Reaction(r) => {
                ctx.conversation(&r.key.chat);
                ctx.sender(&r.sender);
                ctx.set("reaction.emoji", Value::text(&r.emoji));
                ctx.set("reaction.target-id", Value::text(&r.target.id));
                ctx.message = Some(r.target.clone());
            }
            EventBody::Receipt(r) => {
                ctx.conversation(&r.chat);
                ctx.sender(&Sender {
                    jid: r.sender.clone(),
                    ..Sender::default()
                });
                ctx.set("receipt.type", Value::text(r.kind.name()));
                ctx.set("receipt.message-ids", texts(&r.message_ids));
            }
            EventBody::Presence(p) => {
                ctx.conversation(&p.jid);
                ctx.set("presence.jid", Value::text(&p.jid));
                let online = p.online.map_or("", |o| if o { "true" } else { "false" });
                ctx.set("presence.online", Value::text(online));
                ctx.set("presence.state", Value::text(&p.state));
            }
            EventBody::Call(c) => {
                ctx.conversation(&c.from);
                ctx.sender(&Sender {
                    jid: c.from.clone(),
                    ..Sender::default()
                });
                ctx.set("call.from", Value::text(&c.from));
                ctx.set("call.action", Value::text(c.action.name()));
            }
            EventBody::ServerAck(_) | EventBody::Connection(_) => {}
        }
        ctx
    }

    /// A context with no event, only the conversation: for what the bot
    /// says on its own, such as a position expiring.
    pub fn for_chat(bot: &str, account: &str, chat: &str) -> Self {
        let mut ctx = Self::default();
        ctx.set("bot.name", Value::text(bot));
        ctx.set("bot.account", Value::text(account));
        ctx.conversation(chat);
        ctx
    }

    /// The name the bot gave the reacted message (`reaction.message`), empty
    /// when it gave none or did not send it.
    #[must_use]
    pub fn with_reacted(mut self, name: Option<&str>) -> Self {
        self.set("reaction.message", Value::text(name.unwrap_or_default()));
        self
    }

    /// The options a person chose in a poll (`vote.options`).
    #[must_use]
    pub fn with_vote(mut self, options: &[String]) -> Self {
        self.kind = EventKind::PollVote.name();
        self.set("vote.options", texts(options));
        self
    }

    /// `<at>.kind` (`image`, `video`, `audio`, `document`, `sticker`, or
    /// empty), `<at>.mime` and `<at>.seconds`.
    fn media_vars(&mut self, at: &str, media: Option<&Media>) {
        let kind = media.map_or("", |m| m.kind.name());
        let mime = media.map_or("", |m| m.mime.as_str());
        let seconds = media.map_or(String::new(), |m| m.seconds.to_string());
        self.set(&format!("{at}.kind"), Value::text(kind));
        self.set(&format!("{at}.mime"), Value::text(mime));
        self.set(&format!("{at}.seconds"), Value::text(seconds));
    }

    /// Leaves the account's own jids out of `mentions` and marks a quoted
    /// message the account sent, so moderation never aims at the bot itself.
    pub fn know_self(&mut self, is_self: impl Fn(&str) -> bool) {
        self.mentions.retain(|m| !is_self(m));
        if let Some(q) = &mut self.quoted {
            q.from_me = q.participant.as_deref().is_some_and(&is_self);
        }
    }

    /// The media a `sticker` is made of, or why there is none.
    pub fn media_from(&self, from: MediaSource) -> Result<&Media, &'static str> {
        let own = self.media.as_ref();
        let quoted = self.quoted_media.as_ref();
        match from {
            MediaSource::Auto => own
                .or(quoted)
                .ok_or("the message has no image or video, and does not reply to one"),
            MediaSource::Message => own.ok_or("the message has no image or video"),
            MediaSource::Quoted => quoted.ok_or("the message does not reply to an image or video"),
        }
    }

    pub fn builtin(&self, path: &str) -> Option<&Value> {
        self.builtins.get(path)
    }

    /// Every built-in variable, by dotted path.
    pub fn builtins(&self) -> &BTreeMap<String, Value> {
        &self.builtins
    }

    /// The whole event as one JSON object, for a script's stdin, with the
    /// flow's variables under `vars`:
    /// `{"event": "message", "sender": {"lid": ...}, "message": {...}, "vars": {...}}`.
    pub fn to_json(&self, vars: &BTreeMap<String, Value>) -> serde_json::Value {
        let mut root = serde_json::Map::new();
        root.insert("event".into(), self.kind.into());
        let vars: serde_json::Map<String, serde_json::Value> =
            vars.iter().map(|(k, v)| (k.clone(), json(v))).collect();
        root.insert("vars".into(), vars.into());
        for (path, value) in &self.builtins {
            let parts: Vec<&str> = path.split('.').collect();
            insert_path(&mut root, &parts, json(value));
        }
        serde_json::Value::Object(root)
    }

    /// The common fields as `WAMUX_*` environment variables.
    pub fn env(&self) -> Vec<(String, String)> {
        let mut vars = vec![("WAMUX_EVENT".to_owned(), self.kind.to_owned())];
        vars.extend(SCRIPT_ENV.iter().map(|(name, path)| {
            let value = self.builtin(path).map_or_else(String::new, Value::render);
            ((*name).to_owned(), value)
        }));
        vars
    }

    fn set(&mut self, path: &str, value: Value) {
        self.builtins.insert(path.to_owned(), value);
    }

    fn conversation(&mut self, chat: &str) {
        chat.clone_into(&mut self.chat);
        self.set("chat.jid", Value::text(chat));
        let kind = if is_group(chat) { "group" } else { "dm" };
        self.set("chat.kind", Value::text(kind));
    }

    fn sender(&mut self, sender: &Sender) {
        let lid = sender.lid().map_or_else(String::new, jid::bare);
        self.set("sender.lid", Value::text(lid));
        self.set(
            "sender.phone",
            Value::text(sender.phone().unwrap_or_default()),
        );
        self.set("sender.name", Value::text(&sender.push_name));
    }
}

fn kind_of(body: &EventBody) -> Option<EventKind> {
    match body {
        EventBody::Message(_) => Some(EventKind::Message),
        EventBody::Reaction(_) => Some(EventKind::Reaction),
        EventBody::PollVote(_) => Some(EventKind::PollVote),
        EventBody::Receipt(_) => Some(EventKind::Receipt),
        EventBody::Presence(_) => Some(EventKind::Presence),
        EventBody::Call(_) => Some(EventKind::Call),
        EventBody::ServerAck(_) | EventBody::Connection(_) => None,
    }
}

/// Puts `value` at `a.b.c`, creating the objects on the way.
fn insert_path(
    map: &mut serde_json::Map<String, serde_json::Value>,
    parts: &[&str],
    value: serde_json::Value,
) {
    match parts {
        [] => {}
        [leaf] => {
            map.insert((*leaf).to_owned(), value);
        }
        [first, rest @ ..] => {
            let child = map
                .entry(*first)
                .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
            if let serde_json::Value::Object(inner) = child {
                insert_path(inner, rest, value);
            }
        }
    }
}

fn json(value: &Value) -> serde_json::Value {
    match value {
        Value::Text(text) => text.clone().into(),
        Value::List(items) => items.iter().map(json).collect(),
        Value::Record(fields) => fields
            .iter()
            .map(|(k, v)| (k.clone(), serde_json::Value::from(v.clone())))
            .collect::<serde_json::Map<_, _>>()
            .into(),
    }
}

fn texts(items: &[String]) -> Value {
    Value::List(items.iter().map(Value::text).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{MediaKind, Message, Quoted};

    #[test]
    fn a_message_fills_sender_chat_and_message() {
        let event = Event {
            account: "acc-1".into(),
            body: EventBody::Message(Message {
                key: MessageRef {
                    chat: "g@g.us".into(),
                    id: "M1".into(),
                    from_me: false,
                    participant: Some("111@lid".into()),
                },
                sender: Sender {
                    jid: "111:2@lid".into(),
                    alt: Some("5561999990000@s.whatsapp.net".into()),
                    push_name: "Ana".into(),
                },
                text: "@123 !cadastro".into(),
                quoted: Some(Quoted {
                    id: "Q1".into(),
                    participant: Some("222@lid".into()),
                    media: Some(Box::new(Media {
                        kind: MediaKind::Image,
                        mime: "image/jpeg".into(),
                        direct_path: "/v/x".into(),
                        media_key: vec![1],
                        file_enc_sha256: vec![2],
                        file_sha256: vec![3],
                        file_length: 10,
                        seconds: 0,
                        animated: false,
                    })),
                }),
                ..Message::default()
            }),
        };
        let ctx = Context::new("rpg", "acc-1", &event, Some("!cadastro"));
        let get = |p: &str| ctx.builtin(p).map(Value::render);
        assert_eq!(get("sender.lid").as_deref(), Some("111@lid"));
        assert_eq!(get("sender.phone").as_deref(), Some("5561999990000"));
        assert_eq!(get("sender.name").as_deref(), Some("Ana"));
        assert_eq!(get("chat.kind").as_deref(), Some("group"));
        assert_eq!(get("message.text").as_deref(), Some("!cadastro"));
        assert_eq!(get("message.full-text").as_deref(), Some("@123 !cadastro"));
        assert_eq!(get("message.quoted.id").as_deref(), Some("Q1"));
        assert_eq!(get("message.quoted.sender").as_deref(), Some("222@lid"));
        assert_eq!(get("message.quoted.media.kind").as_deref(), Some("image"));
        assert_eq!(get("message.media.kind").as_deref(), Some(""));
        assert_eq!(ctx.quoted.as_ref().map(|q| q.chat.as_str()), Some("g@g.us"));
        assert_eq!(get("bot.name").as_deref(), Some("rpg"));
        assert_eq!(ctx.chat, "g@g.us");

        let json = ctx.to_json(&BTreeMap::new());
        assert_eq!(json["event"], "message");
        assert_eq!(json["sender"]["name"], "Ana");
        assert_eq!(json["message"]["quoted"]["id"], "Q1");
        assert_eq!(json["message"]["mentions"], serde_json::json!([]));
        let vars = BTreeMap::from([(
            "todos".to_owned(),
            Value::List(vec![Value::Record(
                [("nota".to_owned(), "9".to_owned())].into(),
            )]),
        )]);
        assert_eq!(ctx.to_json(&vars)["vars"]["todos"][0]["nota"], "9");
        let env = ctx.env();
        assert!(env.contains(&("WAMUX_EVENT".into(), "message".into())));
        assert!(env.contains(&("WAMUX_TEXT".into(), "!cadastro".into())));
        assert!(env.contains(&("WAMUX_SENDER_LID".into(), "111@lid".into())));
        assert_eq!(ctx.message.as_ref().map(|m| m.id.as_str()), Some("M1"));
    }
}
