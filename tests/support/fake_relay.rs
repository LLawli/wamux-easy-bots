//! A wamux stand-in on a Unix socket: it records every request, answers each
//! unary RPC with what the test scripted (or the type's default), and
//! publishes the events the test hands it.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use prost::Message;
use tokio::net::UnixListener;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio::task::JoinHandle;
use tokio_stream::Stream;
use tokio_stream::wrappers::{UnboundedReceiverStream, UnixListenerStream};
use tonic::transport::Server;
use tonic::{Request, Response, Status, Streaming, async_trait};
use wamux_proto::v1 as pb;

type EventItem = Result<pb::EventEnvelope, Status>;
type FrameStream<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

#[derive(Default)]
struct State {
    /// Encoded replies, by RPC name.
    replies: HashMap<String, Vec<u8>>,
    /// Every request received, by RPC name, encoded.
    log: Vec<(String, Vec<u8>)>,
    subscribers: Vec<UnboundedSender<EventItem>>,
    /// Published while nobody was subscribed, for the next subscription.
    held: VecDeque<pb::EventEnvelope>,
    /// With [`FakeRelay::auto_send`]: the account whose sends get ids and
    /// server acks on their own.
    auto_send: Option<String>,
    sent: usize,
    /// What `DownloadMedia` answers with.
    media: Vec<u8>,
    /// The bytes of each `SendMedia`, in order.
    media_sent: Vec<Vec<u8>>,
}

/// The sends [`FakeRelay::auto_send`] answers.
const SENDS: [&str; 4] = ["SendText", "SendReaction", "SendPoll", "SendMedia"];

impl State {
    /// A send's answer with the next id (`OUT1`, `OUT2`, ...), and the
    /// server's ack of it on the event stream, as WhatsApp would.
    fn auto_reply(&mut self, rpc: &str, account: &str) -> Vec<u8> {
        self.sent += 1;
        let key = pb::MessageKey {
            id: format!("OUT{}", self.sent),
            from_me: true,
            ..Default::default()
        };
        let ack = pb::EventEnvelope {
            account_uuid: account.to_owned(),
            event: Some(pb::event_envelope::Event::ServerAck(pb::ServerAckEvent {
                id: key.id.clone(),
                class: "message".into(),
                ..Default::default()
            })),
            ..Default::default()
        };
        for subscriber in &self.subscribers {
            let _ = subscriber.send(Ok(ack.clone()));
        }
        if rpc == "SendPoll" {
            pb::SendPollResult {
                key: Some(key),
                message_secret: vec![1; 32],
                recipient_fanout: None,
            }
            .encode_to_vec()
        } else {
            pb::SendResult {
                key: Some(key),
                ..Default::default()
            }
            .encode_to_vec()
        }
    }
}

#[derive(Clone, Default)]
struct Handler {
    state: Arc<Mutex<State>>,
}

impl Handler {
    fn lock(&self) -> MutexGuard<'_, State> {
        // A panicking test must not turn the next lock into a second panic.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn unary<Resp: Message + Default>(
        &self,
        rpc: &str,
        request: Vec<u8>,
    ) -> Result<Response<Resp>, Status> {
        let mut state = self.lock();
        state.log.push((rpc.to_owned(), request));
        if !state.replies.contains_key(rpc)
            && SENDS.contains(&rpc)
            && let Some(account) = state.auto_send.clone()
        {
            let reply = state.auto_reply(rpc, &account);
            return Resp::decode(reply.as_slice())
                .map(Response::new)
                .map_err(|e| Status::internal(format!("{rpc}: auto reply: {e}")));
        }
        match state.replies.get(rpc) {
            None => Ok(Response::new(Resp::default())),
            Some(bytes) => Resp::decode(bytes.as_slice())
                .map(Response::new)
                .map_err(|e| Status::internal(format!("{rpc}: scripted reply: {e}"))),
        }
    }

    fn subscribe(&self, request: Vec<u8>) -> UnboundedReceiverStream<EventItem> {
        let mut state = self.lock();
        state.log.push(("SubscribeEvents".to_owned(), request));
        let (sender, receiver) = unbounded_channel();
        while let Some(envelope) = state.held.pop_front() {
            // The receiver is right here, so this cannot fail.
            let _ = sender.send(Ok(envelope));
        }
        state.subscribers.push(sender);
        UnboundedReceiverStream::new(receiver)
    }

    fn refuse<T>(rpc: &str) -> Result<Response<T>, Status> {
        Err(Status::unimplemented(format!("{rpc} is not faked")))
    }
}

/// Implements a service's unary RPCs with [`Handler::unary`]; the rest of the
/// service (streams) is written out after them.
macro_rules! service {
    ($trait:path; unary { $($method:ident $rpc:literal $req:ty => $resp:ty;)* } rest { $($rest:tt)* }) => {
        #[async_trait]
        impl $trait for Handler {
            $(
                async fn $method(&self, request: Request<$req>) -> Result<Response<$resp>, Status> {
                    self.unary($rpc, request.into_inner().encode_to_vec())
                }
            )*
            $($rest)*
        }
    };
}

service! {
    pb::account_service_server::AccountService;
    unary {
        create_account "CreateAccount" pb::CreateAccountRequest => pb::Account;
        list_accounts "ListAccounts" pb::ListAccountsRequest => pb::ListAccountsResponse;
        get_account_status "GetAccountStatus" pb::AccountRef => pb::AccountStatus;
        connect_account "ConnectAccount" pb::ConnectAccountRequest => pb::AccountStatus;
        disconnect_account "DisconnectAccount" pb::AccountRef => pb::AccountStatus;
        logout "Logout" pb::AccountRef => pb::Empty;
        delete_account "DeleteAccount" pb::AccountRef => pb::Empty;
    }
    rest {
        type PairWithQrStream = FrameStream<pb::PairingUpdate>;
        async fn pair_with_qr(&self, _: Request<pb::PairWithQrRequest>) -> Result<Response<Self::PairWithQrStream>, Status> {
            Self::refuse("PairWithQr")
        }
        type PairWithCodeStream = FrameStream<pb::PairingUpdate>;
        async fn pair_with_code(&self, _: Request<pb::PairWithCodeRequest>) -> Result<Response<Self::PairWithCodeStream>, Status> {
            Self::refuse("PairWithCode")
        }
    }
}

service! {
    pb::event_service_server::EventService;
    unary {}
    rest {
        type SubscribeEventsStream = UnboundedReceiverStream<EventItem>;
        async fn subscribe_events(&self, request: Request<pb::SubscribeRequest>) -> Result<Response<Self::SubscribeEventsStream>, Status> {
            Ok(Response::new(self.subscribe(request.into_inner().encode_to_vec())))
        }
    }
}

service! {
    pb::messaging_service_server::MessagingService;
    unary {
        send_text "SendText" pb::SendTextRequest => pb::SendResult;
        send_reaction "SendReaction" pb::SendReactionRequest => pb::SendResult;
        edit_message "EditMessage" pb::EditMessageRequest => pb::SendResult;
        delete_message "DeleteMessage" pb::DeleteMessageRequest => pb::SendResult;
        fetch_message_history "FetchMessageHistory" pb::FetchMessageHistoryRequest => pb::FetchMessageHistoryResponse;
        send_presence "SendPresence" pb::SendPresenceRequest => pb::Empty;
        mark_read "MarkRead" pb::MarkReadRequest => pb::Empty;
        mark_chat_read "MarkChatRead" pb::MarkReadRequest => pb::Empty;
        mark_unread "MarkUnread" pb::MarkReadRequest => pb::Empty;
        star_message "StarMessage" pb::StarMessageRequest => pb::Empty;
        archive_chat "ArchiveChat" pb::ArchiveChatRequest => pb::Empty;
        pin_chat "PinChat" pb::PinChatRequest => pb::Empty;
        mute_chat "MuteChat" pb::MuteChatRequest => pb::Empty;
        delete_chat "DeleteChat" pb::DeleteChatRequest => pb::Empty;
        send_contact "SendContact" pb::SendContactRequest => pb::SendResult;
        send_interactive_reply "SendInteractiveReply" pb::SendInteractiveReplyRequest => pb::SendResult;
        send_poll "SendPoll" pb::SendPollRequest => pb::SendPollResult;
        send_poll_vote "SendPollVote" pb::SendPollVoteRequest => pb::SendResult;
        aggregate_poll_votes "AggregatePollVotes" pb::AggregatePollVotesRequest => pb::PollTally;
        post_status_text "PostStatusText" pb::PostStatusTextRequest => pb::SendResult;
        revoke_status "RevokeStatus" pb::RevokeStatusRequest => pb::SendResult;
        get_status_audience "GetStatusAudience" pb::AccountRef => pb::StatusAudienceResponse;
    }
    rest {
        async fn send_media(&self, request: Request<Streaming<pb::SendMediaChunk>>) -> Result<Response<pb::SendResult>, Status> {
            let mut stream = request.into_inner();
            let mut header = None;
            let mut bytes = Vec::new();
            while let Some(chunk) = stream.message().await? {
                match chunk.part {
                    Some(pb::send_media_chunk::Part::Header(h)) => header = Some(h),
                    Some(pb::send_media_chunk::Part::Chunk(c)) => bytes.extend(c),
                    None => {}
                }
            }
            let header = header.ok_or_else(|| Status::invalid_argument("no header"))?;
            self.lock().media_sent.push(bytes);
            self.unary("SendMedia", header.encode_to_vec())
        }
        async fn post_status_media(&self, _: Request<Streaming<pb::PostStatusMediaChunk>>) -> Result<Response<pb::SendResult>, Status> {
            Self::refuse("PostStatusMedia")
        }
    }
}

#[async_trait]
impl pb::media_service_server::MediaService for Handler {
    type DownloadMediaStream = FrameStream<pb::MediaChunk>;

    async fn download_media(
        &self,
        request: Request<pb::DownloadMediaRequest>,
    ) -> Result<Response<Self::DownloadMediaStream>, Status> {
        let mut state = self.lock();
        state.log.push((
            "DownloadMedia".to_owned(),
            request.into_inner().encode_to_vec(),
        ));
        let bytes = state.media.clone();
        let mut frames = vec![Ok(pb::MediaChunk {
            part: Some(pb::media_chunk::Part::Meta(pb::MediaMeta {
                mime_type: String::new(),
                file_length: bytes.len() as u64,
            })),
        })];
        frames.extend(bytes.chunks(4096).map(|c| {
            Ok(pb::MediaChunk {
                part: Some(pb::media_chunk::Part::Chunk(c.to_vec())),
            })
        }));
        Ok(Response::new(Box::pin(tokio_stream::iter(frames))))
    }
}

service! {
    pb::contact_service_server::ContactService;
    unary {
        check_on_whats_app "CheckOnWhatsApp" pb::CheckOnWhatsAppRequest => pb::CheckOnWhatsAppResponse;
        get_profile_picture "GetProfilePicture" pb::JidRequest => pb::ProfilePictureResponse;
        set_profile_picture "SetProfilePicture" pb::SetProfilePictureRequest => pb::Empty;
        remove_profile_picture "RemoveProfilePicture" pb::AccountRef => pb::Empty;
        get_push_name "GetPushName" pb::AccountRef => pb::PushNameResponse;
        set_push_name "SetPushName" pb::SetPushNameRequest => pb::Empty;
        get_about "GetAbout" pb::JidRequest => pb::AboutResponse;
        get_business_profile "GetBusinessProfile" pb::JidRequest => pb::BusinessProfileResponse;
        subscribe_presence "SubscribePresence" pb::SubscribePresenceRequest => pb::Empty;
        resolve_lid_pn "ResolveLidPn" pb::ResolveLidPnRequest => pb::ResolveLidPnResponse;
        list_lid_mappings "ListLidMappings" pb::AccountRef => pb::ListLidMappingsResponse;
        set_about "SetAbout" pb::SetAboutRequest => pb::Empty;
        block_contact "BlockContact" pb::JidRequest => pb::Empty;
        unblock_contact "UnblockContact" pb::JidRequest => pb::Empty;
        get_blocklist "GetBlocklist" pb::AccountRef => pb::GetBlocklistResponse;
    }
    rest {}
}

service! {
    pb::group_service_server::GroupService;
    unary {
        create_group "CreateGroup" pb::CreateGroupRequest => pb::GroupJidResponse;
        add_participants "AddParticipants" pb::ParticipantsRequest => pb::ParticipantsResponse;
        remove_participants "RemoveParticipants" pb::ParticipantsRequest => pb::ParticipantsResponse;
        promote_admins "PromoteAdmins" pb::ParticipantsRequest => pb::ParticipantsResponse;
        demote_admins "DemoteAdmins" pb::ParticipantsRequest => pb::ParticipantsResponse;
        set_group_subject "SetGroupSubject" pb::GroupTextRequest => pb::Empty;
        set_group_description "SetGroupDescription" pb::GroupTextRequest => pb::Empty;
        get_group_metadata "GetGroupMetadata" pb::GroupRef => pb::GroupMetadataResponse;
        get_invite_link "GetInviteLink" pb::GroupRef => pb::InviteLinkResponse;
        revoke_invite_link "RevokeInviteLink" pb::GroupRef => pb::InviteLinkResponse;
        join_with_invite "JoinWithInvite" pb::JoinWithInviteRequest => pb::GroupJidResponse;
        list_participating "ListParticipating" pb::AccountRef => pb::ListGroupsResponse;
        leave_group "LeaveGroup" pb::GroupRef => pb::Empty;
        set_group_announce "SetGroupAnnounce" pb::GroupToggleRequest => pb::Empty;
        set_group_locked "SetGroupLocked" pb::GroupToggleRequest => pb::Empty;
        set_group_ephemeral "SetGroupEphemeral" pb::GroupEphemeralRequest => pb::Empty;
        preview_invite "PreviewInvite" pb::PreviewInviteRequest => pb::GroupMetadataResponse;
        set_group_photo "SetGroupPhoto" pb::SetGroupPhotoRequest => pb::Empty;
        get_membership_requests "GetMembershipRequests" pb::GroupRef => pb::MembershipRequestsResponse;
        approve_membership_requests "ApproveMembershipRequests" pb::ParticipantsRequest => pb::ParticipantsResponse;
        reject_membership_requests "RejectMembershipRequests" pb::ParticipantsRequest => pb::ParticipantsResponse;
        set_group_membership_approval "SetGroupMembershipApproval" pb::GroupToggleRequest => pb::Empty;
        set_group_member_add_mode "SetGroupMemberAddMode" pb::GroupMemberAddModeRequest => pb::Empty;
        set_group_member_link_mode "SetGroupMemberLinkMode" pb::GroupMemberLinkModeRequest => pb::Empty;
        set_group_member_share_history_mode "SetGroupMemberShareHistoryMode" pb::GroupMemberShareHistoryModeRequest => pb::Empty;
    }
    rest {}
}

/// A running fake relay. Dropping it stops the server and removes the socket.
pub struct FakeRelay {
    socket: PathBuf,
    handler: Handler,
    server: JoinHandle<()>,
}

impl FakeRelay {
    /// `name` keeps sockets of tests running in parallel apart.
    pub fn start(name: &str) -> Self {
        let socket = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.sock"));
        let _ = std::fs::remove_file(&socket);
        let listener = UnixListener::bind(&socket).expect("bind the fake relay socket");
        let handler = Handler::default();
        let services = handler.clone();
        let server = tokio::spawn(async move {
            Server::builder()
                .add_service(pb::account_service_server::AccountServiceServer::new(
                    services.clone(),
                ))
                .add_service(pb::event_service_server::EventServiceServer::new(
                    services.clone(),
                ))
                .add_service(pb::messaging_service_server::MessagingServiceServer::new(
                    services.clone(),
                ))
                .add_service(pb::contact_service_server::ContactServiceServer::new(
                    services.clone(),
                ))
                .add_service(pb::media_service_server::MediaServiceServer::new(
                    services.clone(),
                ))
                .add_service(pb::group_service_server::GroupServiceServer::new(services))
                .serve_with_incoming(UnixListenerStream::new(listener))
                .await
                .expect("the fake relay stopped");
        });
        Self {
            socket,
            handler,
            server,
        }
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// Answers every later call of `rpc` with `reply`.
    pub fn answer(&self, rpc: &str, reply: &impl Message) {
        self.handler
            .lock()
            .replies
            .insert(rpc.to_owned(), reply.encode_to_vec());
    }

    /// Answers every send on `account` with a new id and acks it.
    pub fn auto_send(&self, account: &str) {
        self.handler.lock().auto_send = Some(account.to_owned());
    }

    /// The file every `DownloadMedia` gets.
    pub fn serve_media(&self, bytes: Vec<u8>) {
        self.handler.lock().media = bytes;
    }

    /// The bytes of each `SendMedia`, in order.
    pub fn media_sent(&self) -> Vec<Vec<u8>> {
        self.handler.lock().media_sent.clone()
    }

    /// Sends an event to every subscriber, or holds it for the next one.
    pub fn publish(&self, envelope: pb::EventEnvelope) {
        let mut state = self.handler.lock();
        state.subscribers.retain(|s| !s.is_closed());
        if state.subscribers.is_empty() {
            state.held.push_back(envelope);
            return;
        }
        for subscriber in &state.subscribers {
            let _ = subscriber.send(Ok(envelope.clone()));
        }
    }

    /// The requests received for `rpc`, in order.
    pub fn requests<M: Message + Default>(&self, rpc: &str) -> Vec<M> {
        self.handler
            .lock()
            .log
            .iter()
            .filter(|(name, _)| name == rpc)
            .map(|(_, bytes)| M::decode(bytes.as_slice()).expect("a recorded request decodes"))
            .collect()
    }
}

impl Drop for FakeRelay {
    fn drop(&mut self) {
        self.server.abort();
        let _ = std::fs::remove_file(&self.socket);
    }
}
