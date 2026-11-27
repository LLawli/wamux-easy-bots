//! What a flow variable holds, and how a `{{path}}` reads it.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// A stored record: field name to value.
pub type Record = BTreeMap<String, String>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Value {
    Text(String),
    List(Vec<Value>),
    Record(Record),
}

impl Value {
    pub fn text(s: impl Into<String>) -> Self {
        Self::Text(s.into())
    }

    /// The value as it appears inside a message.
    pub fn render(&self) -> String {
        match self {
            Self::Text(s) => s.clone(),
            Self::List(items) => items
                .iter()
                .map(Self::render)
                .collect::<Vec<_>>()
                .join(", "),
            Self::Record(fields) => fields
                .iter()
                .map(|(k, v)| format!("{k}: {v}"))
                .collect::<Vec<_>>()
                .join(", "),
        }
    }

    /// `x.count`, `x.0`, `x.nome`: the part of the value a path names.
    pub fn get(&self, fields: &[String]) -> Option<Self> {
        let Some((first, rest)) = fields.split_first() else {
            return Some(self.clone());
        };
        match self {
            Self::List(items) if first == "count" => Self::Text(items.len().to_string()).get(rest),
            Self::List(items) => items.get(first.parse::<usize>().ok()?)?.get(rest),
            // A record's field names have no dots, except the built-in
            // `command.word.N`, so the rest of the path is one field name.
            Self::Record(record) => record.get(&fields.join(".")).cloned().map(Self::Text),
            Self::Text(_) => None,
        }
    }

    /// The items a `for` walks: a list's items, or a text on its own.
    pub fn items(&self) -> Vec<Self> {
        match self {
            Self::List(items) => items.clone(),
            other => vec![other.clone()],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(pairs: &[(&str, &str)]) -> Value {
        Value::Record(
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        )
    }

    fn path(s: &str) -> Vec<String> {
        s.split('.').map(str::to_owned).collect()
    }

    #[test]
    fn reads_counts_items_and_fields() {
        let list = Value::List(vec![
            record(&[("nome", "Aragorn")]),
            record(&[("nome", "Gandalf")]),
        ]);
        assert_eq!(list.get(&path("count")), Some(Value::text("2")));
        assert_eq!(list.get(&path("1.nome")), Some(Value::text("Gandalf")));
        assert_eq!(list.get(&path("5.nome")), None);
        assert_eq!(Value::text("x").get(&path("nome")), None);
        assert_eq!(Value::text("x").get(&[]), Some(Value::text("x")));
    }

    #[test]
    fn renders_for_a_message() {
        assert_eq!(
            Value::List(vec![Value::text("a"), Value::text("b")]).render(),
            "a, b"
        );
        assert_eq!(record(&[("a", "1"), ("b", "2")]).render(), "a: 1, b: 2");
    }
}
