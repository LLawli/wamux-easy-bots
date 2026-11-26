//! The built-in template variables of one event (`sender.name`,
//! `message.text`, ...), and where the bot answers it.

use std::collections::BTreeMap;

use crate::event::{Event, EventBody, MessageRef, Sender, is_group};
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
}

impl Context {
    /// `text` is the message text as the router left it (without the bot's
    /// own leading mention).
    pub fn new(bot: &str, account: &str, event: &Event, text: Option<&str>) -> Self {
        let mut ctx = Self::default();
        ctx.set("bot.name", Value::text(bot));
        ctx.set("bot.account", Value::text(account));
        match &event.body {
            EventBody::Message(m) => {
                ctx.conversation(&m.key.chat);
                ctx.sender(&m.sender);
                ctx.set("message.id", Value::text(&m.key.id));
                ctx.set("message.full-text", Value::text(&m.text));
                ctx.set("message.text", Value::text(text.unwrap_or(&m.text)));
                ctx.set("message.mentions", texts(&m.mentions));
                if let Some(q) = &m.quoted {
                    ctx.set("message.quoted.id", Value::text(&q.id));
                }
                ctx.message = Some(m.key.clone());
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

    /// The options a person chose in a poll (`vote.options`).
    #[must_use]
    pub fn with_vote(mut self, options: &[String]) -> Self {
        self.set("vote.options", texts(options));
        self
    }

    pub fn builtin(&self, path: &str) -> Option<&Value> {
        self.builtins.get(path)
    }

    /// Every built-in variable, by dotted path.
    pub fn builtins(&self) -> &BTreeMap<String, Value> {
        &self.builtins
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

fn texts(items: &[String]) -> Value {
    Value::List(items.iter().map(Value::text).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Message, Quoted};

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
                    participant: None,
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
        assert_eq!(get("bot.name").as_deref(), Some("rpg"));
        assert_eq!(ctx.chat, "g@g.us");
        assert_eq!(ctx.message.as_ref().map(|m| m.id.as_str()), Some("M1"));
    }
}
