use wamux_proto::v1 as pb;

use super::from_envelope;
use crate::event::{CallAction, Connection, EventBody, MessageRef, ReceiptKind};

#[expect(
    clippy::unnecessary_wraps,
    reason = "proto3 message fields hold a jid as Option, so call sites stay as short as the proto"
)]
fn jid(value: &str) -> Option<pb::Jid> {
    Some(pb::Jid {
        value: value.into(),
    })
}

fn envelope(event: pb::event_envelope::Event) -> pb::EventEnvelope {
    pb::EventEnvelope {
        account_uuid: "acc-1".into(),
        event: Some(event),
        ..Default::default()
    }
}

fn key(chat: &str, id: &str) -> pb::MessageKey {
    pb::MessageKey {
        chat: jid(chat),
        id: id.into(),
        from_me: false,
        participant: jid("111@lid"),
    }
}

fn body(event: pb::event_envelope::Event) -> EventBody {
    let event = from_envelope(envelope(event)).expect("a bot event");
    assert_eq!(event.account, "acc-1");
    event.body
}

#[test]
fn message_carries_sender_mentions_and_quote() {
    let m = pb::InboundMessage {
        key: Some(key("g@g.us", "M1")),
        chat: jid("g@g.us"),
        sender: jid("111@lid"),
        sender_alt: jid("5561999990000@s.whatsapp.net"),
        push_name: "Ana".into(),
        text: "@bot oi".into(),
        mentions: vec![pb::Mention {
            jid: jid("999@lid"),
        }],
        quote: Some(pb::QuoteContext {
            quoted: Some(key("g@g.us", "Q1")),
            participant: jid("999@lid"),
        }),
        ..Default::default()
    };
    let EventBody::Message(m) = body(pb::event_envelope::Event::Message(m)) else {
        panic!("expected a message")
    };
    assert_eq!(m.key.id, "M1");
    assert!(m.is_group());
    assert_eq!(m.sender.lid(), Some("111@lid"));
    assert_eq!(m.sender.phone(), Some("5561999990000"));
    assert_eq!(m.sender.push_name, "Ana");
    assert_eq!(m.mentions, ["999@lid"]);
    let quoted = m.quoted.unwrap();
    assert_eq!(
        (quoted.id.as_str(), quoted.participant.as_deref()),
        ("Q1", Some("999@lid"))
    );
}

#[test]
fn caption_is_the_text_of_a_media_message() {
    let m = pb::InboundMessage {
        key: Some(key("x@lid", "M2")),
        caption: "olha".into(),
        ..Default::default()
    };
    let EventBody::Message(m) = body(pb::event_envelope::Event::Message(m)) else {
        panic!()
    };
    assert_eq!(m.text, "olha");
}

#[test]
fn reaction_is_its_own_event() {
    let m = pb::InboundMessage {
        key: Some(key("g@g.us", "R1")),
        sender: jid("111@lid"),
        reaction: "❤️".into(),
        reaction_target: Some(key("g@g.us", "M1")),
        ..Default::default()
    };
    let EventBody::Reaction(r) = body(pb::event_envelope::Event::Message(m)) else {
        panic!("expected a reaction")
    };
    assert_eq!(r.emoji, "❤️");
    assert_eq!(
        r.target,
        MessageRef {
            chat: "g@g.us".into(),
            id: "M1".into(),
            from_me: false,
            participant: Some("111@lid".into()),
        }
    );
}

#[test]
fn receipt_presence_and_call() {
    let r = pb::ReceiptEvent {
        chat: jid("x@lid"),
        sender: jid("x@lid"),
        message_ids: vec!["M1".into()],
        r#type: pb::ReceiptType::Read as i32,
        ..Default::default()
    };
    let EventBody::Receipt(r) = body(pb::event_envelope::Event::Receipt(r)) else {
        panic!()
    };
    assert_eq!(r.kind, ReceiptKind::Read);

    let p = pb::PresenceUpdate {
        jid: jid("x@lid"),
        online: Some(true),
        chat_state: pb::ChatState::Composing as i32,
        ..Default::default()
    };
    let EventBody::Presence(p) = body(pb::event_envelope::Event::Presence(p)) else {
        panic!()
    };
    assert_eq!((p.online, p.state.as_str()), (Some(true), "composing"));

    let c = pb::CallEvent {
        from: jid("x@lid"),
        call_id: "C1".into(),
        action: Some(pb::call_event::Action::Offer(pb::CallOffer::default())),
        ..Default::default()
    };
    let EventBody::Call(c) = body(pb::event_envelope::Event::Call(c)) else {
        panic!()
    };
    assert_eq!((c.from.as_str(), c.action), ("x@lid", CallAction::Offer));
}

#[test]
fn server_ack_keeps_its_error() {
    let ok = pb::ServerAckEvent {
        id: "M1".into(),
        class: "message".into(),
        ..Default::default()
    };
    let EventBody::ServerAck(ack) = body(pb::event_envelope::Event::ServerAck(ok)) else {
        panic!()
    };
    assert_eq!((ack.id.as_str(), ack.error), ("M1", None));

    let refused = pb::ServerAckEvent {
        id: "M2".into(),
        error: "479".into(),
        ..Default::default()
    };
    let EventBody::ServerAck(ack) = body(pb::event_envelope::Event::ServerAck(refused)) else {
        panic!()
    };
    assert_eq!(ack.error.as_deref(), Some("479"));
}

#[test]
fn connection_state() {
    let c = pb::ConnectionStateChanged {
        state: pb::ConnectionState::Connected as i32,
        ..Default::default()
    };
    assert_eq!(
        body(pb::event_envelope::Event::Connection(c)),
        EventBody::Connection(Connection::Connected)
    );
}

#[test]
fn events_the_bots_do_not_use_are_dropped() {
    let other = pb::event_envelope::Event::PushName(pb::PushNameUpdate::default());
    assert!(from_envelope(envelope(other)).is_none());
    assert!(from_envelope(pb::EventEnvelope::default()).is_none());
}

#[test]
fn a_vote_inside_a_wrapper_is_a_poll_vote_event() {
    use prost::Message as _;
    use waproto::whatsapp as wa;
    let vote = wa::Message {
        poll_update_message: Some(wa::message::PollUpdateMessage {
            poll_creation_message_key: Some(wa::MessageKey {
                remote_jid: Some("g@g.us".into()),
                from_me: Some(true),
                id: Some("P1".into()),
                participant: None,
            }),
            vote: Some(wa::message::PollEncValue {
                enc_payload: Some(vec![1, 2, 3]),
                enc_iv: Some(vec![9; 12]),
            }),
            ..Default::default()
        }),
        ..Default::default()
    };
    let wrapped = wa::Message {
        ephemeral_message: Some(Box::new(wa::message::FutureProofMessage {
            message: Some(Box::new(vote)),
        })),
        ..Default::default()
    };
    let m = pb::InboundMessage {
        key: Some(key("g@g.us", "V1")),
        sender: jid("111@lid"),
        raw_message: wrapped.encode_to_vec(),
        ..Default::default()
    };
    let EventBody::PollVote(v) = body(pb::event_envelope::Event::Message(m)) else {
        panic!("expected a vote")
    };
    assert_eq!((v.poll.id.as_str(), v.poll.from_me), ("P1", true));
    assert_eq!((v.enc_payload, v.enc_iv), (vec![1, 2, 3], vec![9; 12]));
    assert_eq!(v.sender.jid, "111@lid");
}

#[test]
fn a_message_whose_raw_bytes_are_not_a_vote_stays_a_message() {
    let m = pb::InboundMessage {
        key: Some(key("x@lid", "M9")),
        text: "oi".into(),
        raw_message: vec![0xff, 0x00, 0x13],
        ..Default::default()
    };
    assert!(matches!(
        body(pb::event_envelope::Event::Message(m)),
        EventBody::Message(_)
    ));
}
