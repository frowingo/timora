//! Lays out the statements that read and change rows.
//!
//! It moves parts and changes the case of a few keywords, and nothing else. Every
//! other statement and all that is between statements stays as it is.

use std::{fmt::Write as _, ops::Range};

use super::{Dialect, Inside, Part, STATEMENTS, Token, begins_change, end_of_routine};

/// How long a clause may be to stay in one line.
const WIDTH: usize = 80;
const INDENT: usize = 4;
/// Deeper queries stay as they are. Nobody writes them by hand.
const DEEPEST: usize = 40;

/// Words that are keywords in every dialect, so that none can be a name without quotes.
const CAPITALS: &[&str] = &[
    "ALL",
    "AND",
    "AS",
    "ASC",
    "BETWEEN",
    "BY",
    "CASE",
    "CROSS",
    "DELETE",
    "DESC",
    "DISTINCT",
    "ELSE",
    "END",
    "EXCEPT",
    "EXISTS",
    "FROM",
    "GROUP",
    "HAVING",
    "IN",
    "INNER",
    "INSERT",
    "INTERSECT",
    "INTO",
    "IS",
    "JOIN",
    "LEFT",
    "LIKE",
    "LIMIT",
    "NOT",
    "NULL",
    "ON",
    "OR",
    "ORDER",
    "OUTER",
    "RIGHT",
    "SELECT",
    "SET",
    "THEN",
    "UNION",
    "UPDATE",
    "VALUES",
    "WHEN",
    "WHERE",
    "WITH",
];

/// Keywords with a space before a bracket. After any other word it could be the name of a
/// function, where MySQL does not allow one.
const SPACED: &[&str] = &[
    "ALL",
    "AND",
    "AS",
    "BY",
    "ELSE",
    "EXCEPT",
    "EXISTS",
    "FROM",
    "HAVING",
    "IN",
    "INTERSECT",
    "JOIN",
    "NOT",
    "ON",
    "OR",
    "SELECT",
    "THEN",
    "UNION",
    "VALUES",
    "WHEN",
    "WHERE",
];

/// The new text, or the same one if there is nothing to do.
pub(crate) fn format<'a>(
    script: &'a str,
    dialect: Dialect,
    tokens: impl for<'b> Fn(&'b str) -> Vec<Token<'b>>,
) -> String {
    let before = tokens(script);
    // The layout must not change what the server reads.
    lay_out(script, dialect, &before)
        .filter(|text| same(&before, &tokens(text)))
        .unwrap_or_else(|| script.to_owned())
}

fn lay_out(script: &str, dialect: Dialect, before: &[Token]) -> Option<String> {
    let mut text = String::with_capacity(script.len());
    let mut copied = 0;
    for statement in statements(before, dialect) {
        let Some(parts) = before.get(statement.range) else {
            continue;
        };
        let (Some(first), Some(last)) = (parts.first(), parts.last()) else {
            continue;
        };
        let between = script.get(copied..first.range.start)?;
        let line = script.get(..first.range.start)?;
        let line = line.rsplit('\n').next().unwrap_or_default();
        let margin: String = line.chars().take_while(|c| c.is_whitespace()).collect();
        text.push_str(between);
        if statement.follows && !between.contains('\n') {
            text.truncate(text.trim_end().len());
            text.push('\n');
            text.push_str(&margin);
        }
        let mut writer = Writer {
            script,
            text: &mut text,
            margin: &margin,
            breaks: None,
            is_new: true,
        };
        block(&mut writer, parts, 0, 0)?;
        copied = last.range.end;
    }
    text.push_str(script.get(copied..)?);
    Some(text)
}

fn same(before: &[Token], after: &[Token]) -> bool {
    let mut last = None;
    before.len() == after.len()
        && before.iter().zip(after).all(|(before, after)| {
            let is_keyword = is_keyword(last.replace(before), before);
            before.part == after.part
                && match before.part {
                    Part::Word if is_keyword => before.text.eq_ignore_ascii_case(after.text),
                    Part::Cut => true,
                    _ => before.text == after.text,
                }
        })
}

/// Whether its case does not matter. `o.order` is a name, and so is `1 AS end`.
fn is_keyword(before: Option<&Token>, token: &Token) -> bool {
    let is_name = before.is_some_and(|before| {
        before.is_sign(".") || (before.is("AS") && !token.is_one_of(&["SELECT", "WITH"]))
    });
    !is_name && token.is_one_of(CAPITALS)
}

struct Statement {
    /// Its tokens, without the semicolon.
    range: Range<usize>,
    /// The one before it is laid out as well, so it gets a line of its own.
    follows: bool,
}

/// The statements that can be laid out.
fn statements(tokens: &[Token], dialect: Dialect) -> Vec<Statement> {
    // Comments are skipped by looking at the code alone.
    let (places, code): (Vec<_>, Vec<_>) = tokens
        .iter()
        .enumerate()
        .filter(|(_, token)| token.part != Part::Comment)
        .map(|(place, token)| (place, token.clone()))
        .unzip();
    let mut found = Vec::new();
    let mut index = 0;
    let mut depth = 0_usize;
    let mut last_end = None;
    while let Some(token) = code.get(index) {
        if let Some(end) = end_of_routine(&code, index, dialect) {
            index = end.max(index + 1);
            continue;
        }
        if token.opens() {
            depth += 1;
        } else if token.closes() {
            depth = depth.saturating_sub(1);
        }
        if depth > 0 || !begins(&code, index) {
            index += 1;
            continue;
        }
        let end = end(&code, index, dialect);
        if let (Some(first), Some(last)) = (places.get(index), places.get(end - 1)) {
            // Nothing but their end is between them.
            let is_next = |last: usize| {
                let between = code.get(last..index).unwrap_or_default();
                between.iter().all(Token::is_end)
            };
            found.push(Statement {
                range: *first..last + 1,
                follows: last_end.is_some_and(is_next),
            });
        }
        last_end = Some(end);
        index = end.max(index + 1);
    }
    found
}

fn begins(code: &[Token], index: usize) -> bool {
    let Some(token) = code.get(index) else {
        return false;
    };
    let before = index.checked_sub(1).and_then(|before| code.get(before));
    let starts = before.is_none_or(|before| {
        before.is_end() || before.is_one_of(&["AS", "BEGIN", "DO", "ELSE", "LOOP", "THEN"])
    });
    if token.is("WITH") {
        return starts;
    }
    if token.is("SELECT") {
        let others = ["DENY", "FOR", "GRANT", "REVOKE"];
        return before.is_none_or(|before| {
            !before.is_one_of(&others)
                && (before.part != Part::Sign || matches!(before.text, ";" | ")"))
        });
    }
    begins_change(code, index)
}

/// Behind the last token of the statement that begins here.
fn end(code: &[Token], start: usize, dialect: Dialect) -> usize {
    let mut inside = Inside::default();
    let rest = code.get(start..).unwrap_or_default();
    let (mut has_select, mut has_verb, mut has_set) = (false, false, false);
    for (index, token) in rest.iter().enumerate() {
        let before = index.checked_sub(1).and_then(|before| rest.get(before));
        let after_dot = before.is_some_and(|before| before.is_sign("."));
        if inside.is_top() && !after_dot && dialect.loose {
            let after = rest.get(index + 1);
            let goes_on = if token.is("SELECT") {
                let sets = ["ALL", "EXCEPT", "INTERSECT", "UNION"];
                let joined = before.is_some_and(|before| before.is_one_of(&sets));
                let first = !std::mem::replace(&mut has_select, true);
                first || joined
            } else if token.is_one_of(&["DELETE", "INSERT", "UPDATE"]) {
                !has_select && !std::mem::replace(&mut has_verb, true)
            } else if token.is("SET") {
                !std::mem::replace(&mut has_set, true)
                    && rest.first().is_some_and(|first| !first.is("SELECT"))
            } else if token.is("FETCH") {
                // Of `OFFSET 0 ROWS FETCH NEXT 10 ROWS ONLY`.
                after.is_some_and(|after| after.is_one_of(&["FIRST", "NEXT"]))
                    && before.is_some_and(|before| before.is_one_of(&["ROW", "ROWS"]))
            } else {
                !token.is_one_of(STATEMENTS)
            };
            if !goes_on && index > 0 {
                return start + index;
            }
        }
        if !inside.enter(token) {
            return start + index.max(1);
        }
    }
    code.len()
}

/// Writes tokens, one after the other.
struct Writer<'a> {
    script: &'a str,
    text: &'a mut String,
    /// What stands before every line.
    margin: &'a str,
    /// The indent of the line that the next token begins.
    breaks: Option<usize>,
    /// Nothing is written yet.
    is_new: bool,
}

impl Writer<'_> {
    fn line(&mut self, indent: usize) {
        self.breaks = Some(indent);
    }

    /// `before` is the token that stands before it in the script.
    fn write(&mut self, before: Option<&Token>, token: &Token, indent: usize) {
        let between = before
            .and_then(|before| self.script.get(before.range.end..token.range.start))
            .unwrap_or_default();
        // A comment that had a line of its own keeps it, and nothing can follow one that
        // goes to the end of the line. Two texts are one only with a line between them.
        let needs_line = before.is_some_and(|before| {
            (token.part == Part::Comment && between.contains('\n'))
                || (before.part == Part::Comment
                    && (is_line_comment(before.text) || between.contains('\n')))
                || (before.part == Part::Text && token.part == Part::Text && between.contains('\n'))
        });
        match self.breaks.take() {
            _ if self.is_new => {}
            Some(indent) => self.new_line(indent),
            None if needs_line => self.new_line(indent),
            None => {
                if before.is_some_and(|before| has_space(before, token, between)) {
                    self.text.push(' ');
                }
            }
        }
        self.is_new = false;
        if is_keyword(before, token) {
            self.text.push_str(&token.text.to_ascii_uppercase());
        } else {
            self.text.push_str(token.text);
        }
    }

    fn new_line(&mut self, indent: usize) {
        let _ = write!(self.text, "\n{}{:indent$}", self.margin, "");
    }
}

fn is_line_comment(text: &str) -> bool {
    !text.starts_with("/*")
}

fn has_space(before: &Token, token: &Token, between: &str) -> bool {
    if token.is_sign(",") || token.is_sign(";") || token.closes() || before.opens() {
        return before.part == Part::Comment;
    }
    if before.is_sign(",") || token.part == Part::Comment || before.part == Part::Comment {
        return true;
    }
    if token.is_sign("(") && before.part == Part::Word {
        return !between.is_empty() || before.is_one_of(SPACED);
    }
    !between.is_empty()
}

/// The comparison that begins here, if it can have spaces around it. Any longer run of
/// signs could be an operator that this does not know.
fn comparison(tokens: &[Token], index: usize) -> Option<usize> {
    let is_operator = |token: &Token| {
        token.part == Part::Sign
            && !token.opens()
            && !token.closes()
            && !matches!(token.text, "," | ";" | ".")
    };
    let touches = |left: &Token, right: &Token| left.range.end == right.range.start;
    let first = tokens.get(index).filter(|token| is_operator(token))?;
    if let Some(before) = index.checked_sub(1).and_then(|before| tokens.get(before))
        && is_operator(before)
        && touches(before, first)
    {
        return None;
    }
    let mut text = first.text.to_owned();
    let mut length = 1;
    while let (Some(left), Some(right)) =
        (tokens.get(index + length - 1), tokens.get(index + length))
        && is_operator(right)
        && touches(left, right)
    {
        text.push_str(right.text);
        length += 1;
    }
    let known = ["=", "<", ">", "<=", ">=", "<>", "!=", "=="];
    known.contains(&text.as_str()).then_some(length)
}

/// Writes tokens in one go. Queries in brackets get lines of their own.
fn inline<'a>(
    writer: &mut Writer,
    tokens: &'a [Token<'a>],
    mut before: Option<&'a Token<'a>>,
    indent: usize,
    depth: usize,
) -> Option<()> {
    let mut index = 0;
    while let Some(token) = tokens.get(index) {
        if let Some(length) = comparison(tokens, index) {
            let signs = tokens.get(index..index + length)?;
            let has_room = |writer: &Writer| !writer.is_new && writer.breaks.is_none();
            let left = before.filter(|before| {
                !before.opens() && !before.is_sign(",") && before.part != Part::Comment
            });
            if has_room(writer) && left.is_some_and(|left| left.range.end == token.range.start) {
                writer.text.push(' ');
            }
            for sign in signs {
                writer.write(before, sign, indent);
                before = Some(sign);
            }
            index += length;
            let right = tokens.get(index);
            if let (Some(last), Some(right)) = (before, right)
                && last.range.end == right.range.start
                && !right.closes()
                && right.part != Part::Comment
                && !right.is_sign(",")
            {
                writer.text.push(' ');
            }
            continue;
        }
        writer.write(before, token, indent);
        before = Some(token);
        index += 1;
        if !token.is_sign("(") {
            continue;
        }
        let rest = tokens.get(index..)?;
        let length = closing(rest);
        let inner = rest.get(..length)?;
        let code = inner.iter().find(|token| token.part != Part::Comment);
        if code.is_some_and(|code| code.is("SELECT") || code.is("WITH")) {
            writer.line(indent + INDENT);
            block(writer, inner, indent + INDENT, depth + 1)?;
            writer.line(indent);
            before = inner.last();
            index += length;
        }
    }
    Some(())
}

/// How many tokens stand before the bracket that closes this group.
fn closing(rest: &[Token]) -> usize {
    let mut depth = 0_usize;
    for (index, token) in rest.iter().enumerate() {
        if token.opens() {
            depth += 1;
        } else if token.closes() {
            if depth == 0 {
                return index;
            }
            depth -= 1;
        }
    }
    rest.len()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// Parts with commas between them, which get a line each if they are too long for one.
    List,
    /// Parts with `AND` or `OR` between them.
    Condition,
    /// A `JOIN`, which stands below its `FROM`.
    Join,
    /// The queries of a `WITH`, which begin in the same line.
    Queries,
    Other,
}

/// The clause that begins here, and how many tokens its keywords are.
fn clause(code: &[Token], index: usize) -> Option<(Kind, usize)> {
    let token = code.get(index)?;
    let at = |offset: usize| code.get(index + offset);
    let is_at =
        |offset: usize, words: &[&str]| at(offset).is_some_and(|token| token.is_one_of(words));
    let before = index.checked_sub(1).and_then(|before| code.get(before));
    let follows = |words: &[&str]| before.is_some_and(|before| before.is_one_of(words));
    if token.part != Part::Word || before.is_some_and(|before| before.is_sign(".")) {
        return None;
    }
    let found = |kind, length| Some((kind, length));
    match token.text.to_ascii_uppercase().as_str() {
        "SELECT" if is_at(1, &["ALL", "DISTINCT"]) => found(Kind::List, 2),
        "SELECT" => found(Kind::List, 1),
        "WITH" if index == 0 => found(Kind::Queries, 1 + usize::from(is_at(1, &["RECURSIVE"]))),
        "INSERT" | "UPDATE" | "DELETE" if before.is_none_or(|before| before.is_sign(")")) => {
            found(Kind::Other, 1)
        }
        "FROM" if !follows(&["DELETE", "DISTINCT"]) => found(Kind::Other, 1),
        "WHERE" | "HAVING" => found(Kind::Condition, 1),
        "GROUP" | "ORDER" if is_at(1, &["BY"]) => found(Kind::List, 2),
        "SET" if !follows(&["UPDATE"]) => found(Kind::List, 1),
        "VALUES" if before.is_none_or(|before| before.part != Part::Sign || before.closes()) => {
            found(Kind::List, 1)
        }
        "UNION" | "EXCEPT" | "INTERSECT" => {
            found(Kind::Other, 1 + usize::from(is_at(1, &["ALL", "DISTINCT"])))
        }
        // Each can stand before the other, and then they are in one line.
        "LIMIT" | "OFFSET" if recent(code, index, &["LIMIT", "OFFSET"]) => None,
        "LIMIT" | "OFFSET" | "RETURNING" | "OUTPUT" | "OPTION" => found(Kind::Other, 1),
        "FOR" if is_at(1, &["JSON", "XML", "SHARE", "UPDATE"]) => found(Kind::Other, 1),
        "ON" if is_at(1, &["CONFLICT", "DUPLICATE"]) => found(Kind::Other, 2),
        "JOIN" | "STRAIGHT_JOIN" => found(Kind::Join, 1),
        "CROSS" | "FULL" | "INNER" | "LEFT" | "NATURAL" | "OUTER" | "RIGHT" => {
            // Such as `LEFT OUTER HASH JOIN`.
            let words = code.get(index..)?.iter().take(5);
            let words = words.take_while(|token| token.part == Part::Word);
            let length = words
                .map(|token| token.is_one_of(&["APPLY", "JOIN"]))
                .position(|ends| ends)?;
            found(Kind::Join, length + 1)
        }
        _ => None,
    }
}

/// Whether one of these words is among the few tokens before this one.
fn recent(code: &[Token], index: usize, words: &[&str]) -> bool {
    let before = code.get(index.saturating_sub(4)..index);
    let mut before = before.unwrap_or_default().iter();
    before.any(|token| token.is_one_of(words))
}

/// Writes one statement or a query in brackets, clause by clause.
fn block<'a>(
    writer: &mut Writer,
    tokens: &'a [Token<'a>],
    indent: usize,
    depth: usize,
) -> Option<()> {
    if depth > DEEPEST {
        return None;
    }
    let (places, code): (Vec<_>, Vec<_>) = tokens
        .iter()
        .enumerate()
        .filter(|(_, token)| token.part != Part::Comment)
        .map(|(place, token)| (place, token.clone()))
        .unzip();
    // Where each clause begins, its kind, and behind its keywords.
    let mut clauses = vec![(0, Kind::Other, 0)];
    let mut inside = Inside::default();
    let mut index = 0;
    while let Some(token) = code.get(index) {
        let found = inside.is_top().then(|| clause(&code, index)).flatten();
        if let Some((kind, length)) = found {
            let place = *places.get(index)?;
            let head = places.get(index + length - 1)? + 1;
            if place == 0 {
                clauses.clear();
            }
            clauses.push((place, kind, head));
            index += length;
            continue;
        }
        inside.enter(token);
        index += 1;
    }
    let ends: Vec<_> = clauses
        .iter()
        .skip(1)
        .map(|(start, _, _)| *start)
        .chain([tokens.len()])
        .collect();
    for ((start, kind, head), end) in clauses.into_iter().zip(ends) {
        let before = start.checked_sub(1).and_then(|before| tokens.get(before));
        let (head, body) = (tokens.get(start..head)?, tokens.get(head..end)?);
        let indent = match kind {
            Kind::Join => indent + INDENT,
            _ => indent,
        };
        if start > 0 {
            writer.line(indent);
        }
        inline(writer, head, before, indent, depth)?;
        let last = head.last().or(before);
        let length = |tokens: &[Token]| {
            let spaces = tokens.len();
            tokens.iter().map(|token| token.text.len()).sum::<usize>() + spaces
        };
        let has_lines = body.iter().any(|token| {
            token.is("SELECT") || (token.part == Part::Comment && is_line_comment(token.text))
        });
        let fits = !has_lines && indent + length(head) + length(body) <= WIDTH;
        let parts = match kind {
            Kind::List if !fits => split(body, |token, _| token.is_sign(",")),
            Kind::Queries => split(body, |token, _| token.is_sign(",")),
            Kind::Condition | Kind::Join if !fits => conditions(body),
            _ => std::iter::once(0..body.len()).collect(),
        };
        let single = parts.len() == 1;
        let mut before = last;
        for (number, part) in parts.into_iter().enumerate() {
            let part = body.get(part)?;
            let deeper = match kind {
                Kind::List if !fits && !single => indent + INDENT,
                Kind::Condition | Kind::Join if number > 0 => indent + INDENT,
                _ => indent,
            };
            if number > 0 || deeper > indent {
                writer.line(deeper);
            }
            inline(writer, part, before, deeper, depth)?;
            before = part.last().or(before);
        }
    }
    Some(())
}

/// Cuts behind the separators. A comment in the same line still belongs to the part
/// before it.
fn split(body: &[Token], separates: impl Fn(&Token, usize) -> bool) -> Vec<Range<usize>> {
    let mut parts = Vec::new();
    let mut inside = Inside::default();
    let mut start = 0;
    for (index, token) in body.iter().enumerate() {
        if inside.is_top() && separates(token, index) {
            let comments = body.get(index + 1..).unwrap_or_default().iter();
            let comments = comments.take_while(|token| token.part == Part::Comment);
            // Only the first one can be in this line, and only if it ends it.
            let trailing = comments
                .take(1)
                .filter(|token| is_line_comment(token.text))
                .count();
            parts.push(start..index + 1 + trailing);
            start = index + 1 + trailing;
        }
        inside.enter(token);
    }
    parts.push(start..body.len());
    parts.retain(|part| !part.is_empty());
    parts
}

/// Cuts before `AND` and `OR`, but not at the `AND` of a `BETWEEN`.
fn conditions(body: &[Token]) -> Vec<Range<usize>> {
    let mut parts = Vec::new();
    let mut inside = Inside::default();
    let (mut start, mut between) = (0, false);
    for (index, token) in body.iter().enumerate() {
        if inside.is_top() {
            if token.is("BETWEEN") {
                between = true;
            } else if token.is("AND") && between {
                between = false;
            } else if token.is_one_of(&["AND", "OR"]) && index > start {
                parts.push(start..index);
                start = index;
            }
        }
        inside.enter(token);
    }
    parts.push(start..body.len());
    parts.retain(|part| !part.is_empty());
    parts
}
