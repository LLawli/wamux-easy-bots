//! Load errors. Each one points at the part of the bot file that caused it, so
//! a person without the contract memorized can find and fix it.

use std::fmt;

/// One problem found while loading a bot file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractError {
    /// Byte offset in the source where the problem starts.
    pub offset: usize,
    /// Length in bytes of the offending part (0 when it is a position).
    pub len: usize,
    pub message: String,
}

impl ContractError {
    pub fn new(offset: usize, len: usize, message: impl Into<String>) -> Self {
        Self {
            offset,
            len,
            message: message.into(),
        }
    }

    /// 1-based line and column (in characters) of the error in `source`.
    pub fn line_col(&self, source: &str) -> (usize, usize) {
        let before = &source[..self.offset.min(source.len())];
        let line = before.matches('\n').count() + 1;
        let line_start = before.rfind('\n').map_or(0, |i| i + 1);
        let col = before[line_start..].chars().count() + 1;
        (line, col)
    }

    /// `path:line:col: message`, the format editors and terminals link.
    pub fn render(&self, path: &str, source: &str) -> String {
        let (line, col) = self.line_col(source);
        format!("{path}:{line}:{col}: {}", self.message)
    }
}

impl fmt::Display for ContractError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ContractError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_col_counts_characters_not_bytes() {
        let source = "a\nçã x";
        let err = ContractError::new(source.find('x').unwrap(), 1, "bad");
        assert_eq!(err.line_col(source), (2, 4));
        assert_eq!(err.render("bot.kdl", source), "bot.kdl:2:4: bad");
    }

    #[test]
    fn line_col_at_start() {
        assert_eq!(ContractError::new(0, 0, "x").line_col("abc"), (1, 1));
    }
}
