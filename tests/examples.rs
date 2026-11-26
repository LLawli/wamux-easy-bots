//! The example bots are the contract's acceptance tests: they must always load.

use wamux_easy_bots::contract::model::{Action, EventKind, Handler, MemoryMode, Output, Trigger};
use wamux_easy_bots::contract::{Bot, parse};

fn load(path: &str) -> Bot {
    let full = format!("{}/{path}", env!("CARGO_MANIFEST_DIR"));
    let source = std::fs::read_to_string(&full).unwrap();
    parse(&source).unwrap_or_else(|errors| {
        let shown: Vec<String> = errors.iter().map(|e| e.render(path, &source)).collect();
        panic!("{path} does not load:\n{}", shown.join("\n"))
    })
}

#[test]
fn flow_in_the_bot() {
    let bot = load("examples/cadastro-rpg/bot.kdl");
    assert_eq!(bot.name, "cadastro-rpg");
    assert_eq!(bot.memory.mode, MemoryMode::PerUser);
    assert!(bot.memory.expire.is_some());
    assert_eq!(bot.listen.rules.len(), 2);
    assert_eq!(bot.listen.rules[0].trigger, Trigger::MentionOrReply);
    assert_eq!(bot.stores[0].indexes, ["nome"]);
    assert_eq!(bot.on[0].event, EventKind::Call);

    let Some(Handler::Commands(commands)) = &bot.handler else {
        panic!("expected commands")
    };
    let names: Vec<&str> = commands.commands.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["cadastro", "lista", "sair"]);
    let cadastro = &commands.commands[0].body;
    assert!(
        cadastro
            .iter()
            .any(|a| matches!(a, Action::Poll { options, .. } if options.len() == 3))
    );
    assert!(
        cadastro
            .iter()
            .any(|a| matches!(a, Action::While { limit: 5, .. }))
    );
    assert!(
        matches!(cadastro.last(), Some(Action::If { branches, otherwise: Some(_) }) if branches.len() == 2)
    );
}

#[test]
fn flow_in_the_script() {
    let bot = load("examples/cadastro-script/bot.kdl");
    let Some(Handler::Forward(forward)) = &bot.handler else {
        panic!("expected forward")
    };
    assert_eq!(forward.events, [EventKind::Message]);
    assert_eq!(forward.script.argv.len(), 4);
    assert_eq!(forward.script.output, Output::Json);
}
