//! Strings with `{{path}}` placeholders, filled in when an action runs.

/// A string split into literal text and placeholders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template {
    parts: Vec<Part>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    Text(String),
    Path(Path),
}

/// A dotted path such as `sender.lid` or `p.nome`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Path {
    pub segments: Vec<String>,
}

impl Path {
    pub fn root(&self) -> &str {
        &self.segments[0]
    }
}

impl std::fmt::Display for Path {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.segments.join("."))
    }
}

/// Where a template stopped making sense, relative to the start of the string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateError {
    pub offset: usize,
    pub message: String,
}

const OPEN: &str = "{{";
const CLOSE: &str = "}}";

impl Template {
    pub fn parse(source: &str) -> Result<Self, TemplateError> {
        let mut parts = Vec::new();
        let mut text = String::new();
        let mut rest = source;
        while let Some(start) = rest.find(OPEN) {
            text.push_str(&rest[..start]);
            let at = source.len() - rest.len() + start;
            let inner_and_after = &rest[start + OPEN.len()..];
            let (inner, after) =
                split_placeholder(inner_and_after).ok_or_else(|| TemplateError {
                    offset: at,
                    message: format!("`{OPEN}` is never closed with `{CLOSE}`"),
                })?;
            match placeholder(inner.trim()) {
                Ok(Placeholder::Literal(lit)) => text.push_str(lit),
                Ok(Placeholder::Path(path)) => {
                    if !text.is_empty() {
                        parts.push(Part::Text(std::mem::take(&mut text)));
                    }
                    parts.push(Part::Path(path));
                }
                Err(message) => {
                    return Err(TemplateError {
                        offset: at,
                        message,
                    });
                }
            }
            rest = after;
        }
        text.push_str(rest);
        if !text.is_empty() {
            parts.push(Part::Text(text));
        }
        Ok(Self { parts })
    }

    /// A template with no placeholders.
    pub fn literal(text: impl Into<String>) -> Self {
        let text = text.into();
        let parts = if text.is_empty() {
            Vec::new()
        } else {
            vec![Part::Text(text)]
        };
        Self { parts }
    }

    pub fn parts(&self) -> &[Part] {
        &self.parts
    }

    pub fn paths(&self) -> impl Iterator<Item = &Path> {
        self.parts.iter().filter_map(|p| match p {
            Part::Path(path) => Some(path),
            Part::Text(_) => None,
        })
    }

    /// The text, when the template has no placeholders.
    pub fn as_literal(&self) -> Option<String> {
        self.parts
            .iter()
            .map(|p| match p {
                Part::Text(t) => Some(t.as_str()),
                Part::Path(_) => None,
            })
            .collect()
    }
}

/// Splits `inner}}after`, skipping a `}}` inside a quoted literal.
fn split_placeholder(s: &str) -> Option<(&str, &str)> {
    let trimmed = s.trim_start();
    let close = if let Some(quoted) = trimmed.strip_prefix('"') {
        let lead = s.len() - trimmed.len() + 1;
        let end_quote = lead + quoted.find('"')? + 1;
        end_quote + s[end_quote..].find(CLOSE)?
    } else {
        s.find(CLOSE)?
    };
    Some((&s[..close], &s[close + CLOSE.len()..]))
}

enum Placeholder<'a> {
    Literal(&'a str),
    Path(Path),
}

fn placeholder(inner: &str) -> Result<Placeholder<'_>, String> {
    if let Some(quoted) = inner.strip_prefix('"') {
        return quoted
            .strip_suffix('"')
            .map(Placeholder::Literal)
            .ok_or_else(|| format!("`{{{{{inner}}}}}`: the quoted text is not closed"));
    }
    if inner.is_empty() {
        return Err(format!(
            "`{OPEN}{CLOSE}` is empty: put a name inside, like `{OPEN}sender.name{CLOSE}`"
        ));
    }
    let segments: Vec<String> = inner.split('.').map(str::to_owned).collect();
    if let Some(bad) = segments.iter().find(|s| !is_segment(s)) {
        let shown = if bad.is_empty() { "(empty)" } else { bad };
        return Err(format!(
            "`{OPEN}{inner}{CLOSE}`: `{shown}` is not a valid name (letters, digits, `_` and `-`)"
        ));
    }
    Ok(Placeholder::Path(Path { segments }))
}

fn is_segment(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(s: &str) -> Part {
        Part::Path(Path {
            segments: s.split('.').map(str::to_owned).collect(),
        })
    }

    #[test]
    fn splits_text_and_paths() {
        let t = Template::parse("Oi {{sender.name}}, classe {{ classe }}!").unwrap();
        assert_eq!(
            t.parts(),
            [
                Part::Text("Oi ".into()),
                path("sender.name"),
                Part::Text(", classe ".into()),
                path("classe"),
                Part::Text("!".into()),
            ]
        );
    }

    #[test]
    fn plain_text_is_literal() {
        let t = Template::parse("sem nada").unwrap();
        assert_eq!(t.as_literal().as_deref(), Some("sem nada"));
        assert_eq!(
            Template::parse("").unwrap().as_literal().as_deref(),
            Some("")
        );
    }

    #[test]
    fn quoted_placeholder_writes_braces() {
        let t = Template::parse(r#"use {{"{{"}}nome{{"}}"}}"#).unwrap();
        assert_eq!(t.as_literal().as_deref(), Some("use {{nome}}"));
    }

    #[test]
    fn unclosed_placeholder_points_at_it() {
        let err = Template::parse("abc {{nome").unwrap_err();
        assert_eq!(err.offset, 4);
        assert!(err.message.contains("never closed"), "{}", err.message);
    }

    #[test]
    fn rejects_empty_and_bad_names() {
        assert!(
            Template::parse("{{}}")
                .unwrap_err()
                .message
                .contains("empty")
        );
        assert!(
            Template::parse("{{a..b}}")
                .unwrap_err()
                .message
                .contains("(empty)")
        );
        assert!(
            Template::parse("{{a b}}")
                .unwrap_err()
                .message
                .contains("`a b`")
        );
    }

    #[test]
    fn closing_braces_alone_are_text() {
        let t = Template::parse("a }} b").unwrap();
        assert_eq!(t.as_literal().as_deref(), Some("a }} b"));
    }
}
