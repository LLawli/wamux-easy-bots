//! What happened on a WhatsApp account, in the terms the bots use.
//!
//! The relay module turns wamux's `EventEnvelope` into these; everything past
//! it (routing, flows, scripts) sees only this module, never the wire types.

/// One event on one account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// The wamux account uuid.
    pub account: String,
    pub body: EventBody,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventBody {
    Message(Message),
    Reaction(Reaction),
    PollVote(PollVote),
    Receipt(Receipt),
    Presence(Presence),
    Call(Call),
    /// The WhatsApp server took (or refused) a stanza this account sent.
    ServerAck(ServerAck),
    Connection(Connection),
}

/// Who sent something, as WhatsApp addressed them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Sender {
    /// The jid the stanza carried: a `@lid` or a phone jid.
    pub jid: String,
    /// The same person in the other namespace, when the stanza carried it.
    pub alt: Option<String>,
    /// The name the person set on their own WhatsApp.
    pub push_name: String,
}

impl Sender {
    /// The `@lid` form, when known.
    pub fn lid(&self) -> Option<&str> {
        [Some(self.jid.as_str()), self.alt.as_deref()]
            .into_iter()
            .flatten()
            .find(|j| j.ends_with("@lid"))
    }

    /// The phone number, when known.
    pub fn phone(&self) -> Option<&str> {
        [Some(self.jid.as_str()), self.alt.as_deref()]
            .into_iter()
            .flatten()
            .find(|j| j.ends_with("@s.whatsapp.net"))
            .and_then(|j| j.split('@').next())
    }
}

/// A message, addressed well enough to quote or react to it later.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MessageRef {
    pub chat: String,
    pub id: String,
    pub from_me: bool,
    /// The sender inside a group; `None` in a private chat.
    pub participant: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Message {
    pub key: MessageRef,
    pub sender: Sender,
    pub timestamp_ms: i64,
    /// The text, or the caption of a media message.
    pub text: String,
    /// Jids the message mentions.
    pub mentions: Vec<String>,
    pub quoted: Option<Quoted>,
    /// The message's own image, video, audio, document or sticker.
    pub media: Option<Box<Media>>,
    pub is_edit: bool,
    pub is_delete: bool,
    /// The serialized `wa.Message`, for what has no typed field (poll votes).
    pub raw: Vec<u8>,
}

impl Message {
    pub fn is_group(&self) -> bool {
        is_group(&self.key.chat)
    }
}

/// The message a message quotes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Quoted {
    pub id: String,
    /// Who wrote the quoted message, when WhatsApp said.
    pub participant: Option<String>,
    /// The quoted message's media, read from the copy a reply carries.
    pub media: Option<Box<Media>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Image,
    Video,
    Audio,
    Document,
    Sticker,
}

impl MediaKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Video => "video",
            Self::Audio => "audio",
            Self::Document => "document",
            Self::Sticker => "sticker",
        }
    }
}

/// A media file on WhatsApp's servers: what downloading it takes, and what
/// it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Media {
    pub kind: MediaKind,
    pub mime: String,
    pub direct_path: String,
    pub media_key: Vec<u8>,
    pub file_enc_sha256: Vec<u8>,
    pub file_sha256: Vec<u8>,
    pub file_length: u64,
    /// For audio and video, when WhatsApp said.
    pub seconds: u32,
    /// A video played as a GIF, or an animated sticker.
    pub animated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Reaction {
    pub key: MessageRef,
    pub sender: Sender,
    /// Empty when the reaction was removed.
    pub emoji: String,
    pub target: MessageRef,
}

/// A vote on a poll, still encrypted: only the secret the poll was sent with
/// opens it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PollVote {
    pub key: MessageRef,
    pub sender: Sender,
    /// The poll voted on.
    pub poll: MessageRef,
    pub enc_payload: Vec<u8>,
    pub enc_iv: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Receipt {
    pub chat: String,
    pub sender: String,
    pub message_ids: Vec<String>,
    pub kind: ReceiptKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReceiptKind {
    Delivered,
    Read,
    Played,
    /// Every other kind (retries, the sender's own devices).
    #[default]
    Other,
}

impl ReceiptKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Delivered => "delivered",
            Self::Read => "read",
            Self::Played => "played",
            Self::Other => "other",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Presence {
    pub jid: String,
    /// `None` when the update only carries a chat state.
    pub online: Option<bool>,
    /// `composing`, `recording`, `paused`, or empty.
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Call {
    pub from: String,
    pub call_id: String,
    pub action: CallAction,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum CallAction {
    #[default]
    Offer,
    Accept,
    Reject,
    Terminate,
    Missed,
    /// Signalling the bots do not act on (transport, rekeys, video state).
    Other,
}

impl CallAction {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Offer => "offer",
            Self::Accept => "accept",
            Self::Reject => "reject",
            Self::Terminate => "terminate",
            Self::Missed => "missed",
            Self::Other => "other",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ServerAck {
    /// The id of the stanza acknowledged: for a message, its message id.
    pub id: String,
    /// `message`, `receipt`, ...
    pub class: String,
    /// Set when the server refused the stanza.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connection {
    Connecting,
    Connected,
    Disconnected,
    LoggedOut,
    Banned,
}

pub fn is_group(jid: &str) -> bool {
    jid.ends_with("@g.us")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sender_finds_lid_and_phone_in_either_field() {
        let s = Sender {
            jid: "123@lid".into(),
            alt: Some("5561999990000@s.whatsapp.net".into()),
            push_name: String::new(),
        };
        assert_eq!(s.lid(), Some("123@lid"));
        assert_eq!(s.phone(), Some("5561999990000"));

        let only_phone = Sender {
            jid: "5561999990000@s.whatsapp.net".into(),
            ..Sender::default()
        };
        assert_eq!(only_phone.lid(), None);
        assert_eq!(only_phone.phone(), Some("5561999990000"));
    }

    #[test]
    fn groups_are_told_by_their_jid() {
        assert!(is_group("120363000000000001@g.us"));
        assert!(!is_group("123@lid"));
    }
}
