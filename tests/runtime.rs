//! Bots running end to end against a fake wamux: events in, sends out.

mod support;

use std::path::Path;
use std::time::{Duration, Instant};

use support::fake_relay::FakeRelay;
use wamux_easy_bots::contract::parse;
use wamux_easy_bots::relay::Relay;
use wamux_easy_bots::runtime::{LoadedBot, Options, Runtime};
use wamux_easy_bots::store::Store;
use wamux_proto::v1 as pb;

const ACCOUNT: &str = "acc-1";
const OWN_PHONE: &str = "5561999990000";
const GROUP: &str = "120363000000000001@g.us";

#[expect(
    clippy::unnecessary_wraps,
    reason = "proto3 message fields hold a jid as Option, so call sites stay as short as the proto"
)]
fn jid(value: &str) -> Option<pb::Jid> {
    Some(pb::Jid {
        value: value.into(),
    })
}

struct Rig {
    fake: FakeRelay,
    runtime: tokio::task::JoinHandle<()>,
    next_id: usize,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.runtime.abort();
    }
}

async fn rig(name: &str, bots: &[&str], options: Options) -> Rig {
    rig_with(name, bots, options, |_| {}).await
}

/// A rig whose fake relay `script` prepares before the bots start.
async fn rig_with(
    name: &str,
    bots: &[&str],
    options: Options,
    script: impl FnOnce(&FakeRelay),
) -> Rig {
    let fake = FakeRelay::start(name);
    script(&fake);
    fake.answer(
        "ListAccounts",
        &pb::ListAccountsResponse {
            accounts: vec![pb::Account {
                uuid: ACCOUNT.into(),
                external_ref: "principal".into(),
                state: pb::ConnectionState::Connected as i32,
                jid: jid(&format!("{OWN_PHONE}:3@s.whatsapp.net")),
                push_name: String::new(),
            }],
        },
    );
    fake.auto_send(ACCOUNT);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).to_path_buf();
    let loaded = bots
        .iter()
        .map(|source| LoadedBot {
            bot: parse(source).unwrap_or_else(|e| panic!("{e:?}\n{source}")),
            dir: dir.clone(),
        })
        .collect();
    let relay = Relay::connect(fake.socket()).await.unwrap();
    let runtime = Runtime::start(loaded, relay, Store::open_in_memory().unwrap(), options)
        .await
        .unwrap();
    let runtime = tokio::spawn(runtime.run());
    // Until the runtime subscribed, events would be held, not lost; waiting
    // here keeps the acks of the first sends from being held too.
    wait_until(|| {
        !fake
            .requests::<pb::SubscribeRequest>("SubscribeEvents")
            .is_empty()
    })
    .await;
    Rig {
        fake,
        runtime,
        next_id: 0,
    }
}

async fn wait_until(mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "timed out");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

impl Rig {
    /// A message arriving; returns its id.
    fn say(
        &mut self,
        chat: &str,
        from: &str,
        text: &str,
        shape: impl FnOnce(&mut pb::InboundMessage),
    ) -> String {
        self.next_id += 1;
        let id = format!("IN{}", self.next_id);
        let mut message = pb::InboundMessage {
            key: Some(pb::MessageKey {
                chat: jid(chat),
                id: id.clone(),
                from_me: false,
                participant: if chat.ends_with("@g.us") {
                    jid(from)
                } else {
                    None
                },
            }),
            chat: jid(chat),
            sender: jid(from),
            push_name: "Ana".into(),
            text: text.into(),
            ..Default::default()
        };
        shape(&mut message);
        self.fake.publish(pb::EventEnvelope {
            account_uuid: ACCOUNT.into(),
            event: Some(pb::event_envelope::Event::Message(message)),
            ..Default::default()
        });
        id
    }

    fn dm(&mut self, from: &str, text: &str) -> String {
        self.say(from, from, text, |_| {})
    }

    fn sent(&self) -> Vec<pb::SendTextRequest> {
        self.fake.requests("SendText")
    }

    /// The texts sent once there are `count` of them.
    async fn texts(&self, count: usize) -> Vec<String> {
        wait_until(|| self.sent().len() >= count).await;
        self.sent().into_iter().map(|r| r.text).collect()
    }

    /// Gives the runtime time to act on what was said, for asserting that
    /// nothing was sent.
    async fn settle(&self) {
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

const ASK_BOT: &str = r#"
bot "nomes" {
    account "principal"
    listen { dm }
    commands {
        unknown reply="Não conheço."
        command "c" {
            ask "Nome?" into="nome"
            reply "Oi {{nome}}"
        }
    }
}
"#;

#[tokio::test]
async fn each_person_keeps_their_own_place() {
    let mut rig = rig("rt_each_person", &[ASK_BOT], Options::default()).await;
    rig.dm("111@lid", "!c");
    rig.texts(1).await;
    rig.dm("222@lid", "!c");
    rig.texts(2).await;
    rig.dm("222@lid", "Bia");
    rig.texts(3).await;
    rig.dm("111@lid", "Ana");
    let texts = rig.texts(4).await;
    assert_eq!(texts, ["Nome?", "Nome?", "Oi Bia", "Oi Ana"]);
    let sent = rig.sent();
    assert_eq!(sent[2].to, jid("222@lid"));
    assert_eq!(sent[3].to, jid("111@lid"));
    // A reply quotes the message it answers.
    assert!(sent[3].quote.is_some());
}

#[tokio::test]
async fn unknown_commands_and_plain_messages() {
    let mut rig = rig("rt_unknown", &[ASK_BOT], Options::default()).await;
    rig.dm("111@lid", "oi");
    rig.dm("111@lid", "!nada");
    assert_eq!(rig.texts(1).await, ["Não conheço."]);
    rig.settle().await;
    assert_eq!(
        rig.sent().len(),
        1,
        "a message without the prefix is ignored"
    );
}

#[tokio::test]
async fn a_command_starts_over() {
    let mut rig = rig("rt_starts_over", &[ASK_BOT], Options::default()).await;
    rig.dm("111@lid", "!c");
    rig.texts(1).await;
    rig.dm("111@lid", "!C");
    rig.texts(2).await;
    rig.dm("111@lid", "Ana");
    assert_eq!(rig.texts(3).await, ["Nome?", "Nome?", "Oi Ana"]);
}

#[tokio::test]
async fn group_trigger_and_answers_by_reply() {
    let bot = format!(
        r#"bot "grupo" {{
            account "principal"
            listen {{ group "{GROUP}" trigger=mention-or-reply; answers reply }}
            commands {{ command "c" {{ ask "Nome?" into="nome"; reply "Oi {{{{nome}}}}" }} }}
        }}"#
    );
    let mut rig = rig("rt_group", &[&bot], Options::default()).await;
    rig.say(GROUP, "111@lid", "!c", |_| {});
    rig.settle().await;
    assert!(rig.sent().is_empty(), "not mentioned: ignored");

    rig.say(GROUP, "111@lid", &format!("@{OWN_PHONE} !c"), |m| {
        m.mentions = vec![pb::Mention {
            jid: jid(&format!("{OWN_PHONE}@s.whatsapp.net")),
        }];
    });
    assert_eq!(rig.texts(1).await, ["Nome?"]);

    // Not a reply to the question: someone talking in the group.
    rig.say(GROUP, "111@lid", "conversa paralela", |_| {});
    rig.settle().await;
    assert_eq!(rig.sent().len(), 1);

    rig.say(GROUP, "111@lid", "Ana", |m| {
        m.quote = Some(pb::QuoteContext {
            quoted: Some(pb::MessageKey {
                chat: jid(GROUP),
                id: "OUT1".into(),
                from_me: true,
                participant: None,
            }),
            participant: jid(&format!("{OWN_PHONE}@s.whatsapp.net")),
        });
    });
    assert_eq!(rig.texts(2).await, ["Nome?", "Oi Ana"]);
}

#[tokio::test]
async fn forward_hands_the_message_to_a_script() {
    let bot = r#"
        bot "eco" {
            account "principal"
            listen { dm }
            forward {
                run "sh" "-c" "printf 'eco:%s:%s' \"$1\" \"$WAMUX_SENDER_LID\"" "sh" "{{message.text}}"
                on-error reply="falhou"
            }
        }
    "#;
    let mut rig = rig("rt_forward", &[bot], Options::default()).await;
    rig.dm("111@lid", "oi; rm -rf ~");
    assert_eq!(rig.texts(1).await, ["eco:oi; rm -rf ~:111@lid"]);
}

#[tokio::test]
async fn a_failing_forward_sends_its_on_error_reply() {
    let bot = r#"
        bot "quebra" {
            account "principal"
            listen { dm }
            forward { run "sh" "-c" "exit 4"; on-error reply="falhou" }
        }
    "#;
    let mut rig = rig("rt_forward_error", &[bot], Options::default()).await;
    rig.dm("111@lid", "oi");
    assert_eq!(rig.texts(1).await, ["falhou"]);
}

#[tokio::test]
async fn a_waiting_position_expires() {
    let bot = r#"
        bot "expira" {
            account "principal"
            listen { dm }
            memory per-user { expire-after "1s" reply="Tempo esgotado." }
            commands { command "c" { ask "Nome?" into="nome"; reply "Oi {{nome}}" } }
        }
    "#;
    let options = Options {
        sweep_every: Duration::from_millis(50),
        ..Options::default()
    };
    let mut rig = rig("rt_expiry", &[bot], options).await;
    rig.dm("111@lid", "!c");
    assert_eq!(rig.texts(2).await, ["Nome?", "Tempo esgotado."]);
    // The position is gone: an answer now starts nothing.
    rig.dm("111@lid", "Ana");
    rig.settle().await;
    assert_eq!(rig.sent().len(), 2);
}

/// A vote from `from` on poll `poll`, as WhatsApp delivers it: a message whose
/// raw bytes are a `pollUpdateMessage`.
fn vote(rig: &mut Rig, chat: &str, from: &str, poll: &str) {
    use prost::Message as _;
    use waproto::whatsapp as wa;
    let raw = wa::Message {
        poll_update_message: Some(wa::message::PollUpdateMessage {
            poll_creation_message_key: Some(wa::MessageKey {
                remote_jid: Some(chat.into()),
                from_me: Some(true),
                id: Some(poll.into()),
                participant: None,
            }),
            vote: Some(wa::message::PollEncValue {
                enc_payload: Some(vec![5; 40]),
                enc_iv: Some(vec![6; 12]),
            }),
            ..Default::default()
        }),
        ..Default::default()
    }
    .encode_to_vec();
    rig.say(chat, from, "", |m| m.raw_message = raw);
}

const OWN_LID: &str = "999@lid";

/// wamux knows the account's `@lid`, as it does once the account has paired.
fn own_lid(fake: &FakeRelay) {
    let phone = format!("{OWN_PHONE}@s.whatsapp.net");
    fake.answer(
        "ResolveLidPn",
        &pb::ResolveLidPnResponse {
            results: vec![pb::LidPnResult {
                query: jid(&phone),
                found: true,
                mapping: Some(pb::LidPnMapping {
                    lid: jid(OWN_LID),
                    pn: jid(&phone),
                    ..Default::default()
                }),
            }],
        },
    );
}

fn tally(option: &str, voter: &str) -> pb::PollTally {
    pb::PollTally {
        results: vec![pb::PollOptionResult {
            option: option.into(),
            voters: vec![pb::Jid {
                value: voter.into(),
            }],
        }],
        undecryptable: 0,
    }
}

#[tokio::test]
async fn a_vote_answers_the_poll_the_flow_waits_on() {
    let bot = r#"
        bot "classes" {
            account "principal"
            listen { dm }
            commands {
                command "c" {
                    poll "Classe?" into="classe" { option "Mago"; option "Ladino" }
                    reply "Escolheu {{classe}}"
                }
            }
        }
    "#;
    let mut rig = rig_with("rt_poll", &[bot], Options::default(), |fake| {
        own_lid(fake);
        fake.answer("AggregatePollVotes", &tally("Mago", "111@lid"));
    })
    .await;
    rig.dm("111@lid", "!c");
    wait_until(|| {
        !rig.fake
            .requests::<pb::SendPollRequest>("SendPoll")
            .is_empty()
    })
    .await;
    let poll: Vec<pb::SendPollRequest> = rig.fake.requests("SendPoll");
    assert_eq!(poll[0].options, ["Mago", "Ladino"]);

    vote(&mut rig, "111@lid", "111@lid", "OUT1");
    assert_eq!(rig.texts(1).await, ["Escolheu Mago"]);
    let opened: Vec<pb::AggregatePollVotesRequest> = rig.fake.requests("AggregatePollVotes");
    assert_eq!(
        opened[0].poll_creator,
        jid(OWN_LID),
        "the account's own polls are created under its @lid"
    );
    assert_eq!(opened[0].message_secret, vec![1; 32]);
}

#[tokio::test]
async fn a_vote_on_a_poll_no_bot_sent_is_ignored() {
    let mut rig = rig("rt_foreign_poll", &[ASK_BOT], Options::default()).await;
    vote(&mut rig, "111@lid", "111@lid", "ALHEIA");
    rig.settle().await;
    let opened: Vec<pb::AggregatePollVotesRequest> = rig.fake.requests("AggregatePollVotes");
    assert_eq!(opened, []);
    assert_eq!(rig.sent(), []);
}

/// The `cadastro-rpg` example, as shipped, from `!cadastro` to `!lista`.
#[tokio::test]
async fn the_rpg_registration_example_runs_end_to_end() {
    let source = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/cadastro-rpg/bot.kdl"),
    )
    .unwrap();
    let mut rig = rig_with("rt_example_rpg", &[&source], Options::default(), |fake| {
        own_lid(fake);
        fake.answer("AggregatePollVotes", &tally("Mago", "111@lid"));
    })
    .await;
    let own = format!("{OWN_PHONE}@s.whatsapp.net");
    let mention = |m: &mut pb::InboundMessage| {
        m.mentions = vec![pb::Mention { jid: jid(&own) }];
    };
    let reply_to = |id: &'static str| {
        move |m: &mut pb::InboundMessage| {
            m.quote = Some(pb::QuoteContext {
                quoted: Some(pb::MessageKey {
                    chat: jid(GROUP),
                    id: id.into(),
                    from_me: true,
                    participant: None,
                }),
                participant: None,
            });
        }
    };

    rig.say(
        GROUP,
        "111@lid",
        &format!("@{OWN_PHONE} !cadastro"),
        mention,
    );
    assert_eq!(rig.texts(1).await, ["Qual o nome do personagem?"]);
    rig.say(GROUP, "111@lid", "Aragorn", reply_to("OUT1"));
    wait_until(|| {
        !rig.fake
            .requests::<pb::SendPollRequest>("SendPoll")
            .is_empty()
    })
    .await;
    vote(&mut rig, GROUP, "111@lid", "OUT2");
    assert_eq!(rig.texts(2).await[1], "Confirma Aragorn, Mago? (sim/não)");
    rig.say(GROUP, "111@lid", "Sim ", reply_to("OUT3"));
    assert_eq!(rig.texts(3).await[2], "Aragorn, Mago, cadastrado!");

    rig.say(GROUP, "111@lid", &format!("@{OWN_PHONE} !lista"), mention);
    assert_eq!(
        rig.texts(4).await[3],
        "Personagens:\n- Aragorn (Mago), de Ana"
    );
}

fn react(rig: &mut Rig, chat: &str, from: &str, target: &str, emoji: &str) {
    let target = target.to_owned();
    let emoji = emoji.to_owned();
    rig.say(chat, from, "", move |m| {
        m.reaction = emoji;
        m.reaction_target = Some(pb::MessageKey {
            chat: jid(chat),
            id: target,
            from_me: true,
            participant: None,
        });
    });
}

#[tokio::test]
async fn reactions_reach_the_handler_for_the_message_reacted_to() {
    let menu = r#"
        bot "menu" {
            account "principal"
            listen { dm }
            commands {
                command "c" {
                    reply "Reaja para escolher" name="escolha"
                    reply "Outra mensagem"
                }
            }
            on "reaction" message="escolha" { reply "escolha:{{reaction.emoji}}" }
            on "reaction" { reply "minha:{{reaction.emoji}}:{{reaction.message}}" }
        }
    "#;
    let anything = r#"
        bot "tudo" {
            account "principal"
            listen { dm }
            on "reaction" scope="all" { reply "tudo:{{reaction.emoji}}" }
        }
    "#;
    let mut rig = rig("rt_reactions", &[menu, anything], Options::default()).await;
    rig.dm("111@lid", "!c");
    rig.texts(2).await;

    react(&mut rig, "111@lid", "111@lid", "OUT1", "👍");
    let texts = rig.texts(4).await;
    // The named message has its own handler; the other bot hears every reaction.
    let mut last_two = texts[2..].to_vec();
    last_two.sort();
    assert_eq!(last_two, ["escolha:👍", "tudo:👍"]);

    react(&mut rig, "111@lid", "111@lid", "OUT2", "❤️");
    let texts = rig.texts(6).await;
    let mut last_two = texts[4..].to_vec();
    last_two.sort();
    assert_eq!(last_two, ["minha:❤️:", "tudo:❤️"]);

    // Someone else's message: only `scope="all"` takes it.
    react(&mut rig, "111@lid", "111@lid", "ALHEIA", "😂");
    assert_eq!(rig.texts(7).await[6], "tudo:😂");
    rig.settle().await;
    assert_eq!(rig.sent().len(), 7);
}

#[tokio::test]
async fn a_flow_keeps_its_question_when_a_message_does_not_answer_it() {
    let bot = r#"
        bot "fluxo" {
            account "principal"
            listen { dm; answers reply }
            flow {
                ask "Nome?" into="nome"
                reply "Oi {{nome}}"
            }
        }
    "#;
    let mut rig = rig("rt_flow_waits", &[bot], Options::default()).await;
    rig.dm("111@lid", "começa");
    assert_eq!(rig.texts(1).await, ["Nome?"]);
    // Not a reply to the question: it neither answers nor restarts.
    rig.dm("111@lid", "conversa paralela");
    rig.settle().await;
    assert_eq!(rig.sent().len(), 1);
    rig.say("111@lid", "111@lid", "Ana", |m| {
        m.quote = Some(pb::QuoteContext {
            quoted: Some(pb::MessageKey {
                chat: jid("111@lid"),
                id: "OUT1".into(),
                from_me: true,
                participant: None,
            }),
            participant: None,
        });
    });
    assert_eq!(rig.texts(2).await, ["Nome?", "Oi Ana"]);
}

/// A JPEG made by ffmpeg, as a person's photo would arrive.
fn jpeg() -> Vec<u8> {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join("rt_sticker_photo.jpg");
    let status = std::process::Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=800x600",
            "-frames:v",
            "1",
        ])
        .arg(&path)
        .status()
        .expect("ffmpeg is needed for this test");
    assert!(status.success());
    std::fs::read(&path).unwrap()
}

#[tokio::test]
async fn a_reply_to_a_photo_becomes_a_sticker() {
    use prost::Message as _;
    use waproto::whatsapp as wa;
    let bot = r#"
        bot "fig" {
            account "principal"
            listen { dm }
            commands prefix="!" {
                command "fig" {
                    try { sticker }
                    catch { reply "Não deu: {{error.message}}" }
                }
            }
        }
    "#;
    let photo = jpeg();
    let mut rig = rig_with("rt_sticker", &[bot], Options::default(), |fake| {
        fake.serve_media(photo.clone());
    })
    .await;
    let reply = wa::Message {
        extended_text_message: Some(Box::new(wa::message::ExtendedTextMessage {
            text: Some("!fig".into()),
            context_info: Some(Box::new(wa::ContextInfo {
                quoted_message: Some(Box::new(wa::Message {
                    image_message: Some(Box::new(wa::message::ImageMessage {
                        mimetype: Some("image/jpeg".into()),
                        direct_path: Some("/v/foto".into()),
                        media_key: Some(vec![5; 32]),
                        file_length: Some(photo.len() as u64),
                        ..Default::default()
                    })),
                    ..Default::default()
                })),
                ..Default::default()
            })),
            ..Default::default()
        })),
        ..Default::default()
    };
    let id = rig.say("111@lid", "111@lid", "!fig", |m| {
        m.raw_message = reply.encode_to_vec();
        m.quote = Some(pb::QuoteContext {
            quoted: Some(pb::MessageKey {
                chat: jid("111@lid"),
                id: "FOTO".into(),
                from_me: false,
                participant: None,
            }),
            participant: jid("111@lid"),
        });
    });
    wait_until(|| !rig.fake.media_sent().is_empty()).await;
    let downloads: Vec<pb::DownloadMediaRequest> = rig.fake.requests("DownloadMedia");
    let descriptor = downloads[0].descriptor.clone().unwrap();
    assert_eq!(descriptor.direct_path, "/v/foto");
    assert_eq!(descriptor.media_type, pb::MediaType::Image as i32);
    let headers: Vec<pb::SendMediaHeader> = rig.fake.requests("SendMedia");
    assert_eq!(headers[0].media_type, pb::MediaType::Sticker as i32);
    assert_eq!(headers[0].mime_type, "image/webp");
    let quoted = headers[0].quote.clone().and_then(|q| q.quoted).unwrap();
    assert_eq!(quoted.id, id, "the sticker answers the command");
    let webp = &rig.fake.media_sent()[0];
    assert_eq!((&webp[..4], &webp[8..12]), (&b"RIFF"[..], &b"WEBP"[..]));
    assert!(rig.sent().is_empty(), "no error was replied");

    // A command with no media anywhere answers through `catch`.
    rig.dm("111@lid", "!fig");
    assert_eq!(
        rig.texts(1).await,
        ["Não deu: `sticker`: the message has no image or video, and does not reply to one"]
    );
}

fn moderation_bot() -> String {
    format!(
        r#"bot "moderador" {{
            account "principal"
            listen {{ group "{GROUP}" trigger=mention }}
            commands prefix="/" {{
                command "remover" {{
                    if not-admin="{{{{sender.lid}}}}" {{ reply "Só admin."; stop }}
                    try {{ remove-member; reply "Removido." }}
                    catch {{ reply "Não deu: {{{{error.message}}}}" }}
                }}
                command "apagar" {{
                    try {{ delete-message }}
                    catch {{ reply "Não deu: {{{{error.message}}}}" }}
                }}
            }}
        }}"#
    )
}

/// A group whose only admin is 111, with the bot knowing its own `@lid`.
async fn moderation_rig(name: &str) -> Rig {
    rig_with(name, &[&moderation_bot()], Options::default(), |fake| {
        own_lid(fake);
        fake.answer(
            "GetGroupMetadata",
            &pb::GroupMetadataResponse {
                metadata: Some(pb::GroupMetadata {
                    participants: vec![pb::GroupParticipant {
                        jid: jid("111@lid"),
                        phone_number: jid("5561888880000@s.whatsapp.net"),
                        r#type: pb::GroupParticipantType::Admin as i32,
                        ..Default::default()
                    }],
                    ..Default::default()
                }),
            },
        );
    })
    .await
}

/// `/command`, sent in the group by `from`, calling the bot by mention and
/// mentioning `also`, replying to `quoted` (id, author) when given.
fn moderate(rig: &mut Rig, from: &str, command: &str, also: &[&str], quoted: Option<(&str, &str)>) {
    let mut mentions = vec![pb::Mention { jid: jid(OWN_LID) }];
    mentions.extend(also.iter().map(|j| pb::Mention { jid: jid(j) }));
    rig.say(GROUP, from, &format!("@999 {command}"), |m| {
        m.mentions = mentions;
        m.quote = quoted.map(|(id, author)| pb::QuoteContext {
            quoted: Some(pb::MessageKey {
                chat: jid(GROUP),
                id: id.into(),
                from_me: false,
                participant: jid(author),
            }),
            participant: jid(author),
        });
    });
}

fn removed(rig: &Rig) -> Vec<Vec<pb::Jid>> {
    rig.fake
        .requests::<pb::ParticipantsRequest>("RemoveParticipants")
        .into_iter()
        .map(|r| r.participants)
        .collect()
}

#[tokio::test]
async fn remove_member_by_mention_or_reply_for_admins_only() {
    let mut rig = moderation_rig("rt_remove_member").await;
    let person = |j: &str| vec![pb::Jid { value: j.into() }];

    // A participant's `status` is WhatsApp's `type`, not a result: with no
    // `error` the removal happened.
    rig.fake.answer(
        "RemoveParticipants",
        &pb::ParticipantsResponse {
            results: vec![pb::ParticipantChange {
                jid: jid("333@lid"),
                status: "remove".into(),
                ..Default::default()
            }],
        },
    );
    // An admin names whom to remove; the bot's own mention is not a target.
    moderate(&mut rig, "111@lid", "/remover @333", &["333@lid"], None);
    assert_eq!(rig.texts(1).await, ["Removido."]);
    assert_eq!(removed(&rig), [person("333@lid")]);

    // Replying instead removes the author of the message replied to.
    moderate(
        &mut rig,
        "111@lid",
        "/remover",
        &[],
        Some(("SPAM", "444@lid")),
    );
    assert_eq!(rig.texts(2).await[1], "Removido.");
    assert_eq!(removed(&rig)[1], person("444@lid"));

    // Someone who is not an admin is refused before anything is asked. A
    // removal forgets the admin list (it may have removed an admin), so it is
    // read again once, then reused.
    let reads = |fake: &FakeRelay| fake.requests::<pb::GroupRef>("GetGroupMetadata").len();
    let before = reads(&rig.fake);
    for n in [3, 4] {
        moderate(&mut rig, "555@lid", "/remover @333", &["333@lid"], None);
        assert_eq!(rig.texts(n).await[n - 1], "Só admin.");
    }
    assert_eq!(removed(&rig).len(), 2);
    assert_eq!(reads(&rig.fake), before + 1);

    // WhatsApp refusing the removal reaches `catch` with its reason.
    rig.fake.answer(
        "RemoveParticipants",
        &pb::ParticipantsResponse {
            results: vec![pb::ParticipantChange {
                jid: jid("333@lid"),
                status: "remove".into(),
                error: "404".into(),
                ..Default::default()
            }],
        },
    );
    moderate(&mut rig, "111@lid", "/remover @333", &["333@lid"], None);
    assert_eq!(
        rig.texts(5).await[4],
        "Não deu: WhatsApp did not remove 333@lid: not in the group, error 404"
    );
}

#[tokio::test]
async fn delete_message_deletes_the_bots_own_and_waits_for_wamux_on_others() {
    let mut rig = moderation_rig("rt_delete_message").await;
    let deletes = |fake: &FakeRelay| fake.requests::<pb::DeleteMessageRequest>("DeleteMessage");

    // Deleting someone else's message waits for wamux (LLawli/wamux#276).
    moderate(
        &mut rig,
        "111@lid",
        "/apagar",
        &[],
        Some(("SPAM", "444@lid")),
    );
    assert!(rig.texts(1).await[0].contains("LLawli/wamux#276"));
    assert_eq!(deletes(&rig.fake).len(), 0);

    // The bot's own message is deleted for everyone.
    moderate(&mut rig, "111@lid", "/apagar", &[], Some(("OUT1", OWN_LID)));
    wait_until(|| !deletes(&rig.fake).is_empty()).await;
    let request = &deletes(&rig.fake)[0];
    let target = request.target.clone().unwrap();
    assert_eq!(
        (target.id.as_str(), target.from_me, request.for_everyone),
        ("OUT1", true, true)
    );
}
