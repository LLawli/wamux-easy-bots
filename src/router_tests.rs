use super::{Identity, Router, SENT_MEMORY, strip_mention};
use crate::contract::model::EventKind;
use crate::contract::{Bot, parse};
use crate::event::{
    Call, Event, EventBody, Message, MessageRef, Presence, Quoted, Reaction, Sender,
};
use crate::relay::Account;

const OWN_PHONE: &str = "5561999990000:16@s.whatsapp.net";
const GROUP: &str = "120363000000000001@g.us";

fn bot(name: &str, listen: &str, rest: &str) -> Bot {
    let source =
        format!("bot \"{name}\" {{ account \"principal\"; listen {{ {listen} }}; {rest} }}");
    parse(&source).unwrap_or_else(|e| panic!("{e:?}\n{source}"))
}

fn flow_bot(name: &str, listen: &str) -> Bot {
    bot(name, listen, "flow { stop }")
}

fn accounts() -> Vec<Account> {
    vec![
        Account {
            uuid: "acc-1".into(),
            external_ref: "principal".into(),
            jid: OWN_PHONE.into(),
            connected: true,
        },
        Account {
            uuid: "acc-2".into(),
            external_ref: "outra".into(),
            jid: String::new(),
            connected: true,
        },
    ]
}

fn router(bots: &[Bot]) -> Router {
    Router::new(bots, &accounts()).unwrap()
}

fn message(chat: &str, from: &str, text: &str) -> Message {
    Message {
        key: MessageRef {
            chat: chat.into(),
            id: format!("IN-{text}"),
            from_me: false,
            participant: None,
        },
        sender: Sender {
            jid: from.into(),
            ..Sender::default()
        },
        text: text.into(),
        ..Message::default()
    }
}

fn on(account: &str, body: EventBody) -> Event {
    Event {
        account: account.into(),
        body,
    }
}

/// (bot, triggered) for each delivery.
fn routed(router: &Router, event: &Event) -> Vec<(usize, bool)> {
    router
        .route(event)
        .iter()
        .map(|d| (d.bot, d.triggered))
        .collect()
}

#[test]
fn bots_find_their_account_by_name_or_uuid() {
    let by_name = flow_bot("a", "dm");
    let mut by_uuid = flow_bot("b", "dm");
    by_uuid.account = "acc-2".into();
    let router = router(&[by_name, by_uuid]);
    assert_eq!(router.account_of(0), "acc-1");
    assert_eq!(router.account_of(1), "acc-2");
}

#[test]
fn an_unknown_account_lists_the_known_ones() {
    let mut lost = flow_bot("perdido", "dm");
    lost.account = "nenhuma".into();
    let Err(errors) = Router::new(&[lost], &accounts()) else {
        panic!("expected an error")
    };
    assert_eq!(
        errors[0].to_string(),
        "bot `perdido`: wamux has no account `nenhuma` (it has: principal (acc-1), outra (acc-2))"
    );
}

#[test]
fn own_identity_drops_the_device_and_learns_the_lid() {
    let mut router = router(&[flow_bot("a", "dm")]);
    router.learn_identity("acc-1", "123:4@lid");
    let me = router.identity("acc-1").unwrap();
    assert_eq!(me.phone.as_deref(), Some("5561999990000@s.whatsapp.net"));
    assert_eq!(me.lid.as_deref(), Some("123@lid"));
}

#[test]
fn group_mention_trigger() {
    let router = router(&[flow_bot("a", &format!("group \"{GROUP}\" trigger=mention"))]);

    let mut mentioned = message(GROUP, "111@lid", "@5561999990000 oi");
    mentioned.mentions = vec!["5561999990000@s.whatsapp.net".into()];
    assert_eq!(
        routed(&router, &on("acc-1", EventBody::Message(mentioned))),
        [(0, true)]
    );

    // Not triggered, but still delivered: it may answer a waiting `ask`.
    let plain = message(GROUP, "111@lid", "oi");
    assert_eq!(
        routed(&router, &on("acc-1", EventBody::Message(plain))),
        [(0, false)]
    );

    let elsewhere = message("120363000000000009@g.us", "111@lid", "oi");
    assert_eq!(
        routed(&router, &on("acc-1", EventBody::Message(elsewhere))),
        []
    );
}

#[test]
fn a_lid_mention_counts_once_the_lid_is_known() {
    let mut router = router(&[flow_bot("a", "groups trigger=mention")]);
    let mut m = message(GROUP, "111@lid", "@123 oi");
    m.mentions = vec!["123@lid".into()];
    let event = on("acc-1", EventBody::Message(m));
    assert_eq!(routed(&router, &event), [(0, false)]);
    router.learn_identity("acc-1", "123@lid");
    assert_eq!(routed(&router, &event), [(0, true)]);
    assert_eq!(router.route(&event)[0].text.as_deref(), Some("oi"));
}

#[test]
fn a_reply_triggers_only_the_bot_that_was_replied_to() {
    let mut router = router(&[
        flow_bot("a", "groups trigger=reply"),
        flow_bot("b", "groups trigger=reply"),
    ]);
    router.record_sent(1, "OUT-B");
    let mut reply = message(GROUP, "111@lid", "resposta");
    reply.quoted = Some(Quoted {
        id: "OUT-B".into(),
        ..Quoted::default()
    });
    assert_eq!(
        routed(&router, &on("acc-1", EventBody::Message(reply))),
        [(0, false), (1, true)]
    );
}

#[test]
fn the_bots_own_messages_never_come_back() {
    let mut router = router(&[flow_bot("a", "groups trigger=all")]);
    let mut echo = message(GROUP, OWN_PHONE, "eco");
    echo.key.id = "OUT-1".into();
    echo.key.from_me = true;
    router.record_sent(0, "OUT-1");
    assert_eq!(routed(&router, &on("acc-1", EventBody::Message(echo))), []);
}

#[test]
fn edits_and_deletions_are_not_new_messages() {
    let router = router(&[flow_bot("a", "dm")]);
    let mut edit = message("111@lid", "111@lid", "novo");
    edit.is_edit = true;
    assert_eq!(routed(&router, &on("acc-1", EventBody::Message(edit))), []);
}

#[test]
fn private_chats_by_contact_or_any() {
    let router = router(&[
        flow_bot("so-ana", "contact \"+55 61 98888-0000\""),
        flow_bot("todos", "dm trigger=mention"),
    ]);
    let mut from_ana = message("222@lid", "222@lid", "oi");
    from_ana.sender.alt = Some("5561988880000@s.whatsapp.net".into());
    assert_eq!(
        routed(&router, &on("acc-1", EventBody::Message(from_ana))),
        [(0, true), (1, false)]
    );
    let from_other = message("333@lid", "333@lid", "oi");
    assert_eq!(
        routed(&router, &on("acc-1", EventBody::Message(from_other))),
        [(1, false)]
    );
}

#[test]
fn the_most_specific_line_wins() {
    let router = router(&[flow_bot(
        "a",
        &format!("group \"{GROUP}\" trigger=all; groups trigger=mention"),
    )]);
    let in_listed = message(GROUP, "111@lid", "oi");
    assert_eq!(
        routed(&router, &on("acc-1", EventBody::Message(in_listed))),
        [(0, true)]
    );
    let in_other = message("120363000000000009@g.us", "111@lid", "oi");
    assert_eq!(
        routed(&router, &on("acc-1", EventBody::Message(in_other))),
        [(0, false)]
    );
}

#[test]
fn events_of_another_account_do_not_reach_the_bot() {
    let router = router(&[flow_bot("a", "dm")]);
    let m = message("111@lid", "111@lid", "oi");
    assert_eq!(router.route(&on("acc-2", EventBody::Message(m))), []);
}

#[test]
fn other_events_need_a_handler_and_a_listed_conversation() {
    let router = router(&[
        bot(
            "reage",
            &format!("group \"{GROUP}\""),
            "on \"reaction\" { stop }",
        ),
        flow_bot("so-mensagens", &format!("group \"{GROUP}\"")),
        bot("atende", "dm", "on \"call\" { stop }"),
    ]);
    let reaction = Reaction {
        key: MessageRef {
            chat: GROUP.into(),
            id: "R1".into(),
            ..MessageRef::default()
        },
        sender: Sender {
            jid: "111@lid".into(),
            ..Sender::default()
        },
        emoji: "❤️".into(),
        target: MessageRef::default(),
    };
    let delivered = router.route(&on("acc-1", EventBody::Reaction(reaction)));
    assert_eq!(delivered.len(), 1);
    assert_eq!(
        (delivered[0].bot, delivered[0].kind),
        (0, EventKind::Reaction)
    );

    let call = Call {
        from: "111@lid".into(),
        ..Call::default()
    };
    assert_eq!(
        routed(&router, &on("acc-1", EventBody::Call(call))),
        [(2, true)]
    );
}

#[test]
fn presence_goes_to_the_bots_following_that_contact() {
    let router = router(&[
        bot(
            "segue",
            "dm",
            "presence { contact \"5561977770000\" }; on \"presence\" { stop }",
        ),
        bot(
            "outro",
            "dm",
            "presence { contact \"999@lid\" }; on \"presence\" { stop }",
        ),
    ]);
    let update = Presence {
        jid: "5561977770000@s.whatsapp.net".into(),
        online: Some(true),
        state: String::new(),
    };
    assert_eq!(
        routed(&router, &on("acc-1", EventBody::Presence(update))),
        [(0, true)]
    );
}

#[test]
fn forward_bots_get_the_events_they_list() {
    let router = router(&[bot(
        "f",
        "dm",
        "events \"message\" \"reaction\"; forward { run \"x\" }",
    )]);
    let m = message("111@lid", "111@lid", "oi");
    assert_eq!(
        routed(&router, &on("acc-1", EventBody::Message(m))),
        [(0, true)]
    );
}

#[test]
fn strips_only_the_bots_own_leading_mention() {
    let me = Identity {
        phone: Some("5561999990000@s.whatsapp.net".into()),
        lid: Some("123@lid".into()),
    };
    assert_eq!(strip_mention("@5561999990000 !cadastro", &me), "!cadastro");
    assert_eq!(strip_mention("  @123, oi", &me), "oi");
    assert_eq!(strip_mention("@1234 oi", &me), "@1234 oi");
    assert_eq!(strip_mention("oi @123", &me), "oi @123");
    assert_eq!(strip_mention("@123", &me), "");
}

#[test]
fn sent_memory_forgets_the_oldest() {
    let mut router = router(&[flow_bot("a", "dm")]);
    for i in 0..=SENT_MEMORY {
        router.record_sent(0, &format!("OUT-{i}"));
    }
    assert!(!router.sent.has("OUT-0"));
    assert!(router.sent.has("OUT-1"));
    assert!(router.sent.has(&format!("OUT-{SENT_MEMORY}")));
}

#[test]
fn nothing_the_account_sends_reaches_a_bot() {
    // Typed on the phone, or sent by another program on the same wamux: the
    // router never recorded it, and still drops it.
    let router = router(&[flow_bot("a", "dm")]);
    let mut typed = message("111@lid", OWN_PHONE, "oi");
    typed.key.from_me = true;
    assert_eq!(routed(&router, &on("acc-1", EventBody::Message(typed))), []);

    let own_reaction = Reaction {
        key: MessageRef {
            chat: "111@lid".into(),
            id: "R9".into(),
            from_me: true,
            participant: None,
        },
        sender: Sender::default(),
        emoji: "👍".into(),
        target: MessageRef::default(),
    };
    let router = super::Router::new(
        &[bot("r", "dm", "on \"reaction\" scope=\"all\" { stop }")],
        &accounts(),
    )
    .unwrap();
    assert_eq!(
        routed(&router, &on("acc-1", EventBody::Reaction(own_reaction))),
        []
    );
}

#[test]
fn a_reaction_taken_back_reaches_no_bot() {
    let router = Router::new(
        &[bot("r", "dm", "on \"reaction\" scope=\"all\" { stop }")],
        &accounts(),
    )
    .unwrap();
    let taken_back = Reaction {
        key: MessageRef {
            chat: "111@lid".into(),
            id: "R1".into(),
            ..MessageRef::default()
        },
        sender: Sender {
            jid: "111@lid".into(),
            ..Sender::default()
        },
        emoji: String::new(),
        target: MessageRef::default(),
    };
    assert_eq!(
        routed(&router, &on("acc-1", EventBody::Reaction(taken_back))),
        []
    );
}
