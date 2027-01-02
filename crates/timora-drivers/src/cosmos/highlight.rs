//! Colours for the query language of Azure Cosmos DB. See
//! `docs/decisions/0009-highlighting.md`.

use std::ops::Range;

use timora_core::{Highlighter, LineState, TokenKind};

use crate::sql::{self, Part, Token};

pub(super) struct CosmosSql;

/// The only thing that goes on in the next line.
const IN_COMMENT: LineState = LineState(1);

impl Highlighter for CosmosSql {
    fn after_line(&self, line: &str, start: LineState) -> LineState {
        scan(line, start, |_, _| {})
    }

    fn tokens(&self, line: &str, start: LineState, found: &mut dyn FnMut(Range<usize>, TokenKind)) {
        scan(line, start, |range, kind| {
            if let Some(kind) = kind {
                found(range, kind);
            }
        });
    }
}

fn scan(
    line: &str,
    start: LineState,
    mut found: impl FnMut(Range<usize>, Option<TokenKind>),
) -> LineState {
    let bytes = line.as_bytes();
    let comment_end = |from: usize| line[from..].find("*/").map(|length| from + length + 2);
    let mut at = 0;
    if start == IN_COMMENT {
        let end = comment_end(0);
        found(0..end.unwrap_or(line.len()), Some(TokenKind::Comment));
        match end {
            Some(end) => at = end,
            None => return IN_COMMENT,
        }
    }
    let mut after_dot = false;
    while let Some(first) = line[at..].chars().next() {
        let from = at;
        let is_name = |character: char| character.is_alphanumeric() || character == '_';
        let length_while = |fits: &dyn Fn(char) -> bool| {
            let rest = &line[from + first.len_utf8()..];
            first.len_utf8() + rest.find(|next| !fits(next)).unwrap_or(rest.len())
        };
        let kind = if line[at..].starts_with("--") {
            at = line.len();
            Some(TokenKind::Comment)
        } else if line[at..].starts_with("/*") {
            let end = comment_end(at + 2);
            at = end.unwrap_or(line.len());
            found(from..at, Some(TokenKind::Comment));
            if end.is_none() {
                return IN_COMMENT;
            }
            continue;
        } else if matches!(first, '\'' | '"') {
            at += 1;
            while at < bytes.len() && bytes[at] != first as u8 {
                at += if bytes[at] == b'\\' { 2 } else { 1 };
            }
            // The quote at the end is one byte, and a skipped letter can have more.
            at = line.ceil_char_boundary((at + 1).min(line.len()));
            Some(TokenKind::Text)
        } else if first.is_ascii_digit() {
            at += length_while(&|next| is_name(next) || next == '.');
            Some(TokenKind::Number)
        } else if is_name(first) || first == '@' {
            at += length_while(&is_name);
            let text = &line[from..at];
            let opens_bracket = line[at..].trim_start().starts_with('(');
            match first {
                '@' => Some(TokenKind::Variable),
                // `c.value` is a name.
                _ if after_dot => None,
                _ if is_keyword(text) => Some(TokenKind::Keyword),
                _ if opens_bracket => Some(TokenKind::Function),
                _ => None,
            }
        } else {
            at += first.len_utf8();
            None
        };
        if !first.is_whitespace() {
            after_dot = first == '.';
        }
        if !first.is_whitespace() {
            found(from..at, kind);
        }
    }
    LineState::default()
}

/// The query for [`crate::sql`].
pub(super) fn tokens(query: &str) -> Vec<Token<'_>> {
    let mut tokens = Vec::new();
    let mut state = LineState::default();
    let mut start = 0;
    for line in query.split_inclusive('\n') {
        // The line belongs to the comment that goes on behind it.
        let text = line.trim_end_matches(['\r', '\n']);
        let goes_on = scan(text, state, |_, _| {}) == IN_COMMENT;
        let text = if goes_on { line } else { text };
        let mut in_comment = state == IN_COMMENT;
        state = scan(text, state, |range, kind| {
            if std::mem::take(&mut in_comment) {
                sql::extend(&mut tokens, query, start + range.end);
                return;
            }
            let first = text[range.clone()].chars().next().unwrap_or_default();
            let part = match kind {
                Some(TokenKind::Text) => Part::Text,
                Some(TokenKind::Comment) => Part::Comment,
                Some(TokenKind::Number | TokenKind::Variable) => Part::Value,
                _ if first.is_alphanumeric() || first == '_' => Part::Word,
                _ => Part::Sign,
            };
            tokens.push(Token {
                part,
                text: &text[range.clone()],
                range: start + range.start..start + range.end,
            });
        });
        start += line.len();
    }
    tokens
}

fn is_keyword(text: &str) -> bool {
    let upper = text.to_ascii_uppercase();
    KEYWORDS.binary_search(&upper.as_str()).is_ok()
}

/// Sorted.
#[rustfmt::skip]
const KEYWORDS: &[&str] = &[
    "AND", "ARRAY", "AS", "ASC", "BETWEEN", "BY", "DESC", "DISTINCT", "ESCAPE", "EXISTS",
    "FALSE", "FROM", "GROUP", "HAVING", "IN", "INFINITY", "JOIN", "LIKE", "LIMIT", "NAN", "NOT",
    "NULL", "OFFSET", "OR", "ORDER", "RANK", "SELECT", "TOP", "TRUE", "UNDEFINED", "VALUE",
    "WHERE",
];

#[cfg(test)]
mod tests {
    use super::*;

    fn colours(query: &str) -> Vec<String> {
        let mut state = LineState::default();
        let mut parts = Vec::new();
        for line in query.lines() {
            CosmosSql.tokens(line, state, &mut |range, kind| {
                parts.push(format!("{kind:?}:{}", &line[range]));
            });
            state = CosmosSql.after_line(line, state);
        }
        parts
    }

    #[test]
    fn the_keywords_are_sorted() {
        assert!(KEYWORDS.is_sorted());
    }

    #[test]
    fn colours_a_query() {
        assert_eq!(
            colours("select VALUE c.value FROM c /* a\nb */ WHERE CONTAINS(c.ö, 'it\\'s') -- x"),
            [
                "Keyword:select",
                "Keyword:VALUE",
                "Keyword:FROM",
                "Comment:/* a",
                "Comment:b */",
                "Keyword:WHERE",
                "Function:CONTAINS",
                "Text:'it\\'s'",
                "Comment:-- x",
            ]
        );
        assert_eq!(
            colours("c.a = @a AND c[\"b\"] > 1.5e3"),
            ["Variable:@a", "Keyword:AND", "Text:\"b\"", "Number:1.5e3"]
        );
    }

    #[test]
    fn anything_unfinished_is_no_problem() {
        for text in [
            "'",
            "'\\",
            "'\\ö",
            "\"ö",
            "/*",
            "/*/",
            "-",
            "é",
            "1.",
            "@",
            "🙂'🙂",
        ] {
            colours(text);
        }
    }
}
