//! The relay client against a fake wamux on a real Unix socket.

mod support;

use support::fake_relay::FakeRelay;
use tokio_stream::StreamExt;
use wamux_easy_bots::event::{EventBody, MessageRef};
use wamux_easy_bots::relay::{Relay, RelayError};
use wamux_proto::v1 as pb;

#[expect(
    clippy::unnecessary_wraps,
    reason = "proto3 message fields hold a jid as Option, so call sites stay as short as the proto"
)]
fn jid(value: &str) -> Option<pb::Jid> {
    Some(pb::Jid {
        value: value.into(),
    })
}

fn sent(chat: &str, id: &str) -> pb::SendResult {
    pb::SendResult {
        key: Some(pb::MessageKey {
            chat: jid(chat),
            id: id.into(),
            from_me: true,
            participant: None,
        }),
        ..Default::default()
    }
}

#[tokio::test]
async fn lists_accounts() {
    let fake = FakeRelay::start("lists_accounts");
    fake.answer(
        "ListAccounts",
        &pb::ListAccountsResponse {
            accounts: vec![pb::Account {
                uuid: "acc-1".into(),
                external_ref: "principal".into(),
                state: pb::ConnectionState::Connected as i32,
                jid: jid("5561999990000@s.whatsapp.net"),
                push_name: String::new(),
            }],
        },
    );
    let relay = Relay::connect(fake.socket()).await.unwrap();
    let accounts = relay.accounts().await.unwrap();
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].external_ref, "principal");
    assert_eq!(accounts[0].jid, "5561999990000@s.whatsapp.net");
    assert!(accounts[0].connected);
}

#[tokio::test]
async fn streams_the_events_the_bots_use() {
    let fake = FakeRelay::start("streams_events");
    let relay = Relay::connect(fake.socket()).await.unwrap();
    let mut events = relay.events().await.unwrap();

    // Something the bots ignore, then a message: only the message comes out.
    fake.publish(pb::EventEnvelope {
        account_uuid: "acc-1".into(),
        event: Some(pb::event_envelope::Event::PushName(
            pb::PushNameUpdate::default(),
        )),
        ..Default::default()
    });
    fake.publish(pb::EventEnvelope {
        account_uuid: "acc-1".into(),
        event: Some(pb::event_envelope::Event::Message(pb::InboundMessage {
            key: Some(pb::MessageKey {
                chat: jid("g@g.us"),
                id: "M1".into(),
                ..Default::default()
            }),
            text: "!cadastro".into(),
            ..Default::default()
        })),
        ..Default::default()
    });

    let event = events.next().await.unwrap().unwrap();
    assert_eq!(event.account, "acc-1");
    let EventBody::Message(message) = event.body else {
        panic!("expected a message, got {:?}", event.body)
    };
    assert_eq!(message.text, "!cadastro");

    let subscribed: Vec<pb::SubscribeRequest> = fake.requests("SubscribeEvents");
    assert!(matches!(
        subscribed[0].selector,
        Some(pb::subscribe_request::Selector::AllAccounts(_))
    ));
}

#[tokio::test]
async fn sends_a_quoting_text_and_returns_its_key() {
    let fake = FakeRelay::start("sends_text");
    fake.answer("SendText", &sent("g@g.us", "OUT1"));
    let relay = Relay::connect(fake.socket()).await.unwrap();
    let quote = MessageRef {
        chat: "g@g.us".into(),
        id: "M1".into(),
        from_me: false,
        participant: Some("111@lid".into()),
    };

    let key = relay
        .send_text("acc-1", "g@g.us", "Oi", Some(&quote))
        .await
        .unwrap();
    assert_eq!(key.id, "OUT1");

    let [request]: [pb::SendTextRequest; 1] = fake.requests("SendText").try_into().unwrap();
    assert_eq!(request.text, "Oi");
    assert_eq!(request.to, jid("g@g.us"));
    let quoted = request.quote.unwrap().quoted.unwrap();
    assert_eq!(
        (quoted.id.as_str(), quoted.participant),
        ("M1", jid("111@lid"))
    );
}

#[tokio::test]
async fn sends_a_poll_and_keeps_its_secret() {
    let fake = FakeRelay::start("sends_poll");
    fake.answer(
        "SendPoll",
        &pb::SendPollResult {
            key: sent("g@g.us", "P1").key,
            message_secret: vec![7; 32],
            recipient_fanout: None,
        },
    );
    let relay = Relay::connect(fake.socket()).await.unwrap();
    let options = ["Mago".to_owned(), "Ladino".to_owned()];
    let poll = relay
        .send_poll("acc-1", "g@g.us", "Classe?", &options, 1)
        .await
        .unwrap();
    assert_eq!(poll.key.id, "P1");
    assert_eq!(poll.secret, vec![7; 32]);
    let [request]: [pb::SendPollRequest; 1] = fake.requests("SendPoll").try_into().unwrap();
    assert_eq!((request.options.len(), request.selectable_count), (2, 1));
}

#[tokio::test]
async fn a_send_without_a_key_is_an_error() {
    let fake = FakeRelay::start("send_without_key");
    let relay = Relay::connect(fake.socket()).await.unwrap();
    let err = relay
        .send_text("acc-1", "x@lid", "oi", None)
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            RelayError::Incomplete {
                rpc: "SendText",
                ..
            }
        ),
        "{err}"
    );
}

#[tokio::test]
async fn subscribes_to_presence() {
    let fake = FakeRelay::start("presence");
    let relay = Relay::connect(fake.socket()).await.unwrap();
    relay.subscribe_presence("acc-1", "x@lid").await.unwrap();
    let [request]: [pb::SubscribePresenceRequest; 1] =
        fake.requests("SubscribePresence").try_into().unwrap();
    assert_eq!(request.jid, jid("x@lid"));
}

#[tokio::test]
async fn an_absent_socket_says_where_it_looked() {
    let missing = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("nobody-here.sock");
    let Err(err) = Relay::connect(&missing).await else {
        panic!("connected to nothing")
    };
    assert!(err.to_string().contains("nobody-here.sock"), "{err}");
}

#[tokio::test]
async fn finds_the_other_namespace_of_a_jid() {
    let fake = FakeRelay::start("counterpart");
    fake.answer(
        "ResolveLidPn",
        &pb::ResolveLidPnResponse {
            results: vec![pb::LidPnResult {
                query: jid("5561999990000@s.whatsapp.net"),
                found: true,
                mapping: Some(pb::LidPnMapping {
                    lid: jid("123@lid"),
                    pn: jid("5561999990000@s.whatsapp.net"),
                    ..Default::default()
                }),
            }],
        },
    );
    let relay = Relay::connect(fake.socket()).await.unwrap();
    let lid = relay
        .counterpart("acc-1", "5561999990000@s.whatsapp.net")
        .await
        .unwrap();
    assert_eq!(lid.as_deref(), Some("123@lid"));
    let pn = relay.counterpart("acc-1", "123@lid").await.unwrap();
    assert_eq!(pn.as_deref(), Some("5561999990000@s.whatsapp.net"));
}

#[tokio::test]
async fn an_unknown_counterpart_is_none() {
    let fake = FakeRelay::start("counterpart_unknown");
    let relay = Relay::connect(fake.socket()).await.unwrap();
    assert_eq!(relay.counterpart("acc-1", "9@lid").await.unwrap(), None);
}

#[tokio::test]
async fn opens_a_vote_with_the_polls_secret() {
    let fake = FakeRelay::start("open_vote");
    fake.answer(
        "AggregatePollVotes",
        &pb::PollTally {
            results: vec![
                pb::PollOptionResult {
                    option: "Mago".into(),
                    voters: vec![pb::Jid {
                        value: "111@lid".into(),
                    }],
                },
                pb::PollOptionResult {
                    option: "Ladino".into(),
                    voters: vec![],
                },
            ],
            undecryptable: 0,
        },
    );
    let relay = Relay::connect(fake.socket()).await.unwrap();
    let options = ["Mago".to_owned(), "Ladino".to_owned()];
    let chosen = relay
        .open_vote(
            "acc-1",
            "P1",
            "999@lid",
            &[7; 32],
            &options,
            "111@lid",
            &[1],
            &[2],
        )
        .await
        .unwrap();
    assert_eq!(chosen, Some(vec!["Mago".to_owned()]));
    let [request]: [pb::AggregatePollVotesRequest; 1] =
        fake.requests("AggregatePollVotes").try_into().unwrap();
    assert_eq!(request.poll_creator, jid("999@lid"));
    assert_eq!(request.votes[0].voter, jid("111@lid"));
    assert_eq!(request.message_secret, vec![7; 32]);
}

#[tokio::test]
async fn a_vote_that_does_not_open_is_none() {
    let fake = FakeRelay::start("open_vote_fails");
    fake.answer(
        "AggregatePollVotes",
        &pb::PollTally {
            results: vec![],
            undecryptable: 1,
        },
    );
    let relay = Relay::connect(fake.socket()).await.unwrap();
    let opened = relay
        .open_vote(
            "acc-1",
            "P1",
            "999@lid",
            &[7; 32],
            &[],
            "111@lid",
            &[1],
            &[2],
        )
        .await
        .unwrap();
    assert_eq!(opened, None);
}

#[tokio::test]
async fn an_accounts_own_jid_comes_from_its_status() {
    let fake = FakeRelay::start("own_jid");
    fake.answer(
        "GetAccountStatus",
        &pb::AccountStatus {
            uuid: "acc-1".into(),
            jid: jid("5561999990000:7@s.whatsapp.net"),
            ..Default::default()
        },
    );
    let relay = Relay::connect(fake.socket()).await.unwrap();
    assert_eq!(
        relay.own_jid("acc-1").await.unwrap(),
        "5561999990000:7@s.whatsapp.net"
    );
}
