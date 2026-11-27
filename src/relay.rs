//! The wamux daemon, seen from the bots: its gRPC socket and the translation
//! between its wire types and [`crate::event`].

use std::path::{Path, PathBuf};
use std::pin::Pin;

use hyper_util::rt::TokioIo;
use tokio_stream::{Stream, StreamExt};
use tonic::transport::{Channel, Endpoint, Uri};
use tower::service_fn;
use wamux_proto::v1 as pb;
use wamux_proto::v1::account_service_client::AccountServiceClient;
use wamux_proto::v1::contact_service_client::ContactServiceClient;
use wamux_proto::v1::event_service_client::EventServiceClient;
use wamux_proto::v1::group_service_client::GroupServiceClient;
use wamux_proto::v1::media_service_client::MediaServiceClient;
use wamux_proto::v1::messaging_service_client::MessagingServiceClient;

use crate::event::{
    Call, CallAction, Connection, Event, EventBody, Media, MediaKind, Message, MessageRef,
    PollVote, Presence, Quoted, Reaction, Receipt, ReceiptKind, Sender, ServerAck,
};

/// How deep wrappers (`ephemeral`, `deviceSent`) are opened before giving up.
const MAX_WRAPPERS: usize = 6;

#[derive(Debug, thiserror::Error)]
pub enum RelayError {
    #[error("cannot reach wamux at {socket}: {source}")]
    Connect {
        socket: PathBuf,
        source: tonic::transport::Error,
    },
    #[error("wamux refused {rpc}: {status}")]
    Call {
        rpc: &'static str,
        status: Box<tonic::Status>,
    },
    #[error("{rpc}: the file is larger than {max} bytes")]
    TooLarge { rpc: &'static str, max: u64 },
    #[error("wamux answered {rpc} without {field}")]
    Incomplete {
        rpc: &'static str,
        field: &'static str,
    },
}

fn refused(rpc: &'static str) -> impl FnOnce(tonic::Status) -> RelayError {
    move |status| RelayError::Call {
        rpc,
        status: Box::new(status),
    }
}

/// An account as wamux lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub uuid: String,
    /// The name the operator gave the account, if any.
    pub external_ref: String,
    /// The account's own jid; empty before pairing.
    pub jid: String,
    pub connected: bool,
}

/// A poll as sent: what is needed to read its votes later.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentPoll {
    pub key: MessageRef,
    /// Votes are encrypted with this; without it they cannot be read.
    pub secret: Vec<u8>,
}

pub type EventStream = Pin<Box<dyn Stream<Item = Result<Event, RelayError>> + Send>>;

/// A connection to the wamux socket. Cheap to clone: clones share it.
#[derive(Clone)]
pub struct Relay {
    channel: Channel,
}

impl Relay {
    pub async fn connect(socket: &Path) -> Result<Self, RelayError> {
        let path = socket.to_path_buf();
        let unreachable = |source| RelayError::Connect {
            socket: socket.to_path_buf(),
            source,
        };
        // The URI is required by the API and ignored: the connector dials the
        // socket path instead.
        let channel = Endpoint::try_from("http://[::1]:50051")
            .map_err(unreachable)?
            .connect_with_connector(service_fn(move |_: Uri| {
                let path = path.clone();
                async move {
                    let stream = tokio::net::UnixStream::connect(path).await?;
                    Ok::<_, std::io::Error>(TokioIo::new(stream))
                }
            }))
            .await
            .map_err(unreachable)?;
        Ok(Self { channel })
    }

    pub async fn accounts(&self) -> Result<Vec<Account>, RelayError> {
        let response = AccountServiceClient::new(self.channel.clone())
            .list_accounts(pb::ListAccountsRequest {})
            .await
            .map_err(refused("ListAccounts"))?;
        Ok(response
            .into_inner()
            .accounts
            .into_iter()
            .map(|a| Account {
                connected: a.state == pb::ConnectionState::Connected as i32,
                uuid: a.uuid,
                external_ref: a.external_ref,
                jid: jid_of(a.jid),
            })
            .collect())
    }

    /// An account's own jid as its status reports it. `ListAccounts` may leave
    /// it empty (measured on the 2026-11 production relay), so this is asked
    /// when it does. Empty when the account has not paired.
    pub async fn own_jid(&self, account: &str) -> Result<String, RelayError> {
        let status = AccountServiceClient::new(self.channel.clone())
            .get_account_status(account_ref(account))
            .await
            .map_err(refused("GetAccountStatus"))?
            .into_inner();
        Ok(jid_of(status.jid))
    }

    /// Every account's events, as they happen. Events the bots have no use
    /// for are left out.
    pub async fn events(&self) -> Result<EventStream, RelayError> {
        let request = pb::SubscribeRequest {
            selector: Some(pb::subscribe_request::Selector::AllAccounts(pb::Empty {})),
            replay_from_ring: 0,
        };
        let stream = EventServiceClient::new(self.channel.clone())
            .subscribe_events(request)
            .await
            .map_err(refused("SubscribeEvents"))?
            .into_inner();
        Ok(Box::pin(stream.filter_map(|item| match item {
            Ok(envelope) => from_envelope(envelope).map(Ok),
            Err(status) => Some(Err(refused("SubscribeEvents")(status))),
        })))
    }

    /// Sends a text, quoting `quote` when given. Returns the sent message.
    pub async fn send_text(
        &self,
        account: &str,
        to: &str,
        text: &str,
        quote: Option<&MessageRef>,
    ) -> Result<MessageRef, RelayError> {
        let request = pb::SendTextRequest {
            account: Some(account_ref(account)),
            to: Some(pb_jid(to)),
            text: text.to_owned(),
            quote: quote.map(|q| pb::QuoteContext {
                quoted: Some(pb_key(q)),
                participant: q.participant.as_deref().map(pb_jid),
            }),
            ..Default::default()
        };
        let result = MessagingServiceClient::new(self.channel.clone())
            .send_text(request)
            .await
            .map_err(refused("SendText"))?
            .into_inner();
        sent_key("SendText", result.key)
    }

    /// Downloads and decrypts a media, refusing one larger than `max` bytes.
    pub async fn download_media(
        &self,
        account: &str,
        media: &Media,
        max: u64,
    ) -> Result<Vec<u8>, RelayError> {
        let request = pb::DownloadMediaRequest {
            account: Some(account_ref(account)),
            descriptor: Some(pb::MediaDescriptor {
                direct_path: media.direct_path.clone(),
                media_key: media.media_key.clone(),
                file_enc_sha256: media.file_enc_sha256.clone(),
                file_sha256: media.file_sha256.clone(),
                file_length: media.file_length,
                mime_type: media.mime.clone(),
                media_type: media_type(media.kind).into(),
            }),
        };
        let mut stream = MediaServiceClient::new(self.channel.clone())
            .download_media(request)
            .await
            .map_err(refused("DownloadMedia"))?
            .into_inner();
        let mut bytes = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(refused("DownloadMedia"))?;
            if let Some(pb::media_chunk::Part::Chunk(data)) = chunk.part {
                bytes.extend_from_slice(&data);
                if bytes.len() as u64 > max {
                    return Err(RelayError::TooLarge {
                        rpc: "DownloadMedia",
                        max,
                    });
                }
            }
        }
        Ok(bytes)
    }

    /// Sends a WebP file as a sticker, quoting `quote` when given.
    pub async fn send_sticker(
        &self,
        account: &str,
        to: &str,
        webp: Vec<u8>,
        quote: Option<&MessageRef>,
    ) -> Result<MessageRef, RelayError> {
        let header = pb::SendMediaHeader {
            account: Some(account_ref(account)),
            to: Some(pb_jid(to)),
            mime_type: "image/webp".to_owned(),
            quote: quote.map(|q| pb::QuoteContext {
                quoted: Some(pb_key(q)),
                participant: q.participant.as_deref().map(pb_jid),
            }),
            media_type: pb::MediaType::Sticker.into(),
            ..Default::default()
        };
        let mut parts = vec![pb::SendMediaChunk {
            part: Some(pb::send_media_chunk::Part::Header(header)),
        }];
        parts.extend(webp.chunks(MEDIA_CHUNK).map(|c| pb::SendMediaChunk {
            part: Some(pb::send_media_chunk::Part::Chunk(c.to_vec())),
        }));
        let result = MessagingServiceClient::new(self.channel.clone())
            .send_media(tokio_stream::iter(parts))
            .await
            .map_err(refused("SendMedia"))?
            .into_inner();
        sent_key("SendMedia", result.key)
    }

    /// Deletes a message for everyone in its conversation.
    pub async fn delete_message(
        &self,
        account: &str,
        target: &MessageRef,
    ) -> Result<(), RelayError> {
        let request = pb::DeleteMessageRequest {
            account: Some(account_ref(account)),
            target: Some(pb_key(target)),
            for_everyone: true,
        };
        MessagingServiceClient::new(self.channel.clone())
            .delete_message(request)
            .await
            .map_err(refused("DeleteMessage"))?;
        Ok(())
    }

    /// Removes people from a group. Each one WhatsApp did not remove comes
    /// back with its reason.
    pub async fn remove_participants(
        &self,
        account: &str,
        group: &str,
        people: &[String],
    ) -> Result<Vec<(String, String)>, RelayError> {
        let request = pb::ParticipantsRequest {
            account: Some(account_ref(account)),
            group: Some(pb_jid(group)),
            participants: people.iter().map(|p| pb_jid(p)).collect(),
        };
        let response = GroupServiceClient::new(self.channel.clone())
            .remove_participants(request)
            .await
            .map_err(refused("RemoveParticipants"))?
            .into_inner();
        Ok(response
            .results
            .into_iter()
            .filter(|r| !r.error.is_empty() || !(r.status.is_empty() || r.status == "200"))
            .map(|r| {
                let reason = if r.error.is_empty() {
                    r.status
                } else {
                    r.error
                };
                (jid_of(r.jid), reason)
            })
            .collect())
    }

    /// Every jid (`@lid` and phone) of the group's admins.
    pub async fn group_admins(
        &self,
        account: &str,
        group: &str,
    ) -> Result<Vec<String>, RelayError> {
        let request = pb::GroupRef {
            account: Some(account_ref(account)),
            group: Some(pb_jid(group)),
        };
        let metadata = GroupServiceClient::new(self.channel.clone())
            .get_group_metadata(request)
            .await
            .map_err(refused("GetGroupMetadata"))?
            .into_inner()
            .metadata
            .ok_or(RelayError::Incomplete {
                rpc: "GetGroupMetadata",
                field: "the group's metadata",
            })?;
        let admin = [
            pb::GroupParticipantType::Admin as i32,
            pb::GroupParticipantType::Superadmin as i32,
        ];
        Ok(metadata
            .participants
            .into_iter()
            .filter(|p| admin.contains(&p.r#type))
            .flat_map(|p| [p.jid, p.lid, p.phone_number])
            .filter_map(opt_jid)
            .collect())
    }

    pub async fn send_reaction(
        &self,
        account: &str,
        target: &MessageRef,
        emoji: &str,
    ) -> Result<MessageRef, RelayError> {
        let request = pb::SendReactionRequest {
            account: Some(account_ref(account)),
            target: Some(pb_key(target)),
            emoji: emoji.to_owned(),
        };
        let result = MessagingServiceClient::new(self.channel.clone())
            .send_reaction(request)
            .await
            .map_err(refused("SendReaction"))?
            .into_inner();
        sent_key("SendReaction", result.key)
    }

    /// `selectable`: how many options one person may pick (1 for a single
    /// choice, the option count for any number).
    pub async fn send_poll(
        &self,
        account: &str,
        to: &str,
        question: &str,
        options: &[String],
        selectable: u32,
    ) -> Result<SentPoll, RelayError> {
        let request = pb::SendPollRequest {
            account: Some(account_ref(account)),
            to: Some(pb_jid(to)),
            name: question.to_owned(),
            options: options.to_vec(),
            selectable_count: selectable,
        };
        let result = MessagingServiceClient::new(self.channel.clone())
            .send_poll(request)
            .await
            .map_err(refused("SendPoll"))?
            .into_inner();
        Ok(SentPoll {
            key: sent_key("SendPoll", result.key)?,
            secret: result.message_secret,
        })
    }

    pub async fn subscribe_presence(&self, account: &str, jid: &str) -> Result<(), RelayError> {
        let request = pb::SubscribePresenceRequest {
            account: Some(account_ref(account)),
            jid: Some(pb_jid(jid)),
        };
        ContactServiceClient::new(self.channel.clone())
            .subscribe_presence(request)
            .await
            .map_err(refused("SubscribePresence"))?;
        Ok(())
    }

    /// Opens one vote with the poll's secret: the options `voter` chose (empty
    /// when the vote took a choice back), or `None` when the vote did not open
    /// with this creator and voter (the pair must be the one WhatsApp used).
    #[expect(
        clippy::too_many_arguments,
        reason = "the fields of one AggregatePollVotes request"
    )]
    pub async fn open_vote(
        &self,
        account: &str,
        poll_id: &str,
        creator: &str,
        secret: &[u8],
        options: &[String],
        voter: &str,
        enc_payload: &[u8],
        enc_iv: &[u8],
    ) -> Result<Option<Vec<String>>, RelayError> {
        let request = pb::AggregatePollVotesRequest {
            account: Some(account_ref(account)),
            poll_id: poll_id.to_owned(),
            poll_creator: Some(pb_jid(creator)),
            message_secret: secret.to_vec(),
            options: options.to_vec(),
            votes: vec![pb::PollVote {
                voter: Some(pb_jid(voter)),
                enc_payload: enc_payload.to_vec(),
                enc_iv: enc_iv.to_vec(),
            }],
        };
        let tally = MessagingServiceClient::new(self.channel.clone())
            .aggregate_poll_votes(request)
            .await
            .map_err(refused("AggregatePollVotes"))?
            .into_inner();
        if tally.undecryptable > 0 {
            return Ok(None);
        }
        Ok(Some(
            tally
                .results
                .into_iter()
                .filter(|r| {
                    r.voters
                        .iter()
                        .any(|v| crate::jid::bare(&v.value) == crate::jid::bare(voter))
                })
                .map(|r| r.option)
                .collect(),
        ))
    }

    /// The other namespace of `jid`: a phone jid's `@lid`, or a `@lid`'s
    /// phone jid. `None` when wamux has not learned the pair.
    pub async fn counterpart(
        &self,
        account: &str,
        jid: &str,
    ) -> Result<Option<String>, RelayError> {
        let request = pb::ResolveLidPnRequest {
            account: Some(account_ref(account)),
            jids: vec![pb_jid(jid)],
        };
        let response = ContactServiceClient::new(self.channel.clone())
            .resolve_lid_pn(request)
            .await
            .map_err(refused("ResolveLidPn"))?
            .into_inner();
        let asked_lid = crate::jid::is_lid(jid);
        Ok(response
            .results
            .into_iter()
            .filter(|r| r.found)
            .filter_map(|r| r.mapping)
            .map(|m| {
                if asked_lid {
                    jid_of(m.pn)
                } else {
                    jid_of(m.lid)
                }
            })
            .find(|j| !j.is_empty()))
    }
}

/// The size of each piece of a file sent to wamux.
const MEDIA_CHUNK: usize = 64 * 1024;

fn media_type(kind: MediaKind) -> pb::MediaType {
    match kind {
        MediaKind::Image => pb::MediaType::Image,
        MediaKind::Video => pb::MediaType::Video,
        MediaKind::Audio => pb::MediaType::Audio,
        MediaKind::Document => pb::MediaType::Document,
        MediaKind::Sticker => pb::MediaType::Sticker,
    }
}

fn account_ref(uuid: &str) -> pb::AccountRef {
    pb::AccountRef {
        r#ref: Some(pb::account_ref::Ref::Uuid(uuid.to_owned())),
    }
}

fn pb_jid(value: &str) -> pb::Jid {
    pb::Jid {
        value: value.to_owned(),
    }
}

fn pb_key(key: &MessageRef) -> pb::MessageKey {
    pb::MessageKey {
        chat: Some(pb_jid(&key.chat)),
        id: key.id.clone(),
        from_me: key.from_me,
        participant: key.participant.as_deref().map(pb_jid),
    }
}

fn sent_key(rpc: &'static str, key: Option<pb::MessageKey>) -> Result<MessageRef, RelayError> {
    key.map(message_ref).ok_or(RelayError::Incomplete {
        rpc,
        field: "the sent message's key",
    })
}

/// A proto3 jid: absent and empty mean the same.
fn jid_of(value: Option<pb::Jid>) -> String {
    value.map_or_else(String::new, |j| j.value)
}

fn opt_jid(value: Option<pb::Jid>) -> Option<String> {
    Some(jid_of(value)).filter(|j| !j.is_empty())
}

fn message_ref(key: pb::MessageKey) -> MessageRef {
    MessageRef {
        chat: jid_of(key.chat),
        id: key.id,
        from_me: key.from_me,
        participant: opt_jid(key.participant),
    }
}

/// The events the bots use, or `None` for the rest of what wamux reports.
pub fn from_envelope(envelope: pb::EventEnvelope) -> Option<Event> {
    use pb::event_envelope::Event as E;
    let body = match envelope.event? {
        E::Message(m) => inbound(m),
        E::Receipt(r) => EventBody::Receipt(receipt(r)),
        E::Presence(p) => EventBody::Presence(presence(p)),
        E::Call(c) => EventBody::Call(call(c)),
        E::ServerAck(a) => EventBody::ServerAck(ServerAck {
            id: a.id,
            class: a.class,
            error: Some(a.error).filter(|e| !e.is_empty()),
        }),
        E::Connection(c) => EventBody::Connection(connection(c.state)?),
        _ => return None,
    };
    Some(Event {
        account: envelope.account_uuid,
        body,
    })
}

fn inbound(m: pb::InboundMessage) -> EventBody {
    let key = m.key.map_or_else(MessageRef::default, message_ref);
    let sender = Sender {
        jid: jid_of(m.sender),
        alt: opt_jid(m.sender_alt),
        push_name: m.push_name,
    };
    // A vote is a message too, with no typed field of its own in wamux.
    if let Some((poll, enc_payload, enc_iv)) = poll_vote_of(&m.raw_message) {
        return EventBody::PollVote(PollVote {
            key,
            sender,
            poll,
            enc_payload,
            enc_iv,
        });
    }
    // WhatsApp sends a reaction as a message whose only content is the emoji.
    if let Some(target) = m.reaction_target {
        return EventBody::Reaction(Reaction {
            key,
            sender,
            emoji: m.reaction,
            target: message_ref(target),
        });
    }
    let text = if m.text.is_empty() { m.caption } else { m.text };
    let (media, quoted_media) = media_of(&m.raw_message);
    EventBody::Message(Message {
        key,
        sender,
        timestamp_ms: m.timestamp,
        text,
        mentions: m.mentions.into_iter().map(|x| jid_of(x.jid)).collect(),
        quoted: m.quote.and_then(|q| {
            let quoted = q.quoted?;
            Some(Quoted {
                id: quoted.id,
                participant: opt_jid(q.participant).or_else(|| opt_jid(quoted.participant)),
                media: quoted_media,
            })
        }),
        media,
        is_edit: m.is_edit,
        is_delete: m.is_delete,
        raw: m.raw_message,
    })
}

/// The poll key and the encrypted vote, when `raw` (a serialized
/// `wa.Message`) is a vote.
fn poll_vote_of(raw: &[u8]) -> Option<(MessageRef, Vec<u8>, Vec<u8>)> {
    use prost::Message as _;
    use waproto::whatsapp as wa;
    if raw.is_empty() {
        return None;
    }
    let message = unwrapped(wa::Message::decode(raw).ok()?);
    let update = message.poll_update_message?;
    let key = update.poll_creation_message_key?;
    let vote = update.vote?;
    let poll = MessageRef {
        chat: key.remote_jid.unwrap_or_default(),
        id: key.id?,
        from_me: key.from_me.unwrap_or(false),
        participant: key.participant.filter(|p| !p.is_empty()),
    };
    Some((poll, vote.enc_payload?, vote.enc_iv?))
}

/// The message inside the envelopes WhatsApp wraps it in (disappearing,
/// sent from another of the account's devices, view once, captioned
/// document).
fn unwrapped(mut message: waproto::whatsapp::Message) -> waproto::whatsapp::Message {
    for _ in 0..MAX_WRAPPERS {
        let inner = message
            .ephemeral_message
            .take()
            .and_then(|w| w.message)
            .or_else(|| message.device_sent_message.take().and_then(|w| w.message))
            .or_else(|| message.view_once_message.take().and_then(|w| w.message))
            .or_else(|| message.view_once_message_v2.take().and_then(|w| w.message))
            .or_else(|| {
                message
                    .document_with_caption_message
                    .take()
                    .and_then(|w| w.message)
            });
        match inner {
            Some(inner) => message = *inner,
            None => break,
        }
    }
    message
}

/// The media of a message (`raw`, a serialized `wa.Message`), and the media
/// of the message it quotes, from the copy of it a reply carries.
fn media_of(raw: &[u8]) -> (Option<Box<Media>>, Option<Box<Media>>) {
    use prost::Message as _;
    use waproto::whatsapp as wa;
    let Some(message) = (!raw.is_empty())
        .then(|| wa::Message::decode(raw).ok())
        .flatten()
        .map(unwrapped)
    else {
        return (None, None);
    };
    let (own, context) = media_in(&message);
    let context = context.or_else(|| {
        message
            .extended_text_message
            .as_ref()
            .and_then(|m| m.context_info.as_deref())
    });
    let quoted = context
        .and_then(|c| c.quoted_message.clone())
        .map(|q| unwrapped(*q))
        .and_then(|q| media_in(&q).0);
    (own.map(Box::new), quoted.map(Box::new))
}

/// The one media a message carries, with its quote context.
fn media_in(
    m: &waproto::whatsapp::Message,
) -> (Option<Media>, Option<&waproto::whatsapp::ContextInfo>) {
    macro_rules! media {
        ($msg:expr, $kind:expr, $seconds:expr, $animated:expr) => {{
            let msg = $msg;
            let media = Media {
                kind: $kind,
                mime: msg.mimetype.clone().unwrap_or_default(),
                direct_path: msg.direct_path.clone().unwrap_or_default(),
                media_key: msg.media_key.clone().unwrap_or_default(),
                file_enc_sha256: msg.file_enc_sha256.clone().unwrap_or_default(),
                file_sha256: msg.file_sha256.clone().unwrap_or_default(),
                file_length: msg.file_length.unwrap_or_default(),
                seconds: $seconds,
                animated: $animated,
            };
            // Without a path there is nothing to download.
            let media = Some(media).filter(|m| !m.direct_path.is_empty());
            (media, msg.context_info.as_deref())
        }};
    }
    if let Some(x) = &m.image_message {
        return media!(x, MediaKind::Image, 0, false);
    }
    if let Some(x) = m.video_message.as_ref().or(m.ptv_message.as_ref()) {
        return media!(
            x,
            MediaKind::Video,
            x.seconds.unwrap_or_default(),
            x.gif_playback.unwrap_or(false)
        );
    }
    if let Some(x) = &m.sticker_message {
        return media!(x, MediaKind::Sticker, 0, x.is_animated.unwrap_or(false));
    }
    if let Some(x) = &m.audio_message {
        return media!(x, MediaKind::Audio, x.seconds.unwrap_or_default(), false);
    }
    if let Some(x) = &m.document_message {
        return media!(x, MediaKind::Document, 0, false);
    }
    (None, None)
}

fn receipt(r: pb::ReceiptEvent) -> Receipt {
    let kind = match pb::ReceiptType::try_from(r.r#type) {
        Ok(pb::ReceiptType::Delivered) => ReceiptKind::Delivered,
        Ok(pb::ReceiptType::Read) => ReceiptKind::Read,
        Ok(pb::ReceiptType::Played) => ReceiptKind::Played,
        _ => ReceiptKind::Other,
    };
    Receipt {
        chat: jid_of(r.chat),
        sender: jid_of(r.sender),
        message_ids: r.message_ids,
        kind,
    }
}

fn presence(p: pb::PresenceUpdate) -> Presence {
    let state = match pb::ChatState::try_from(p.chat_state) {
        Ok(pb::ChatState::Composing) => "composing",
        Ok(pb::ChatState::Recording) => "recording",
        Ok(pb::ChatState::Paused) => "paused",
        _ => "",
    };
    Presence {
        jid: jid_of(p.jid),
        online: p.online,
        state: state.to_owned(),
    }
}

fn call(c: pb::CallEvent) -> Call {
    use pb::call_event::Action as A;
    let action = match c.action {
        Some(A::Offer(_) | A::OfferNotice(_)) => CallAction::Offer,
        Some(A::Accept(_) | A::PreAccept(_)) => CallAction::Accept,
        Some(A::Reject(_)) => CallAction::Reject,
        Some(A::Terminate(_)) => CallAction::Terminate,
        Some(A::Missed(_)) => CallAction::Missed,
        _ => CallAction::Other,
    };
    Call {
        from: jid_of(c.from),
        call_id: c.call_id,
        action,
    }
}

fn connection(state: i32) -> Option<Connection> {
    Some(match pb::ConnectionState::try_from(state).ok()? {
        pb::ConnectionState::Connecting => Connection::Connecting,
        pb::ConnectionState::Connected => Connection::Connected,
        pb::ConnectionState::Disconnected => Connection::Disconnected,
        pb::ConnectionState::LoggedOut => Connection::LoggedOut,
        pb::ConnectionState::Banned => Connection::Banned,
        pb::ConnectionState::Unspecified => return None,
    })
}

#[cfg(test)]
#[path = "relay_tests.rs"]
mod tests;
