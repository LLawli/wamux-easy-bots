use std::time::Duration;

use super::parse;
use crate::contract::model::{
    Action, AnswerMode, Bot, CompareOp, Condition, ForSource, Handler, MemoryMode, Output, Scope,
    Trigger, Unknown,
};

/// A bot with the required sections around `body`.
fn bot(body: &str) -> String {
    format!("bot \"t\" {{\n    account \"a\"\n    listen {{ dm }}\n{body}\n}}\n")
}

/// A bot with one command whose body is `body`.
fn command(body: &str) -> String {
    bot(&format!("commands {{\n command \"c\" {{\n{body}\n }}\n}}"))
}

fn ok(source: &str) -> Bot {
    parse(source).unwrap_or_else(|errors| panic!("expected a bot, got {errors:#?}\n{source}"))
}

fn errors(source: &str) -> Vec<String> {
    match parse(source) {
        Ok(_) => panic!("expected errors for:\n{source}"),
        Err(errors) => errors.into_iter().map(|e| e.message).collect(),
    }
}

fn has_error(source: &str, needle: &str) {
    let errors = errors(source);
    assert!(
        errors.iter().any(|e| e.contains(needle)),
        "no error containing {needle:?} in {errors:#?}"
    );
}

fn body(bot: &Bot) -> &[Action] {
    match &bot.handler {
        Some(Handler::Commands(c)) => &c.commands[0].body,
        other => panic!("expected commands, got {other:?}"),
    }
}

#[test]
fn minimal_bot_gets_the_defaults() {
    let bot = ok(&command("reply \"pong\""));
    assert_eq!(bot.name, "t");
    assert_eq!(bot.account, "a");
    assert_eq!(bot.listen.rules[0].scope, Scope::Dm);
    assert_eq!(bot.listen.rules[0].trigger, Trigger::All);
    assert_eq!(bot.listen.answers, AnswerMode::Trigger);
    assert_eq!(bot.memory.mode, MemoryMode::PerUser);
    let Some(Handler::Commands(commands)) = &bot.handler else {
        panic!()
    };
    assert_eq!(commands.prefix, "!");
    assert_eq!(commands.unknown, Unknown::Ignore);
}

#[test]
fn group_trigger_defaults_to_mention_or_reply() {
    let source = "bot \"t\" { account \"a\"; listen { group \"g@g.us\"; groups trigger=all }; on \"call\" { stop } }";
    let bot = ok(source);
    assert_eq!(bot.listen.rules[0].trigger, Trigger::MentionOrReply);
    assert_eq!(bot.listen.rules[1].trigger, Trigger::All);
}

#[test]
fn kdl_syntax_errors_point_at_the_problem() {
    let source = command("if \"a\" equals=\"a\" { stop } else { stop }");
    let err = &parse(&source).unwrap_err()[0];
    assert!(err.offset > 0, "{err:?}");
}

#[test]
fn reports_every_missing_section() {
    let errors = errors("bot \"t\" { on \"call\" { stop } }");
    assert!(
        errors.iter().any(|e| e.contains("no `account")),
        "{errors:?}"
    );
    assert!(
        errors.iter().any(|e| e.contains("no `listen")),
        "{errors:?}"
    );
}

#[test]
fn bot_name_must_be_simple() {
    has_error(
        "bot \"Meu Bot\" { account \"a\"; listen { dm }; on \"call\" { stop } }",
        "lowercase letters",
    );
}

#[test]
fn one_bot_per_file() {
    let one = "bot \"a\" { account \"a\"; listen { dm }; on \"call\" { stop } }\n";
    has_error(
        &format!("{one}{}", one.replace("\"a\" {", "\"b\" {")),
        "one bot per file",
    );
}

#[test]
fn a_bot_must_do_something() {
    has_error("bot \"t\" { account \"a\"; listen { dm } }", "does nothing");
}

#[test]
fn only_one_handler() {
    has_error(
        &bot("commands { command \"c\" { stop } }\nflow { stop }"),
        "only one of",
    );
}

#[test]
fn unknown_action_suggests_the_closest() {
    has_error(&command("repy \"x\""), "did you mean `reply`");
}

#[test]
fn unknown_setting_suggests_the_closest() {
    has_error(&command("ask \"x\" int=\"y\""), "did you mean `into`");
    has_error(&command("react \"x\" to=\"y\""), "takes no `to=`");
    has_error(&command("reply \"x\" to=\"y\""), "it takes: name");
}

#[test]
fn variables_must_be_set_before_use() {
    has_error(
        &command("reply \"{{nome}}\""),
        "used before anything sets it",
    );
    ok(&command(
        "ask \"Nome?\" into=\"nome\"\nreply \"Oi {{nome}}\"",
    ));
}

#[test]
fn set_cannot_read_its_own_first_value() {
    has_error(&command("set \"x\" \"{{x}}!\""), "`x` is used before");
    ok(&command("set \"x\" \"a\"\nset \"x\" \"{{x}}b\""));
}

#[test]
fn built_in_names_are_reserved() {
    has_error(&command("set \"sender\" \"x\""), "built-in name");
}

#[test]
fn event_variables_only_where_the_event_is_handled() {
    has_error(
        &command("reply \"{{reaction.emoji}}\""),
        "only exists while handling `reaction` events",
    );
    ok(&bot("on \"reaction\" { react \"{{reaction.emoji}}\" }"));
}

#[test]
fn unknown_field_suggests_the_closest() {
    has_error(
        &command("reply \"{{sender.nme}}\""),
        "did you mean `sender.name`",
    );
}

#[test]
fn if_else_if_else_is_one_action() {
    let bot = ok(&command(
        "if \"a\" equals=\"b\" { stop }\nelse-if \"a\" equals=\"c\" { stop }\nelse { reply \"x\" }",
    ));
    let [
        Action::If {
            branches,
            otherwise,
        },
    ] = body(&bot)
    else {
        panic!("{:?}", body(&bot))
    };
    assert_eq!(branches.len(), 2);
    assert!(otherwise.is_some());
}

#[test]
fn else_needs_an_if_right_before() {
    has_error(
        &command("stop\nelse { stop }"),
        "`else` must come right after",
    );
    has_error(
        &command("if \"a\" equals=\"a\" { stop }\nstop\nelse-if \"a\" equals=\"b\" { stop }"),
        "`else-if` must come right after",
    );
}

#[test]
fn combinators_nest_and_carry_then() {
    let bot = ok(&bot(
        "store \"s\" { }\ncommands { command \"c\" {\n if all {\n  check \"1\" gte=1\n  any {\n   check stored=\"s\" key=\"{{sender.lid}}\"\n   check run \"./x.sh\"\n  }\n  then { reply \"ok\" }\n }\n} }",
    ));
    let [Action::If { branches, .. }] = body(&bot) else {
        panic!()
    };
    let Condition::All(all) = &branches[0].0 else {
        panic!("{:?}", branches[0].0)
    };
    assert!(matches!(&all[1], Condition::Any(any) if any.len() == 2));
}

#[test]
fn combinator_without_then_is_an_error() {
    has_error(
        &command("if any {\n check \"a\" equals=\"a\"\n}"),
        "needs a `then { }`",
    );
}

#[test]
fn matches_is_compiled_at_load() {
    has_error(
        &command("if \"a\" matches=\"(\" { stop }"),
        "invalid regular expression",
    );
    let bot = ok(&command(
        "if \"a\" matches=\"^sim$\" ignore-case=#true { stop }",
    ));
    let [Action::If { branches, .. }] = body(&bot) else {
        panic!()
    };
    let Condition::Compare {
        op: CompareOp::Matches(Some(re)),
        ..
    } = &branches[0].0
    else {
        panic!("{:?}", branches[0].0)
    };
    assert!(re.is_match("SIM"));
}

#[test]
fn templated_pattern_is_compiled_later() {
    let bot = ok(&command(
        "ask \"p\" into=\"p\"\nif \"a\" matches=\"{{p}}\" { stop }",
    ));
    let [_, Action::If { branches, .. }] = body(&bot) else {
        panic!()
    };
    assert!(matches!(
        &branches[0].0,
        Condition::Compare {
            op: CompareOp::Matches(None),
            ..
        }
    ));
}

#[test]
fn numeric_comparison_needs_numbers() {
    has_error(
        &command("if \"a\" gt=\"dez\" { stop }"),
        "`dez` is not a number",
    );
    ok(&command(
        "ask \"n\" into=\"n\"\nif \"{{n}}\" gt=10 { stop }",
    ));
}

#[test]
fn condition_shapes_are_explained() {
    has_error(&command("if \"a\" { stop }"), "a condition is");
    has_error(
        &command("if \"a\" equals=\"b\" key=\"k\" { stop }"),
        "goes with `stored",
    );
}

#[test]
fn run_as_a_condition() {
    let bot = ok(&command("if run \"./x.sh\" \"{{sender.lid}}\" { stop }"));
    let [Action::If { branches, .. }] = body(&bot) else {
        panic!()
    };
    assert!(matches!(&branches[0].0, Condition::Run(argv) if argv.len() == 2));
}

#[test]
fn stores_must_be_declared() {
    has_error(
        &bot(
            "store \"personagens\" { }\ncommands { command \"c\" { delete \"personagem\" key=\"x\" } }",
        ),
        "did you mean `personagens`",
    );
}

#[test]
fn store_can_be_declared_after_its_use() {
    ok(&bot(
        "commands { command \"c\" { delete \"s\" key=\"x\" } }\nstore \"s\" { index \"nome\" }",
    ));
}

#[test]
fn poll_needs_two_to_twelve_options() {
    has_error(
        &command("poll \"q\" into=\"v\" { option \"a\" }"),
        "from 2 to 12 options",
    );
    ok(&command(
        "poll \"q\" into=\"v\" { option \"a\"; option \"b\" }\nreply \"{{v}}\"",
    ));
}

#[test]
fn durations() {
    has_error(
        &command("ask \"q\" into=\"a\" timeout=\"15 minutes\""),
        "not a duration",
    );
    let bot = ok(&command("ask \"q\" into=\"a\" timeout=\"2h\""));
    let [Action::Ask { timeout, .. }] = body(&bot) else {
        panic!()
    };
    assert_eq!(*timeout, Some(Duration::from_hours(2)));
}

#[test]
fn while_has_a_limit() {
    let bot = ok(&command(
        "while \"a\" equals=\"b\" { stop }\nwhile \"a\" equals=\"b\" limit=3 { stop }",
    ));
    let [
        Action::While { limit: a, .. },
        Action::While { limit: b, .. },
    ] = body(&bot)
    else {
        panic!()
    };
    assert_eq!((*a, *b), (100, 3));
    has_error(
        &command("while \"a\" equals=\"b\" limit=0 { stop }"),
        "greater than 0",
    );
}

#[test]
fn for_over_a_list_or_literals() {
    let bot = ok(&bot(
        "store \"s\" { }\ncommands { command \"c\" {\n search \"s\" into=\"todos\"\n for each=\"p\" in=\"todos\" { reply \"{{p.nome}}\" }\n for each=\"x\" \"a\" \"b\" { reply \"{{x}}\" }\n} }",
    ));
    let [
        _,
        Action::For { source: a, .. },
        Action::For { source: b, .. },
    ] = body(&bot)
    else {
        panic!()
    };
    assert_eq!(*a, ForSource::Variable("todos".into()));
    assert!(matches!(b, ForSource::Literal(items) if items.len() == 2));
    has_error(
        &command("for each=\"p\" in=\"nada\" { stop }"),
        "`nada` is used before",
    );
}

#[test]
fn commands_and_aliases_are_unique() {
    has_error(
        &bot(
            "commands {\n command \"lista\" { stop }\n command \"todos\" alias=\"lista\" { stop }\n}",
        ),
        "command `lista` is already used",
    );
}

#[test]
fn forward_reads_its_settings() {
    let bot = ok(&bot(
        "events \"message\" \"reaction\"\nforward {\n run \"python3\" \"x.py\" \"{{sender.lid}}\" \"{{reaction.emoji}}\"\n timeout \"10s\"\n output \"json\"\n on-error reply=\"erro\"\n}",
    ));
    let Some(Handler::Forward(f)) = &bot.handler else {
        panic!()
    };
    assert_eq!(f.events.len(), 2);
    assert_eq!(f.script.argv.len(), 4);
    assert_eq!(f.script.timeout, Duration::from_secs(10));
    assert_eq!(f.script.output, Output::Json);
    assert!(matches!(f.on_error, Unknown::Reply(_)));
}

#[test]
fn forward_needs_run_and_events_need_forward() {
    has_error(&bot("forward { timeout \"1s\" }"), "needs `run");
    has_error(
        &bot("events \"message\"\non \"call\" { stop }"),
        "only applies to `forward`",
    );
}

#[test]
fn presence_and_its_handler_go_together() {
    has_error(&bot("on \"presence\" { stop }"), "needs `presence");
    has_error(
        &bot("presence { contact \"x\" }\non \"call\" { stop }"),
        "no `on \"presence\"`",
    );
    let bot = ok(&bot(
        "presence { contact \"x\"; contact \"x\" }\non \"presence\" { stop }",
    ));
    assert_eq!(bot.presence, ["x"]);
}

#[test]
fn memory_expiry() {
    let loaded = ok(&bot(
        "memory per-chat { expire-after \"15m\" reply=\"tchau {{sender.name}}\" }\non \"call\" { stop }",
    ));
    assert_eq!(loaded.memory.mode, MemoryMode::PerChat);
    assert_eq!(loaded.memory.expire.unwrap().after, Duration::from_mins(15));
    has_error(
        &bot("memory per-usr\non \"call\" { stop }"),
        "did you mean `per-user`",
    );
}

#[test]
fn errors_come_in_file_order() {
    let source = command("repy \"x\"\nreply \"{{nada}}\"");
    let errors = parse(&source).unwrap_err();
    assert_eq!(errors.len(), 2);
    assert!(errors[0].offset < errors[1].offset);
}

#[test]
fn sent_messages_can_be_named() {
    let loaded = ok(&command(
        "reply \"a\" name=\"menu\"\nsend \"b\" name=\"menu-2\"",
    ));
    let [Action::Reply { name: a, .. }, Action::Send { name: b, .. }] = body(&loaded) else {
        panic!("{:?}", body(&loaded))
    };
    assert_eq!((a.as_deref(), b.as_deref()), (Some("menu"), Some("menu-2")));
    has_error(&command("reply \"a\" name=\"um menu\""), "not a valid name");
}

#[test]
fn reaction_handlers_pick_their_messages() {
    use crate::contract::model::ReactionTarget;
    let loaded = ok(&bot(
        "on \"reaction\" message=\"menu\" { stop }\non \"reaction\" { stop }\non \"reaction\" scope=\"all\" { stop }",
    ));
    let targets: Vec<_> = loaded.on.iter().map(|h| h.target.clone()).collect();
    assert_eq!(
        targets,
        [
            ReactionTarget::Named("menu".into()),
            ReactionTarget::Own,
            ReactionTarget::All
        ]
    );
    has_error(
        &bot("on \"reaction\" { stop }\non \"reaction\" scope=\"bot\" { stop }"),
        "more than once for the same messages",
    );
    has_error(
        &bot("on \"call\" message=\"menu\" { stop }"),
        "only `on \"reaction\"`",
    );
    has_error(
        &bot("on \"reaction\" message=\"menu\" scope=\"all\" { stop }"),
        "does not go with `scope=`",
    );
    ok(&bot("on \"reaction\" { reply \"{{reaction.message}}\" }"));
}

#[test]
fn key_is_not_a_field_name() {
    has_error(
        &bot(
            "store \"s\" { }\ncommands { command \"c\" { save \"s\" key=\"k\" { field \"key\" \"x\" } } }",
        ),
        "`key` is the record's own key",
    );
}

#[test]
fn command_variables_only_inside_a_command() {
    ok(&command("reply \"{{command.name}} {{command.args}}\""));
    has_error(
        &bot("flow { reply \"{{command.args}}\" }"),
        "only exists inside a `command`",
    );
    has_error(
        &command("reply \"{{command.arg}}\""),
        "did you mean `command.args`",
    );
    has_error(&command("set \"command\" \"x\""), "built-in name");
}

#[test]
fn add_needs_a_number() {
    ok(&command("add \"pontos\" 1\nreply \"{{pontos}}\""));
    has_error(&command("add \"pontos\" \"um\""), "`um` is not a number");
}

#[test]
fn update_reads_like_save() {
    let source = bot(
        "store \"s\" { }\ncommands { command \"c\" { update \"s\" key=\"k\" { field \"feito\" \"sim\" } } }",
    );
    let loaded = ok(&source);
    assert!(matches!(body(&loaded), [Action::Update { fields, .. }] if fields.len() == 1));
    has_error(
        &bot("store \"s\" { }\ncommands { command \"c\" { update \"s\" key=\"k\" { } } }"),
        "`update` has no `field",
    );
}

#[test]
fn for_can_name_its_index() {
    ok(&command(
        "for each=\"x\" \"a\" \"b\" index=\"n\" { reply \"{{n}} {{x}}\" }",
    ));
    has_error(
        &command("for each=\"x\" \"a\" index=\"sender\" { stop }"),
        "built-in name",
    );
}

#[test]
fn search_where_lines() {
    let source = bot(
        "store \"s\" { }\ncommands { command \"c\" { search \"s\" into=\"r\" { where \"texto\" contains=\"x\" ignore-case=#true; where \"n\" gt=1 } } }",
    );
    let loaded = ok(&source);
    assert!(matches!(body(&loaded), [Action::Search { wheres, .. }] if wheres.len() == 2));
    let search = |line: &str| {
        bot(&format!(
            "store \"s\" {{ }}\ncommands {{ command \"c\" {{ search \"s\" into=\"r\" {{ {line} }} }} }}"
        ))
    };
    has_error(
        &search("where \"texto\" contains=\"a\" equals=\"b\""),
        "with one operator",
    );
    has_error(
        &search("where \"texto\" matches=\"(\""),
        "invalid regular expression",
    );
    has_error(
        &search("where \"n\" gt=\"muitos\""),
        "`muitos` is not a number",
    );
    has_error(&search("filtro \"x\""), "expected one of: where");
}

#[test]
fn map_tables() {
    ok(&command(
        "map \"n\" \"x\" ignore-case=#true { \"oito\" \"8\"; três \"3\"; else \"?\" }\nreply \"{{n}}\"",
    ));
    has_error(
        &command("map \"n\" \"x\" ignore-case=#true { \"Oito\" \"8\"; \"oito\" \"8\" }"),
        "the case `oito` appears more than once",
    );
    has_error(&command("map \"n\" \"x\" { }"), "`map` has no case");
    has_error(
        &command("map \"n\" \"x\" { \"oito\" }"),
        "expected `\"oito\" \"<result>\"`",
    );
}

#[test]
fn command_words_are_known_paths() {
    ok(&command("reply \"{{command.word.1}} {{command.after.2}}\""));
    has_error(
        &command("reply \"{{command.word.0}}\""),
        "`word.N` or `after.N`",
    );
    has_error(
        &command("reply \"{{command.palavra.1}}\""),
        "`word.N` or `after.N`",
    );
}

#[test]
fn map_when_lines() {
    ok(&command(
        "map \"n\" \"x\" { when matches=#\"^\\d+$\"# \"num\"; when contains=\"a\" \"a\"; else \"?\" }",
    ));
    has_error(
        &command("map \"n\" \"x\" { when contains=\"a\" equals=\"b\" \"y\" }"),
        "one operator",
    );
    has_error(
        &command("map \"n\" \"x\" { when matches=\"(\" \"y\" }"),
        "invalid regular expression",
    );
    has_error(&command("map \"n\" \"x\" { when \"y\" }"), "one operator");
}

#[test]
fn try_and_catch() {
    ok(&command(
        "try { stop }\ncatch { reply \"{{error.message}}\" }",
    ));
    ok(&command("try { stop }"));
    has_error(
        &command("stop\ncatch { stop }"),
        "`catch` must come right after a `try`",
    );
    has_error(
        &command("reply \"{{error.message}}\""),
        "`error` is used before",
    );
    has_error(&command("set \"error\" \"x\""), "built-in name");
}

#[test]
fn sticker_lines() {
    ok(&command("sticker"));
    ok(&command("sticker from=\"quoted\" name=\"fig\""));
    has_error(
        &command("sticker from=\"citada\""),
        "is not one of: message, quoted",
    );
    has_error(&command("sticker \"x\""), "sticker from=");
    has_error(
        &bot("on \"call\" { sticker }\ncommands { command \"c\" { stop } }"),
        "`sticker` acts on a message",
    );
}

#[test]
fn moderation_lines() {
    ok(&command(
        "delete-message\ndelete-message target=\"message\"\nremove-member\nremove-member \"{{message.quoted.sender}}\"",
    ));
    ok(&command(
        "if admin=\"{{sender.lid}}\" { stop }\nif not-admin=\"{{sender.lid}}\" { stop }",
    ));
    has_error(
        &command("delete-message target=\"outra\""),
        "is not one of: quoted, message",
    );
    has_error(
        &command("remove-member \"a\" \"b\""),
        "remove-member \"<who>\"",
    );
    has_error(
        &command("if admin=\"x\" equals=\"y\" { stop }"),
        "expected `admin=\"<who>\"` and nothing else",
    );
    has_error(
        &bot("on \"call\" { remove-member }\ncommands { command \"c\" { stop } }"),
        "`remove-member` acts on a message",
    );
    ok(&bot(
        "on \"call\" { remove-member \"{{call.from}}\" }\ncommands { command \"c\" { stop } }",
    ));
}
