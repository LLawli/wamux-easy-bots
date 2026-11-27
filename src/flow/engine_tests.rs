use std::collections::{BTreeMap, VecDeque};
use std::future::{Future, ready};
use std::time::Duration;

use super::{Entry, Root, entry_for_event, entry_for_message, render_plain, resume, start};
use crate::contract::model::EventKind;
use crate::contract::{Bot, parse};
use crate::event::{Event, EventBody, Message, MessageRef, Sender};
use crate::flow::{
    Awaiting, Context, Cursor, Effects, OutBody, Outcome, Outgoing, Record, ScriptCall,
    ScriptResult, Sent, Value,
};

/// Records what a flow does; answers scripts from a queue.
#[derive(Default)]
struct Fake {
    sent: Vec<Outgoing>,
    stores: BTreeMap<(String, String), Record>,
    scripts: VecDeque<ScriptResult>,
    calls: Vec<ScriptCall>,
    deleted: Vec<MessageRef>,
    removed: Vec<(String, String)>,
    admins: Vec<String>,
    /// What `remove-member` fails with, when set.
    refuse_removal: Option<String>,
}

impl Fake {
    fn texts(&self) -> Vec<String> {
        self.sent
            .iter()
            .filter_map(|o| match &o.body {
                OutBody::Text(t) => Some(t.clone()),
                _ => None,
            })
            .collect()
    }

    fn script(&mut self, status: Option<i32>, stdout: &str) {
        self.scripts.push_back(ScriptResult {
            status,
            stdout: stdout.into(),
            stderr: "falhou aqui\n".into(),
        });
    }
}

// The fake answers at once, so each method returns a ready future.
impl Effects for Fake {
    fn delete_message(
        &mut self,
        target: MessageRef,
    ) -> impl Future<Output = Result<(), String>> + Send {
        self.deleted.push(target);
        ready(Ok(()))
    }

    fn remove_member(
        &mut self,
        group: &str,
        who: &str,
    ) -> impl Future<Output = Result<(), String>> + Send {
        if let Some(reason) = &self.refuse_removal {
            return ready(Err(reason.clone()));
        }
        self.removed.push((group.to_owned(), who.to_owned()));
        ready(Ok(()))
    }

    fn is_admin(
        &mut self,
        _group: &str,
        who: &str,
    ) -> impl Future<Output = Result<bool, String>> + Send {
        ready(Ok(self.admins.iter().any(|a| a == who)))
    }

    fn send(&mut self, out: Outgoing) -> impl Future<Output = Result<Sent, String>> + Send {
        self.sent.push(out);
        ready(Ok(Sent {
            id: format!("OUT{}", self.sent.len()),
        }))
    }

    fn store_get(
        &mut self,
        store: &str,
        key: &str,
    ) -> impl Future<Output = Result<Option<Record>, String>> + Send {
        ready(Ok(self.stores.get(&(store.into(), key.into())).cloned()))
    }

    fn store_put(
        &mut self,
        store: &str,
        key: &str,
        record: Record,
    ) -> impl Future<Output = Result<(), String>> + Send {
        self.stores.insert((store.into(), key.into()), record);
        ready(Ok(()))
    }

    fn store_update(
        &mut self,
        store: &str,
        key: &str,
        fields: Record,
    ) -> impl Future<Output = Result<bool, String>> + Send {
        let found = self.stores.get_mut(&(store.into(), key.into()));
        let updated = found.is_some();
        if let Some(record) = found {
            record.extend(fields);
        }
        ready(Ok(updated))
    }

    fn store_delete(
        &mut self,
        store: &str,
        key: &str,
    ) -> impl Future<Output = Result<(), String>> + Send {
        self.stores.remove(&(store.into(), key.into()));
        ready(Ok(()))
    }

    fn store_search(
        &mut self,
        store: &str,
        filters: &[(String, String)],
    ) -> impl Future<Output = Result<Vec<(String, Record)>, String>> + Send {
        let found = self
            .stores
            .iter()
            .filter(|((s, k), r)| {
                s == store
                    && filters.iter().all(|(f, v)| {
                        if f == "key" {
                            k == v
                        } else {
                            r.get(f) == Some(v)
                        }
                    })
            })
            .map(|((_, k), r)| (k.clone(), r.clone()))
            .collect();
        ready(Ok(found))
    }

    fn run(
        &mut self,
        call: ScriptCall,
    ) -> impl Future<Output = Result<ScriptResult, String>> + Send {
        self.calls.push(call);
        ready(
            self.scripts
                .pop_front()
                .ok_or_else(|| "no scripted result".to_owned()),
        )
    }
}

/// A bot with one command `c` whose body is `body`, and the stores named.
fn bot(body: &str) -> Bot {
    let source = format!(
        "bot \"t\" {{\n account \"a\"\n listen {{ dm }}\n store \"s\" {{ }}\n commands {{\n  command \"c\" {{\n{body}\n  }}\n }}\n}}"
    );
    parse(&source).unwrap_or_else(|e| panic!("{e:?}\n{source}"))
}

fn ctx(text: &str) -> Context {
    let event = Event {
        account: "acc-1".into(),
        body: EventBody::Message(Message {
            key: MessageRef {
                chat: "111@lid".into(),
                id: "IN1".into(),
                ..MessageRef::default()
            },
            sender: Sender {
                jid: "111@lid".into(),
                alt: None,
                push_name: "Ana".into(),
            },
            text: text.into(),
            ..Message::default()
        }),
    };
    Context::new("t", "acc-1", &event, Some(text))
}

async fn run(bot: &Bot, fx: &mut Fake) -> (Cursor, Outcome) {
    start(bot, Root::Command(0), &ctx("!c"), fx).await
}

async fn answer(bot: &Bot, cursor: &mut Cursor, text: &str, fx: &mut Fake) -> Outcome {
    resume(bot, cursor, Value::text(text), &ctx(text), fx).await
}

#[tokio::test]
async fn reply_fills_in_built_ins() {
    let bot = bot("reply \"Oi {{sender.name}}, você disse {{message.text}}\"");
    let mut fx = Fake::default();
    let (_, outcome) = run(&bot, &mut fx).await;
    assert_eq!(outcome, Outcome::Done);
    assert_eq!(fx.texts(), ["Oi Ana, você disse !c"]);
    assert!(fx.sent[0].quote, "reply quotes the message");
}

#[tokio::test]
async fn ask_waits_and_the_answer_fills_the_variable() {
    let bot = bot("ask \"Nome?\" into=\"nome\"\nreply \"Oi {{nome}}\"");
    let mut fx = Fake::default();
    let (mut cursor, outcome) = run(&bot, &mut fx).await;
    assert_eq!(outcome, Outcome::Waiting);
    let wait = cursor.waiting.clone().unwrap();
    assert_eq!(wait.into, "nome");
    assert!(matches!(wait.awaiting, Awaiting::Answer { ref question, .. } if question == "OUT1"));

    assert_eq!(
        answer(&bot, &mut cursor, "Aragorn", &mut fx).await,
        Outcome::Done
    );
    assert_eq!(fx.texts(), ["Nome?", "Oi Aragorn"]);
}

#[tokio::test]
async fn if_else_if_else() {
    let bot = bot(
        "ask \"n\" into=\"n\"\nif \"{{n}}\" gte=18 { reply \"adulto\" }\nelse-if \"{{n}}\" gte=13 { reply \"jovem\" }\nelse { reply \"criança\" }",
    );
    for (age, expected) in [("30", "adulto"), ("15", "jovem"), ("8", "criança")] {
        let mut fx = Fake::default();
        let (mut cursor, _) = run(&bot, &mut fx).await;
        answer(&bot, &mut cursor, age, &mut fx).await;
        assert_eq!(
            fx.texts().last().map(String::as_str),
            Some(expected),
            "age {age}"
        );
    }
}

#[tokio::test]
async fn a_while_with_an_ask_inside_survives_between_messages() {
    let bot = bot(
        "ask \"Nome?\" into=\"nome\"\nwhile \"{{nome}}\" not-matches=\"^[A-Za-z ]{3,}$\" limit=3 {\n ask \"De novo:\" into=\"nome\"\n}\nreply \"Ok {{nome}}\"",
    );
    let mut fx = Fake::default();
    let (mut cursor, _) = run(&bot, &mut fx).await;
    assert_eq!(
        answer(&bot, &mut cursor, "X1", &mut fx).await,
        Outcome::Waiting
    );
    // Saved and loaded between messages, as the runtime does.
    let saved = serde_json::to_string(&cursor).unwrap();
    let mut cursor: Cursor = serde_json::from_str(&saved).unwrap();
    assert_eq!(
        answer(&bot, &mut cursor, "Y2", &mut fx).await,
        Outcome::Waiting
    );
    assert_eq!(
        answer(&bot, &mut cursor, "Aragorn", &mut fx).await,
        Outcome::Done
    );
    assert_eq!(fx.texts(), ["Nome?", "De novo:", "De novo:", "Ok Aragorn"]);
}

#[tokio::test]
async fn while_fails_past_its_limit() {
    let bot = bot("set \"x\" \"a\"\nwhile \"{{x}}\" equals=\"a\" limit=3 { reply \"volta\" }");
    let mut fx = Fake::default();
    let (cursor, outcome) = run(&bot, &mut fx).await;
    assert_eq!(
        outcome,
        Outcome::Failed("`while` stopped after 3 turns".into())
    );
    assert_eq!(fx.texts().len(), 3);
    assert!(cursor.waiting.is_none());
}

#[tokio::test]
async fn for_over_search_results_and_literals() {
    let bot = bot(
        "search \"s\" into=\"todos\"\nset \"t\" \"Lista:\"\nfor each=\"p\" in=\"todos\" { set \"t\" \"{{t}} {{p.nome}}\" }\nreply \"{{t}} ({{todos.count}})\"\nfor each=\"x\" \"a\" \"b\" { reply \"{{x}}\" }",
    );
    let mut fx = Fake::default();
    for (key, nome) in [("1", "Aragorn"), ("2", "Gandalf")] {
        fx.stores.insert(
            ("s".into(), key.into()),
            Record::from([("nome".to_owned(), nome.to_owned())]),
        );
    }
    let (_, outcome) = run(&bot, &mut fx).await;
    assert_eq!(outcome, Outcome::Done);
    assert_eq!(fx.texts(), ["Lista: Aragorn Gandalf (2)", "a", "b"]);
}

#[tokio::test]
async fn stop_ends_the_run() {
    let bot = bot("if \"a\" equals=\"a\" { reply \"um\"; stop }\nreply \"dois\"");
    let mut fx = Fake::default();
    let (_, outcome) = run(&bot, &mut fx).await;
    assert_eq!(outcome, Outcome::Done);
    assert_eq!(fx.texts(), ["um"]);
}

#[tokio::test]
async fn save_stored_search_and_delete() {
    let bot = bot(
        "if stored=\"s\" key=\"{{sender.lid}}\" { reply \"já tem\"; stop }\nsave \"s\" key=\"{{sender.lid}}\" { field \"nome\" \"Ana\" }\nsearch \"s\" nome=\"Ana\" into=\"r\"\nreply \"{{r.count}} {{r.0.nome}}\"\ndelete \"s\" key=\"{{sender.lid}}\"\nif stored=\"s\" key=\"{{sender.lid}}\" { reply \"ficou\" }",
    );
    let mut fx = Fake::default();
    run(&bot, &mut fx).await;
    assert_eq!(fx.texts(), ["1 Ana"]);
    assert!(fx.stores.is_empty());
}

#[tokio::test]
async fn combinators() {
    let bot = bot(
        "if all {\n check \"5\" gt=1\n any {\n  check \"a\" equals=\"b\"\n  check \"SIM\" equals=\"sim\" ignore-case=#true\n }\n none { check \"x\" contains=\"y\" }\n then { reply \"sim\" }\n}\nelse { reply \"não\" }",
    );
    let mut fx = Fake::default();
    run(&bot, &mut fx).await;
    assert_eq!(fx.texts(), ["sim"]);
}

#[tokio::test]
async fn comparisons_read_numbers_as_people_type_them() {
    let bot = bot("ask \"n\" into=\"n\"\nif \"{{n}}\" gt=\"2,4\" { reply \"maior\" }");
    let mut fx = Fake::default();
    let (mut cursor, _) = run(&bot, &mut fx).await;
    answer(&bot, &mut cursor, " 2.5 ", &mut fx).await;
    assert_eq!(fx.texts().last().map(String::as_str), Some("maior"));

    let mut fx = Fake::default();
    let (mut cursor, _) = run(&bot, &mut fx).await;
    let outcome = answer(&bot, &mut cursor, "dois", &mut fx).await;
    assert_eq!(outcome, Outcome::Failed("`dois` is not a number".into()));
}

#[tokio::test]
async fn a_pattern_with_placeholders_is_compiled_when_it_runs() {
    let bot = bot(
        "set \"p\" \"^a+$\"\nif \"AAA\" matches=\"{{p}}\" ignore-case=#true { reply \"casou\" }",
    );
    let mut fx = Fake::default();
    run(&bot, &mut fx).await;
    assert_eq!(fx.texts(), ["casou"]);
}

#[tokio::test]
async fn script_into_a_variable() {
    let bot = bot("run \"./nome.sh\" \"{{sender.lid}}\" into=\"r\"\nreply \"={{r}}\"");
    let mut fx = Fake::default();
    fx.script(Some(0), "  Aragorn\n");
    run(&bot, &mut fx).await;
    assert_eq!(fx.texts(), ["=Aragorn"]);
    assert_eq!(fx.calls[0].argv, ["./nome.sh", "111@lid"]);
}

#[tokio::test]
async fn script_output_as_text_or_json() {
    let bot = bot("run \"a\"\nrun \"b\" output=\"json\"");
    let mut fx = Fake::default();
    fx.script(Some(0), "texto\n");
    fx.script(
        Some(0),
        r#"{"ordered": false, "actions": [{"text": "1"}, {"text": "2", "reply": true}]}"#,
    );
    run(&bot, &mut fx).await;
    assert_eq!(fx.texts(), ["texto", "1", "2"]);
    assert!(fx.sent[0].quote && fx.sent[0].ordered);
    assert!(!fx.sent[1].ordered && !fx.sent[1].quote && fx.sent[2].quote);
}

#[tokio::test]
async fn script_failures() {
    let plain = bot("run \"./x.sh\"");
    let mut fx = Fake::default();
    fx.script(Some(2), "");
    assert_eq!(
        run(&plain, &mut fx).await.1,
        Outcome::Failed("`./x.sh` exited with status 2: falhou aqui".into())
    );

    let mut fx = Fake::default();
    fx.script(None, "");
    let (_, outcome) = run(&plain, &mut fx).await;
    assert_eq!(
        outcome,
        Outcome::Failed("`./x.sh` was stopped before it finished (timeout: 30s)".into())
    );

    let bad_json = bot("run \"./x.sh\" output=\"json\"");
    let mut fx = Fake::default();
    fx.script(Some(0), "oi");
    let (_, outcome) = run(&bad_json, &mut fx).await;
    assert!(
        matches!(outcome, Outcome::Failed(ref e) if e.starts_with("`./x.sh`: the script's output"))
    );
}

#[tokio::test]
async fn script_as_a_condition() {
    let bot = bot("if run \"./pode.sh\" { reply \"pode\" }\nelse { reply \"não pode\" }");
    for (status, expected) in [(0, "pode"), (1, "não pode")] {
        let mut fx = Fake::default();
        fx.script(Some(status), "");
        run(&bot, &mut fx).await;
        assert_eq!(fx.texts(), [expected]);
    }
    let mut fx = Fake::default();
    fx.script(Some(3), "");
    let (_, outcome) = run(&bot, &mut fx).await;
    assert_eq!(
        outcome,
        Outcome::Failed("`./pode.sh` exited with status 3: falhou aqui".into())
    );
    assert_eq!(fx.calls[0].timeout, Duration::from_secs(30));
}

#[tokio::test]
async fn poll_waits_for_the_vote() {
    let bot = bot(
        "poll \"Classe de {{sender.name}}?\" into=\"c\" { option \"Mago\"; option \"Ladino\" }\nreply \"{{c}}\"",
    );
    let mut fx = Fake::default();
    let (mut cursor, outcome) = run(&bot, &mut fx).await;
    assert_eq!(outcome, Outcome::Waiting);
    assert_eq!(
        fx.sent[0].body,
        OutBody::Poll {
            question: "Classe de Ana?".into(),
            options: vec!["Mago".into(), "Ladino".into()],
            multiple: false,
        }
    );
    assert!(matches!(
        cursor.waiting.as_ref().unwrap().awaiting,
        Awaiting::Vote { ref poll, .. } if poll == "OUT1"
    ));
    answer(&bot, &mut cursor, "Mago", &mut fx).await;
    assert_eq!(fx.texts(), ["Mago"]);
}

#[tokio::test]
async fn a_cursor_from_another_version_of_the_bot_fails_cleanly() {
    let before = bot("if \"a\" equals=\"a\" {\n ask \"n\" into=\"n\"\n}");
    let after = bot("reply \"mudou\"");
    let mut fx = Fake::default();
    let (mut cursor, _) = run(&before, &mut fx).await;
    let outcome = answer(&after, &mut cursor, "x", &mut fx).await;
    assert!(matches!(outcome, Outcome::Failed(ref e) if e.contains("changed")));
}

#[test]
fn commands_are_found_ignoring_case_and_by_alias() {
    let source = "bot \"t\" { account \"a\"; listen { dm }; commands prefix=\"!\" { unknown reply=\"?\"; command \"cadastro\" alias=\"registrar\" { stop }; command \"lista\" { stop } } }";
    let bot = parse(source).unwrap();
    assert_eq!(
        entry_for_message(&bot, "!cadastro"),
        Entry::Run(Root::Command(0))
    );
    assert_eq!(
        entry_for_message(&bot, "  !Registrar agora"),
        Entry::Run(Root::Command(0))
    );
    assert_eq!(
        entry_for_message(&bot, "!LISTA"),
        Entry::Run(Root::Command(1))
    );
    assert!(matches!(entry_for_message(&bot, "!nada"), Entry::Reply(_)));
    assert_eq!(entry_for_message(&bot, "oi"), Entry::Ignore);

    let Entry::Reply(reply) = entry_for_message(&bot, "!nada") else {
        panic!()
    };
    assert_eq!(render_plain(&reply, &ctx("!nada")), "?");
}

#[test]
fn flows_and_event_handlers_have_their_entry() {
    let source = "bot \"t\" { account \"a\"; listen { dm }; flow { stop }; on \"call\" { stop } }";
    let bot = parse(source).unwrap();
    assert_eq!(entry_for_message(&bot, "qualquer"), Entry::Run(Root::Flow));
    assert_eq!(entry_for_event(&bot, EventKind::Call), Some(Root::On(0)));
    assert_eq!(entry_for_event(&bot, EventKind::Reaction), None);
}

#[test]
fn the_most_specific_reaction_handler_wins() {
    use super::entry_for_reaction;
    let source = "bot \"t\" { account \"a\"; listen { dm }; on \"reaction\" scope=\"all\" { stop }; on \"reaction\" { stop }; on \"reaction\" message=\"menu\" { stop } }";
    let bot = parse(source).unwrap();
    assert_eq!(
        entry_for_reaction(&bot, true, Some("menu")),
        Some(Root::On(2))
    );
    assert_eq!(
        entry_for_reaction(&bot, true, Some("outro")),
        Some(Root::On(1))
    );
    assert_eq!(entry_for_reaction(&bot, true, None), Some(Root::On(1)));
    assert_eq!(
        entry_for_reaction(&bot, false, Some("menu")),
        Some(Root::On(0))
    );

    let only_own =
        parse("bot \"t\" { account \"a\"; listen { dm }; on \"reaction\" { stop } }").unwrap();
    assert_eq!(entry_for_reaction(&only_own, false, None), None);
}

#[tokio::test]
async fn reply_and_send_carry_their_name() {
    let bot = bot("reply \"a\" name=\"menu\"\nsend \"b\"");
    let mut fx = Fake::default();
    run(&bot, &mut fx).await;
    assert_eq!(fx.sent[0].name.as_deref(), Some("menu"));
    assert_eq!(fx.sent[1].name, None);
}

#[tokio::test]
async fn a_found_record_carries_its_key() {
    // The to-do case: find a record, then change or delete that one.
    let bot = bot(
        "save \"s\" key=\"{{message.id}}\" { field \"texto\" \"leite\" }\nsearch \"s\" texto=\"leite\" into=\"achadas\"\nfor each=\"t\" in=\"achadas\" {\n save \"s\" key=\"{{t.key}}\" { field \"texto\" \"leite\"; field \"feito\" \"sim\" }\n}\nsearch \"s\" into=\"todas\"\nreply \"{{todas.count}} {{todas.0.key}} {{todas.0.feito}}\"",
    );
    let mut fx = Fake::default();
    let (_, outcome) = run(&bot, &mut fx).await;
    assert_eq!(outcome, Outcome::Done);
    assert_eq!(fx.texts(), ["1 IN1 sim"]);
}

#[tokio::test]
async fn an_empty_key_fails_the_run_instead_of_saving_junk() {
    let saving = bot("set \"nada\" \"\"\nsave \"s\" key=\"{{nada}}\" { field \"x\" \"1\" }");
    let mut fx = Fake::default();
    let (_, outcome) = run(&saving, &mut fx).await;
    assert_eq!(
        outcome,
        Outcome::Failed("`save` in store `s`: key=\"{{nada}}\" came out empty".into())
    );
    assert!(fx.stores.is_empty());

    let lookup = bot(
        "set \"nada\" \"\"\nif stored=\"s\" key=\"{{nada}}\" { reply \"tem\" }\nelse { reply \"não tem\" }",
    );
    let mut fx = Fake::default();
    run(&lookup, &mut fx).await;
    assert_eq!(fx.texts(), ["não tem"]);
}

#[tokio::test]
async fn a_command_reads_its_arguments_even_after_an_ask() {
    use super::{command_vars, start_with};
    let source = "bot \"t\" { account \"a\"; listen { dm }; commands prefix=\"hb2/\" { command \"c\" { ask \"Certeza?\" into=\"r\"; reply \"{{command.name}}: [{{command.args}}] {{r}}\" } } }";
    let bot = parse(source).unwrap();
    let vars = command_vars(&bot, "  hb2/c  30 graus ").unwrap();
    let mut fx = Fake::default();
    let (cursor, _) = start_with(
        &bot,
        Root::Command(0),
        vars,
        &ctx("hb2/c 30 graus"),
        &mut fx,
    )
    .await;
    // Saved and loaded between messages, as the runtime does.
    let mut cursor: crate::flow::Cursor =
        serde_json::from_str(&serde_json::to_string(&cursor).unwrap()).unwrap();
    answer(&bot, &mut cursor, "sim", &mut fx).await;
    assert_eq!(fx.texts(), ["Certeza?", "c: [30 graus] sim"]);

    let bare = command_vars(&bot, "hb2/c").unwrap();
    assert_eq!(
        bare["command"].get(&["args".to_owned()]),
        Some(Value::text(""))
    );
    assert_eq!(command_vars(&bot, "sem prefixo"), None);
}

#[tokio::test]
async fn a_script_gets_the_flows_variables() {
    let bot = bot("set \"n\" \"7\"\nsearch \"s\" into=\"todos\"\nrun \"./media.py\" into=\"m\"");
    let mut fx = Fake::default();
    fx.stores.insert(
        ("s".into(), "K1".into()),
        Record::from([("nota".to_owned(), "9".to_owned())]),
    );
    fx.script(Some(0), "9");
    run(&bot, &mut fx).await;
    let vars = &fx.calls[0].vars;
    assert_eq!(vars["n"], Value::text("7"));
    assert_eq!(
        vars["todos"].get(&["0".into(), "nota".into()]),
        Some(Value::text("9"))
    );
    assert_eq!(
        vars["todos"].get(&["0".into(), "key".into()]),
        Some(Value::text("K1"))
    );
}

#[tokio::test]
async fn add_counts_and_sums() {
    let counter = bot(
        "add \"pontos\" 1\nadd \"pontos\" 1\nadd \"total\" \"0,1\"\nadd \"total\" 0.2\nadd \"vidas\" 3\nadd \"vidas\" -1\nreply \"{{pontos}} {{total}} {{vidas}}\"",
    );
    let mut fx = Fake::default();
    run(&counter, &mut fx).await;
    assert_eq!(fx.texts(), ["2 0.3 2"]);

    let typed = bot("ask \"Quanto?\" into=\"v\"\nadd \"soma\" \"{{v}}\"\nreply \"{{soma}}\"");
    let mut fx = Fake::default();
    let (mut cursor, _) = run(&typed, &mut fx).await;
    let outcome = answer(&typed, &mut cursor, "muito", &mut fx).await;
    assert_eq!(outcome, Outcome::Failed("`muito` is not a number".into()));
}

#[tokio::test]
async fn update_marks_a_found_record_without_copying_its_fields() {
    let marking = bot(
        "save \"s\" key=\"K1\" { field \"texto\" \"leite\"; field \"feito\" \"nao\" }\nupdate \"s\" key=\"K1\" { field \"feito\" \"sim\" }\nsearch \"s\" into=\"r\"\nreply \"{{r.0.texto}} {{r.0.feito}}\"",
    );
    let mut fx = Fake::default();
    run(&marking, &mut fx).await;
    assert_eq!(fx.texts(), ["leite sim"]);

    let missing = bot("update \"s\" key=\"NADA\" { field \"feito\" \"sim\" }");
    let mut fx = Fake::default();
    let (_, outcome) = run(&missing, &mut fx).await;
    assert_eq!(
        outcome,
        Outcome::Failed("`update` in store `s`: no record under key `NADA`".into())
    );
    assert!(fx.stores.is_empty(), "update never creates a record");
}

#[tokio::test]
async fn for_numbers_its_items_even_across_an_ask() {
    let numbered = bot(
        "set \"lista\" \"\"\nfor each=\"x\" \"a\" \"b\" \"c\" index=\"n\" {\n if \"{{n}}\" equals=2 { ask \"E o {{x}}?\" into=\"r\" }\n set \"lista\" \"{{lista}} {{n}}.{{x}}\"\n}\nreply \"{{lista}}\"",
    );
    let mut fx = Fake::default();
    let (cursor, outcome) = run(&numbered, &mut fx).await;
    assert_eq!(outcome, Outcome::Waiting);
    let mut cursor: crate::flow::Cursor =
        serde_json::from_str(&serde_json::to_string(&cursor).unwrap()).unwrap();
    answer(&numbered, &mut cursor, "ok", &mut fx).await;
    assert_eq!(fx.texts(), ["E o b?", " 1.a 2.b 3.c"]);
}

#[tokio::test]
async fn search_where_compares_like_a_condition() {
    let finding = bot(
        "search \"s\" feito=\"nao\" into=\"r\" {\n where \"texto\" contains=\"LEITE\" ignore-case=#true\n where \"qtd\" gte=2\n}\nreply \"{{r.count}} {{r.0.key}}\"\nsearch \"s\" into=\"k\" { where \"key\" starts-with=\"K3\" }\nreply \"{{k.count}} {{k.0.texto}}\"",
    );
    let mut fx = Fake::default();
    for (key, texto, qtd, feito) in [
        ("K1", "comprar leite", "3", "nao"),
        ("K2", "leite de coco", "1", "nao"),
        ("K3", "Leite em pó", "5", "sim"),
        ("K4", "pão", "9", "nao"),
    ] {
        fx.stores.insert(
            ("s".into(), key.into()),
            Record::from([
                ("texto".to_owned(), texto.to_owned()),
                ("qtd".to_owned(), qtd.to_owned()),
                ("feito".to_owned(), feito.to_owned()),
            ]),
        );
    }
    run(&finding, &mut fx).await;
    assert_eq!(fx.texts(), ["1 K1", "1 Leite em pó"]);
}

#[tokio::test]
async fn map_looks_a_value_up() {
    let grading = bot(
        "ask \"Nota?\" into=\"r\"\nmap \"nota\" \"{{r}}\" ignore-case=#true {\n \"oito\" \"8\"\n três \"3\"\n \"dez\" \"{{r}}=10\"\n else \"?\"\n}\nreply \"{{nota}}\"",
    );
    for (typed, expected) in [
        (" Oito ", "8"),
        ("TRÊS", "3"),
        ("dez", "dez=10"),
        ("onze", "?"),
    ] {
        let mut fx = Fake::default();
        let (mut cursor, _) = run(&grading, &mut fx).await;
        answer(&grading, &mut cursor, typed, &mut fx).await;
        assert_eq!(
            fx.texts().last().map(String::as_str),
            Some(expected),
            "{typed}"
        );
    }

    let strict = bot("map \"n\" \"onze\" { \"oito\" \"8\" }");
    let mut fx = Fake::default();
    let (_, outcome) = run(&strict, &mut fx).await;
    assert_eq!(
        outcome,
        Outcome::Failed("`map` into `n`: `onze` matches no case".into())
    );
}

#[test]
fn command_words_split_the_arguments() {
    use super::command_vars;
    let source = "bot \"t\" { account \"a\"; listen { dm }; commands prefix=\"nc4/\" { command \"add\" { stop } } }";
    let bot = parse(source).unwrap();
    let vars = command_vars(&bot, "nc4/add  2   comprar leite ").unwrap();
    let get = |path: &str| {
        vars["command"]
            .get(&path.split('.').map(str::to_owned).collect::<Vec<_>>())
            .map(|v| v.render())
    };
    assert_eq!(get("word.1").as_deref(), Some("2"));
    assert_eq!(get("after.1").as_deref(), Some("comprar leite"));
    assert_eq!(get("word.3").as_deref(), Some("leite"));
    assert_eq!(get("after.3").as_deref(), Some(""));
    assert_eq!(get("word.4"), None);
}

#[tokio::test]
async fn map_when_lines_compare_in_file_order() {
    let grading = bot(
        "ask \"?\" into=\"r\"\nmap \"n\" \"{{r}}\" ignore-case=#true {\n when matches=#\"^(3|tr[eê]s)$\"# \"3\"\n when starts-with=\"seis\" \"6\"\n \"sete\" \"7\"\n when contains=\"e\" \"tem e\"\n else \"?\"\n}\nreply \"{{n}}\"",
    );
    for (typed, expected) in [
        ("TRÊS", "3"),
        ("3", "3"),
        ("seis mesmo", "6"),
        ("Sete", "7"),
        ("dez", "tem e"),
        ("um", "?"),
    ] {
        let mut fx = Fake::default();
        let (mut cursor, _) = run(&grading, &mut fx).await;
        answer(&grading, &mut cursor, typed, &mut fx).await;
        assert_eq!(
            fx.texts().last().map(String::as_str),
            Some(expected),
            "{typed}"
        );
    }
}

#[tokio::test]
async fn try_catches_a_failure_and_goes_on() {
    let guarded = bot(
        "try {\n run \"./x.sh\"\n reply \"não chega\"\n}\ncatch { reply \"falhou: {{error.message}}\" }\nreply \"depois\"",
    );
    let mut fx = Fake::default();
    fx.script(Some(2), "");
    let (_, outcome) = run(&guarded, &mut fx).await;
    assert_eq!(outcome, Outcome::Done);
    assert_eq!(
        fx.texts(),
        [
            "falhou: `./x.sh` exited with status 2: falhou aqui",
            "depois"
        ]
    );

    let swallowed = bot("try { update \"s\" key=\"nada\" { field \"a\" \"b\" } }\nreply \"segue\"");
    let mut fx = Fake::default();
    run(&swallowed, &mut fx).await;
    assert_eq!(fx.texts(), ["segue"]);
}

#[tokio::test]
async fn the_innermost_try_catches() {
    let nested = bot(
        "try {\n try { run \"./x.sh\" }\n catch { reply \"dentro\" }\n reply \"meio\"\n}\ncatch { reply \"fora\" }",
    );
    let mut fx = Fake::default();
    fx.script(Some(1), "");
    run(&nested, &mut fx).await;
    assert_eq!(fx.texts(), ["dentro", "meio"]);
}

#[tokio::test]
async fn a_try_holds_across_an_ask() {
    let waiting = bot(
        "try {\n ask \"Quanto?\" into=\"v\"\n add \"total\" \"{{v}}\"\n}\ncatch { reply \"{{error.message}}\" }",
    );
    let mut fx = Fake::default();
    let (cursor, _) = run(&waiting, &mut fx).await;
    let mut cursor: crate::flow::Cursor =
        serde_json::from_str(&serde_json::to_string(&cursor).unwrap()).unwrap();
    let outcome = answer(&waiting, &mut cursor, "muito", &mut fx).await;
    assert_eq!(outcome, Outcome::Done);
    assert_eq!(fx.texts(), ["Quanto?", "`muito` is not a number"]);
}

#[tokio::test]
async fn a_while_past_its_limit_inside_try_is_caught() {
    let looping = bot(
        "set \"x\" \"a\"\ntry { while \"{{x}}\" equals=\"a\" limit=2 { set \"y\" \"b\" } }\ncatch { reply \"{{error.message}}\" }",
    );
    let mut fx = Fake::default();
    let (_, outcome) = run(&looping, &mut fx).await;
    assert_eq!(outcome, Outcome::Done);
    assert_eq!(fx.texts(), ["`while` stopped after 2 turns"]);
}

fn photo() -> crate::event::Media {
    crate::event::Media {
        kind: crate::event::MediaKind::Image,
        mime: "image/jpeg".into(),
        direct_path: "/v/photo".into(),
        media_key: vec![1],
        file_enc_sha256: vec![],
        file_sha256: vec![],
        file_length: 10,
        seconds: 0,
        animated: false,
    }
}

#[tokio::test]
async fn sticker_takes_the_message_media_else_the_quoted_one() {
    let make = bot("sticker name=\"fig\"");
    let mut with_own = ctx("!c");
    with_own.media = Some(photo());
    let mut fx = Fake::default();
    start(&make, Root::Command(0), &with_own, &mut fx).await;
    assert!(matches!(&fx.sent[0].body, OutBody::Sticker(m) if m.direct_path == "/v/photo"));
    assert_eq!(
        (fx.sent[0].quote, fx.sent[0].name.as_deref()),
        (true, Some("fig"))
    );

    let mut replying = ctx("!c");
    let mut other = photo();
    other.direct_path = "/v/quoted".into();
    replying.quoted_media = Some(other);
    let mut fx = Fake::default();
    start(&make, Root::Command(0), &replying, &mut fx).await;
    assert!(matches!(&fx.sent[0].body, OutBody::Sticker(m) if m.direct_path == "/v/quoted"));

    let only_own = bot("sticker from=\"message\"");
    let mut fx = Fake::default();
    let (_, outcome) = start(&only_own, Root::Command(0), &replying, &mut fx).await;
    assert!(
        matches!(outcome, Outcome::Failed(ref e) if e.contains("the message has no image or video")),
        "{outcome:?}"
    );
}

#[tokio::test]
async fn sticker_without_media_is_caught() {
    let make = bot("try { sticker }\ncatch { reply \"{{error.message}}\" }");
    let mut fx = Fake::default();
    run(&make, &mut fx).await;
    assert_eq!(
        fx.texts(),
        ["`sticker`: the message has no image or video, and does not reply to one"]
    );
}

/// A message in a group, from 111, replying to a message 222 wrote.
fn group_reply(mentions: &[&str]) -> Context {
    let event = Event {
        account: "acc-1".into(),
        body: EventBody::Message(Message {
            key: MessageRef {
                chat: "g@g.us".into(),
                id: "IN1".into(),
                from_me: false,
                participant: Some("111@lid".into()),
            },
            sender: Sender {
                jid: "111@lid".into(),
                ..Sender::default()
            },
            text: "!c".into(),
            mentions: mentions.iter().map(|m| (*m).to_owned()).collect(),
            quoted: Some(crate::event::Quoted {
                id: "Q1".into(),
                participant: Some("222@lid".into()),
                media: None,
            }),
            ..Message::default()
        }),
    };
    Context::new("t", "acc-1", &event, Some("!c"))
}

#[tokio::test]
async fn remove_member_takes_the_mention_else_the_quoted_author() {
    let remove = bot("remove-member");
    let mut fx = Fake::default();
    start(
        &remove,
        Root::Command(0),
        &group_reply(&["333@lid"]),
        &mut fx,
    )
    .await;
    assert_eq!(fx.removed, [("g@g.us".to_owned(), "333@lid".to_owned())]);

    let mut fx = Fake::default();
    start(&remove, Root::Command(0), &group_reply(&[]), &mut fx).await;
    assert_eq!(fx.removed, [("g@g.us".to_owned(), "222@lid".to_owned())]);

    // The bot's own mention (how it was called) is not who to remove.
    let mut called = group_reply(&["999@lid"]);
    called.know_self(|j| j == "999@lid");
    let mut fx = Fake::default();
    start(&remove, Root::Command(0), &called, &mut fx).await;
    assert_eq!(fx.removed, [("g@g.us".to_owned(), "222@lid".to_owned())]);

    // Named, it fails when the name comes out empty instead of guessing.
    let named = bot("remove-member \"{{command.args}}\"");
    let mut fx = Fake::default();
    let (_, outcome) = start(
        &named,
        Root::Command(0),
        &group_reply(&["333@lid"]),
        &mut fx,
    )
    .await;
    assert!(
        matches!(outcome, Outcome::Failed(ref e) if e.contains("is empty")),
        "{outcome:?}"
    );
    assert_eq!(fx.removed, []);
}

#[tokio::test]
async fn remove_member_failures_reach_catch() {
    let remove = bot("try { remove-member }\ncatch { reply \"{{error.message}}\" }");
    let mut fx = Fake::default();
    run(&remove, &mut fx).await;
    assert_eq!(fx.texts(), ["`remove-member` only works in a group"]);

    let mut fx = Fake {
        refuse_removal: Some("WhatsApp did not remove 222@lid: 403".into()),
        ..Fake::default()
    };
    start(&remove, Root::Command(0), &group_reply(&[]), &mut fx).await;
    assert_eq!(fx.texts(), ["WhatsApp did not remove 222@lid: 403"]);

    let mut alone = group_reply(&[]);
    alone.quoted = None;
    let mut fx = Fake::default();
    start(&remove, Root::Command(0), &alone, &mut fx).await;
    assert_eq!(
        fx.texts(),
        ["`remove-member`: mention someone or reply to their message"]
    );
}

#[tokio::test]
async fn delete_message_deletes_the_quoted_one_or_the_command() {
    let delete = bot("delete-message\ndelete-message target=\"message\"");
    let mut fx = Fake::default();
    start(&delete, Root::Command(0), &group_reply(&[]), &mut fx).await;
    let ids: Vec<&str> = fx.deleted.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["Q1", "IN1"]);
    assert_eq!(fx.deleted[0].participant.as_deref(), Some("222@lid"));
    assert_eq!(fx.deleted[0].chat, "g@g.us");

    let caught = bot("try { delete-message }\ncatch { reply \"{{error.message}}\" }");
    let mut fx = Fake::default();
    run(&caught, &mut fx).await;
    assert_eq!(
        fx.texts(),
        ["`delete-message`: the message does not reply to one"]
    );
}

#[tokio::test]
async fn admin_conditions_ask_about_the_group() {
    let guarded = bot(
        "if not-admin=\"{{sender.lid}}\" { reply \"só admin\"; stop }\nif admin=\"{{message.quoted.sender}}\" { reply \"é admin\" }\nreply \"ok\"",
    );
    let mut fx = Fake::default();
    start(&guarded, Root::Command(0), &group_reply(&[]), &mut fx).await;
    assert_eq!(fx.texts(), ["só admin"]);

    let mut fx = Fake {
        admins: vec!["111@lid".into(), "222@lid".into()],
        ..Fake::default()
    };
    start(&guarded, Root::Command(0), &group_reply(&[]), &mut fx).await;
    assert_eq!(fx.texts(), ["é admin", "ok"]);

    let mut fx = Fake::default();
    let (_, outcome) = run(&guarded, &mut fx).await;
    assert!(
        matches!(outcome, Outcome::Failed(ref e) if e == "`admin` only works in a group"),
        "{outcome:?}"
    );
}
