//! A script's stdout as messages (docs/contract.md, "Output").

use serde::Deserialize;

use super::effects::{OutBody, Outgoing};

const MAX_POLL_OPTIONS: usize = 12;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    #[serde(default = "ordered_by_default")]
    ordered: bool,
    actions: Vec<Action>,
}

fn ordered_by_default() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Action {
    text: Option<String>,
    react: Option<String>,
    poll: Option<Poll>,
    #[serde(default)]
    reply: bool,
    to: Option<String>,
    /// Names the sent message, for `on "reaction" message="<name>"`.
    name: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Poll {
    question: String,
    options: Vec<String>,
    #[serde(default)]
    multiple: bool,
}

/// `output "text"`: the trimmed stdout as one reply, or nothing when empty.
pub fn text(stdout: &str) -> Vec<Outgoing> {
    let text = stdout.trim();
    if text.is_empty() {
        Vec::new()
    } else {
        vec![Outgoing::text(text.to_owned(), true)]
    }
}

/// `output "json"`: `{"ordered": bool, "actions": [...]}`. Anything else is
/// an error; the bot never guesses what a script meant.
pub fn json(stdout: &str) -> Result<Vec<Outgoing>, String> {
    let doc: Document = serde_json::from_str(stdout)
        .map_err(|e| format!("the script's output is not the expected JSON: {e}"))?;
    doc.actions
        .into_iter()
        .enumerate()
        .map(|(i, a)| action(a, doc.ordered).map_err(|e| format!("action {}: {e}", i + 1)))
        .collect()
}

fn action(a: Action, ordered: bool) -> Result<Outgoing, String> {
    let body = match (a.text, a.react, a.poll) {
        (Some(text), None, None) => OutBody::Text(text),
        (None, Some(emoji), None) => {
            if a.to.is_some() {
                return Err(
                    "a reaction goes to the message that started the run; it takes no `to`".into(),
                );
            }
            OutBody::React(emoji)
        }
        (None, None, Some(poll)) => {
            if !(2..=MAX_POLL_OPTIONS).contains(&poll.options.len()) {
                return Err(format!("a poll has from 2 to {MAX_POLL_OPTIONS} options"));
            }
            OutBody::Poll {
                question: poll.question,
                options: poll.options,
                multiple: poll.multiple,
            }
        }
        _ => return Err("each action has exactly one of `text`, `poll` or `react`".into()),
    };
    Ok(Outgoing {
        body,
        quote: a.reply,
        to: a.to,
        ordered,
        name: a.name,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_output_is_one_reply_or_nothing() {
        assert_eq!(text("  oi\n"), vec![Outgoing::text("oi".into(), true)]);
        assert_eq!(text(" \n"), vec![]);
    }

    #[test]
    fn json_output_in_order() {
        let out = json(
            r#"{"actions": [
                {"text": "Salvo.", "reply": true},
                {"poll": {"question": "Classe?", "options": ["A", "B"]}, "to": "g@g.us"},
                {"react": "👍"}
            ]}"#,
        )
        .unwrap();
        assert_eq!(out.len(), 3);
        assert!(out.iter().all(|o| o.ordered));
        assert!(out[0].quote);
        assert_eq!(out[1].to.as_deref(), Some("g@g.us"));
        assert_eq!(out[2].body, OutBody::React("👍".into()));

        let named = json(r#"{"actions": [{"text": "menu", "name": "menu"}]}"#).unwrap();
        assert_eq!(named[0].name.as_deref(), Some("menu"));
    }

    #[test]
    fn ordered_false_applies_to_every_action() {
        let out = json(r#"{"ordered": false, "actions": [{"text": "a"}, {"text": "b"}]}"#).unwrap();
        assert!(out.iter().all(|o| !o.ordered && !o.quote));
    }

    #[test]
    fn json_output_is_strict() {
        let err = |s: &str| json(s).unwrap_err();
        assert!(err("oi").contains("not the expected JSON"));
        assert!(err(r#"{"actions": [{"text": "a", "react": "x"}]}"#).contains("exactly one"));
        assert!(err(r#"{"actions": [{"txt": "a"}]}"#).contains("not the expected JSON"));
        assert!(err(r#"{"actions": [{"react": "x", "to": "g@g.us"}]}"#).contains("takes no `to`"));
        assert!(
            err(r#"{"actions": [{"poll": {"question": "q", "options": ["a"]}}]}"#)
                .contains("2 to 12")
        );
        assert_eq!(json(r#"{"actions": []}"#).unwrap(), vec![]);
    }
}
