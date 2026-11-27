use super::{Store, StoreError};
use crate::contract::parse;
use crate::flow::Record;

fn record(pairs: &[(&str, &str)]) -> Record {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

fn filter(field: &str, value: &str) -> Vec<(String, String)> {
    vec![(field.to_owned(), value.to_owned())]
}

#[test]
fn put_get_replace_and_delete() {
    let store = Store::open_in_memory().unwrap();
    assert_eq!(store.get("rpg", "p", "111@lid").unwrap(), None);
    store
        .put("rpg", "p", "111@lid", &record(&[("nome", "Aragorn")]))
        .unwrap();
    store
        .put("rpg", "p", "111@lid", &record(&[("nome", "Strider")]))
        .unwrap();
    assert_eq!(
        store.get("rpg", "p", "111@lid").unwrap(),
        Some(record(&[("nome", "Strider")]))
    );
    store.delete("rpg", "p", "111@lid").unwrap();
    assert_eq!(store.get("rpg", "p", "111@lid").unwrap(), None);
}

#[test]
fn bots_and_stores_do_not_see_each_other() {
    let store = Store::open_in_memory().unwrap();
    store.put("a", "s", "k", &record(&[("x", "1")])).unwrap();
    assert_eq!(store.get("b", "s", "k").unwrap(), None);
    assert_eq!(store.get("a", "t", "k").unwrap(), None);
    assert_eq!(store.search("b", "s", &[]).unwrap(), []);
}

#[test]
fn search_by_fields_in_first_saved_order() {
    let store = Store::open_in_memory().unwrap();
    store
        .put(
            "rpg",
            "p",
            "3",
            &record(&[("nome", "C"), ("classe", "mago")]),
        )
        .unwrap();
    store
        .put(
            "rpg",
            "p",
            "1",
            &record(&[("nome", "A"), ("classe", "ladino")]),
        )
        .unwrap();
    store
        .put(
            "rpg",
            "p",
            "2",
            &record(&[("nome", "B"), ("classe", "mago")]),
        )
        .unwrap();
    // Replacing keeps the record's place.
    store
        .put(
            "rpg",
            "p",
            "3",
            &record(&[("nome", "C2"), ("classe", "mago")]),
        )
        .unwrap();

    let names = |found: Vec<(String, Record)>| {
        found
            .iter()
            .map(|(_, r)| r["nome"].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names(store.search("rpg", "p", &[]).unwrap()),
        ["C2", "A", "B"]
    );
    assert_eq!(
        names(store.search("rpg", "p", &filter("classe", "mago")).unwrap()),
        ["C2", "B"]
    );
    let both = [filter("classe", "mago"), filter("nome", "B")].concat();
    assert_eq!(names(store.search("rpg", "p", &both).unwrap()), ["B"]);
    assert_eq!(store.search("rpg", "p", &filter("nada", "x")).unwrap(), []);
}

#[test]
fn a_field_with_a_dash_is_searchable_and_indexed() {
    let bot = parse(
        "bot \"rpg\" { account \"a\"; listen { dm }; store \"p\" { index \"nome-real\" }; on \"call\" { stop } }",
    )
    .unwrap();
    let store = Store::open_in_memory().unwrap();
    store.prepare(&bot).unwrap();
    store.prepare(&bot).unwrap();
    store
        .put("rpg", "p", "1", &record(&[("nome-real", "Ana")]))
        .unwrap();
    assert_eq!(
        store
            .search("rpg", "p", &filter("nome-real", "Ana"))
            .unwrap()
            .len(),
        1
    );

    let plan: String = store
        .conn()
        .query_row(
            "EXPLAIN QUERY PLAN SELECT data FROM records WHERE bot = 'rpg' AND store = 'p'
             AND json_extract(data, '$.\"nome-real\"') = 'Ana'",
            [],
            |r| r.get(3),
        )
        .unwrap();
    assert!(plan.contains("ix:rpg:p:nome-real"), "{plan}");
}

#[test]
fn positions_save_load_and_expire() {
    let store = Store::open_in_memory().unwrap();
    store
        .save_position("rpg", "g@g.us/111@lid", "{\"a\":1}", 1_000)
        .unwrap();
    store
        .save_position("rpg", "g@g.us/222@lid", "{\"b\":2}", 5_000)
        .unwrap();
    store
        .save_position("rpg", "g@g.us/111@lid", "{\"a\":2}", 2_000)
        .unwrap();
    assert_eq!(
        store
            .load_position("rpg", "g@g.us/111@lid")
            .unwrap()
            .as_deref(),
        Some("{\"a\":2}")
    );
    let old = store.positions_older_than("rpg", 3_000).unwrap();
    assert_eq!(old.len(), 1);
    assert_eq!(old[0].position, "g@g.us/111@lid");
    assert!(
        !store
            .drop_position_saved_at("rpg", "g@g.us/111@lid", 1_000)
            .unwrap()
    );
    assert!(
        store
            .drop_position_saved_at("rpg", "g@g.us/111@lid", 2_000)
            .unwrap()
    );
    store.drop_position("rpg", "g@g.us/111@lid").unwrap();
    assert_eq!(store.load_position("rpg", "g@g.us/111@lid").unwrap(), None);
}

#[test]
fn sends_are_remembered_with_their_name_until_forgotten() {
    let store = Store::open_in_memory().unwrap();
    store.save_sent("M1", "rpg", Some("menu"), 1_000).unwrap();
    store.save_sent("M2", "rpg", None, 5_000).unwrap();
    assert_eq!(
        store.sent_by("M1").unwrap(),
        Some(("rpg".to_owned(), Some("menu".to_owned())))
    );
    assert_eq!(store.sent_by("M2").unwrap(), Some(("rpg".to_owned(), None)));
    assert_eq!(store.forget_sent(2_000).unwrap(), 1);
    assert_eq!(store.sent_by("M1").unwrap(), None);
}

#[test]
fn polls_are_kept_with_their_secret() {
    let store = Store::open_in_memory().unwrap();
    let poll = super::SavedPoll {
        id: "P1".into(),
        bot: "rpg".into(),
        account: "acc-1".into(),
        chat: "g@g.us".into(),
        secret: vec![7; 32],
        options: vec!["Mago".into(), "Ladino".into()],
        multiple: false,
    };
    store.save_poll(&poll, 1_000).unwrap();
    assert_eq!(store.poll("P1").unwrap(), Some(poll));
    assert_eq!(store.poll("P2").unwrap(), None);
}

#[test]
fn data_survives_reopening_the_file() {
    let path = std::env::temp_dir().join(format!(
        "wamux-easy-bots-store-{}.sqlite",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    {
        let store = Store::open(&path).unwrap();
        store
            .put("rpg", "p", "1", &record(&[("nome", "A")]))
            .unwrap();
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(
        store.get("rpg", "p", "1").unwrap(),
        Some(record(&[("nome", "A")]))
    );
    drop(store);
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

#[test]
fn a_database_from_a_newer_version_is_refused() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.pragma_update(None, "user_version", 99).unwrap();
    let Err(err) = Store::setup(conn) else {
        panic!("opened a newer database")
    };
    assert!(matches!(err, StoreError::Newer { found: 99, .. }), "{err}");
}

#[test]
fn an_older_database_is_brought_up_to_date() {
    // A version-1 database: stores and positions only.
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch(super::MIGRATIONS[0]).unwrap();
    conn.pragma_update(None, "user_version", 1).unwrap();
    conn.execute(
        "INSERT INTO records (bot, store, key, data) VALUES ('rpg', 'p', '1', '{\"nome\":\"A\"}')",
        [],
    )
    .unwrap();
    let store = Store::setup(conn).unwrap();
    assert_eq!(
        store.get("rpg", "p", "1").unwrap(),
        Some(record(&[("nome", "A")]))
    );
    store.save_sent("M1", "rpg", None, 1).unwrap();
    let version: i32 = store
        .conn()
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(version, super::schema_version());
}

#[test]
fn a_database_from_an_unreleased_build_keeps_its_tables() {
    // Version 1 that already holds `polls` (written before migrations).
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch(super::MIGRATIONS[0]).unwrap();
    conn.execute_batch(super::MIGRATIONS[1]).unwrap();
    conn.pragma_update(None, "user_version", 1).unwrap();
    let store = Store::setup(conn).unwrap();
    assert_eq!(store.poll("nada").unwrap(), None);
    assert_eq!(store.sent_by("nada").unwrap(), None);
}

#[test]
fn search_gives_each_key_and_filters_by_it() {
    let store = Store::open_in_memory().unwrap();
    store
        .put("b", "t", "K1", &record(&[("texto", "leite")]))
        .unwrap();
    store
        .put("b", "t", "K2", &record(&[("texto", "pão")]))
        .unwrap();
    let all = store.search("b", "t", &[]).unwrap();
    assert_eq!(all[0].0, "K1");
    let one = store.search("b", "t", &filter("key", "K2")).unwrap();
    assert_eq!(one, [("K2".to_owned(), record(&[("texto", "pão")]))]);
}

#[test]
fn update_changes_some_fields_and_keeps_the_rest() {
    let store = Store::open_in_memory().unwrap();
    store
        .put(
            "b",
            "t",
            "K1",
            &record(&[("texto", "leite"), ("feito", "nao")]),
        )
        .unwrap();
    assert!(
        store
            .update("b", "t", "K1", &record(&[("feito", "sim")]))
            .unwrap()
    );
    assert_eq!(
        store.get("b", "t", "K1").unwrap(),
        Some(record(&[("texto", "leite"), ("feito", "sim")]))
    );
    assert!(
        !store
            .update("b", "t", "NADA", &record(&[("feito", "sim")]))
            .unwrap()
    );
    assert_eq!(store.get("b", "t", "NADA").unwrap(), None);
}
