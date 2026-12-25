//! Reads the part of MongoDB's shell syntax that Timora runs. This is not
//! JavaScript: there are only calls on `db` and the values in them. See
//! `docs/decisions/0014-mongodb-queries.md`.

use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use bson::{
    Binary, Bson, DateTime, Decimal128, Document, Regex, Timestamp, oid::ObjectId,
    spec::BinarySubtype,
};
use timora_core::{DriverError, ErrorKind};

use super::scanner::{Piece, Scanner, State};

/// The server allows no deeper documents either.
const DEPTH_LIMIT: usize = 100;

const SUPPORTED: &str = "find, findOne, aggregate, countDocuments, estimatedDocumentCount and \
                         distinct";

/// One call on `db`.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Statement {
    /// Where it begins, starting at 1.
    pub line: u32,
    /// From `getSiblingDB`.
    pub database: Option<String>,
    /// Only `db.aggregate` has none.
    pub collection: Option<String>,
    pub action: Action,
    pub options: Options,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Action {
    Find(Document),
    FindOne(Document),
    Aggregate(Vec<Document>),
    Count(Document),
    EstimatedCount,
    Distinct(String, Document),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Options {
    pub projection: Option<Document>,
    pub sort: Option<Document>,
    pub skip: Option<u64>,
    pub limit: Option<i64>,
    pub hint: Option<Bson>,
    pub collation: Option<Document>,
    pub max_time: Option<Duration>,
    pub batch_size: Option<u32>,
    pub comment: Option<Bson>,
    pub allow_disk_use: Option<bool>,
    pub variables: Option<Document>,
}

pub(super) fn parse(text: &str) -> Result<Vec<Statement>, DriverError> {
    let mut parser = Parser::new(text)?;
    let mut statements = Vec::new();
    loop {
        while parser.takes(";") {}
        if parser.peek().is_none() {
            break;
        }
        statements.push(parser.statement()?);
    }
    match statements.is_empty() {
        false => Ok(statements),
        true => Err(parser.error("There is no query here. Write one such as db.users.find({}).")),
    }
}

/// Reads one value, such as `{ city: "İzmir" }`.
pub(super) fn value(text: &str) -> Result<Bson, DriverError> {
    let mut parser = Parser::new(text)?;
    let value = parser.value(0)?;
    match parser.peek() {
        None => Ok(value),
        Some(_) => Err(parser.expected("the end")),
    }
}

#[derive(Clone, Copy)]
struct Token<'a> {
    piece: Piece,
    text: &'a str,
    line: u32,
}

struct Parser<'a> {
    tokens: Vec<Token<'a>>,
    next: usize,
}

type Parsed<T> = Result<T, DriverError>;

fn error_at(line: u32, message: impl Into<String>) -> DriverError {
    DriverError {
        line: Some(line),
        ..DriverError::new(ErrorKind::Server, message)
    }
}

impl<'a> Parser<'a> {
    fn new(text: &'a str) -> Parsed<Self> {
        let mut tokens = Vec::new();
        let (mut line, mut counted) = (1_u32, 0);
        for scanned in Scanner::new(text, State::Code) {
            let lines = text[counted..scanned.start].matches('\n').count();
            line = line.saturating_add(u32::try_from(lines).unwrap_or(u32::MAX));
            counted = scanned.start;
            if !scanned.complete {
                let what = match scanned.piece {
                    Piece::Comment => "This comment has no end.",
                    _ => "The closing quote of this text is missing.",
                };
                return Err(error_at(line, what));
            }
            if !matches!(scanned.piece, Piece::Space | Piece::Comment) {
                tokens.push(Token {
                    piece: scanned.piece,
                    text: &text[scanned.start..scanned.end],
                    line,
                });
            }
        }
        Ok(Self { tokens, next: 0 })
    }

    fn peek(&self) -> Option<Token<'a>> {
        self.tokens.get(self.next).copied()
    }

    fn take(&mut self) -> Option<Token<'a>> {
        let token = self.peek();
        self.next += 1;
        token
    }

    fn is_next(&self, sign: &str) -> bool {
        self.peek().is_some_and(|token| token.text == sign)
    }

    fn takes(&mut self, sign: &str) -> bool {
        let found = self.is_next(sign);
        if found {
            self.next += 1;
        }
        found
    }

    /// The line of the next piece, or of the last one.
    fn line(&self) -> u32 {
        let token = self.peek().or_else(|| self.tokens.last().copied());
        token.map_or(1, |token| token.line)
    }

    fn error(&self, message: impl Into<String>) -> DriverError {
        error_at(self.line(), message)
    }

    fn expected(&self, what: &str) -> DriverError {
        match self.peek() {
            Some(token) => {
                let mut found: String = token.text.chars().take(30).collect();
                if found.len() < token.text.len() {
                    found.push('…');
                }
                self.error(format!("Expected {what}, but found {found}"))
            }
            None => self.error(format!("Expected {what}, but the query ends here.")),
        }
    }

    fn expect(&mut self, sign: &str) -> Parsed<()> {
        match self.takes(sign) {
            true => Ok(()),
            false => Err(self.expected(sign)),
        }
    }

    fn statement(&mut self) -> Parsed<Statement> {
        let line = self.line();
        match self.peek().map(|token| token.text) {
            Some("db") => self.next += 1,
            Some("use" | "show") => {
                return Err(self.error(
                    "Timora does not support use and show. Choose the database above the query; \
                     the list on the left shows what is on the server.",
                ));
            }
            _ => {
                return Err(self.error(format!(
                    "A query begins with db, as in db.users.find({{}}). Timora supports {SUPPORTED}, \
                     and no other JavaScript."
                )));
            }
        }

        let mut database = None;
        let mut path: Vec<String> = Vec::new();
        loop {
            if self.takes("[") {
                let name = self.text("the name of a collection in quotes")?;
                self.expect("]")?;
                path.push(name);
                continue;
            }
            if !self.takes(".") {
                return Err(self.expected("a method, as in db.users.find({})"));
            }
            let method = match self.peek() {
                Some(token) if matches!(token.piece, Piece::Word | Piece::Number) => token,
                _ => return Err(self.expected("the name of a collection or a method")),
            };
            self.next += 1;
            if !self.is_next("(") {
                path.push(method.text.to_owned());
                continue;
            }
            match method.text {
                "getCollection" if path.is_empty() => {
                    path.push(self.only_text(method)?);
                    continue;
                }
                "getSiblingDB" if path.is_empty() && database.is_none() => {
                    database = Some(self.only_text(method)?);
                    continue;
                }
                _ => {}
            }
            let collection = Some(path.join(".")).filter(|path| !path.is_empty());
            if collection.is_none() && method.text != "aggregate" {
                return Err(unsupported(method, true));
            }
            let mut statement = self.action(method)?;
            self.modifiers(&mut statement)?;
            return Ok(Statement {
                line,
                database,
                collection,
                ..statement
            });
        }
    }

    fn only_text(&mut self, method: Token<'_>) -> Parsed<String> {
        match <[Bson; 1]>::try_from(self.arguments(1, 0)?) {
            Ok([Bson::String(name)]) if !name.is_empty() => Ok(name),
            _ => Err(error_at(
                method.line,
                format!("{} needs a name in quotes.", method.text),
            )),
        }
    }

    fn action(&mut self, method: Token<'_>) -> Parsed<Statement> {
        let mut options = Options::default();
        let name = method.text;
        let line = method.line;
        let action = match name {
            "find" | "findOne" => {
                let mut arguments = self.arguments(3, 0)?.into_iter();
                let filter = document(arguments.next(), line, "The filter")?;
                options.projection = Some(document(arguments.next(), line, "The projection")?)
                    .filter(|p| !p.is_empty());
                for (key, value) in document(arguments.next(), line, "The options")? {
                    options.set(&key, value, line)?;
                }
                match name {
                    "find" => Action::Find(filter),
                    _ => Action::FindOne(filter),
                }
            }
            "aggregate" => {
                let mut arguments = self.arguments(2, 0)?.into_iter();
                let stages = match arguments.next() {
                    Some(Bson::Array(stages)) => stages,
                    // The shell also takes a single stage.
                    Some(stage @ Bson::Document(_)) => vec![stage],
                    None | Some(Bson::Undefined) => Vec::new(),
                    Some(_) => {
                        return Err(error_at(
                            line,
                            "aggregate needs a list of stages, as in aggregate([{ $match: {} }]).",
                        ));
                    }
                };
                let stages = stages.into_iter().map(|stage| {
                    let stage = document(Some(stage), line, "A stage")?;
                    match stage
                        .keys()
                        .find(|key| matches!(key.as_str(), "$out" | "$merge"))
                    {
                        Some(key) => Err(error_at(line, only_reads(key))),
                        None => Ok(stage),
                    }
                });
                let stages = stages.collect::<Parsed<Vec<_>>>()?;
                for (key, value) in document(arguments.next(), line, "The options")? {
                    options.set(&key, value, line)?;
                }
                Action::Aggregate(stages)
            }
            "countDocuments" | "count" => {
                let mut arguments = self.arguments(2, 0)?.into_iter();
                let filter = document(arguments.next(), line, "The filter")?;
                for (key, value) in document(arguments.next(), line, "The options")? {
                    options.set(&key, value, line)?;
                }
                Action::Count(filter)
            }
            "estimatedDocumentCount" => {
                self.arguments(0, 0)?;
                Action::EstimatedCount
            }
            "distinct" => {
                let mut arguments = self.arguments(2, 0)?.into_iter();
                let Some(Bson::String(field)) = arguments.next() else {
                    return Err(error_at(
                        line,
                        "distinct needs the name of a field in quotes.",
                    ));
                };
                Action::Distinct(field, document(arguments.next(), line, "The filter")?)
            }
            _ => return Err(unsupported(method, false)),
        };
        Ok(Statement {
            line,
            database: None,
            collection: None,
            action,
            options,
        })
    }

    /// What follows a query, such as `.sort({ name: 1 })`.
    fn modifiers(&mut self, statement: &mut Statement) -> Parsed<()> {
        while self.takes(".") {
            let Some(method) = self.take().filter(|token| token.piece == Piece::Word) else {
                self.next -= 1;
                return Err(self.expected("a method such as sort or limit"));
            };
            if !self.is_next("(") {
                return Err(self.expected("("));
            }
            let line = method.line;
            let is_find = matches!(statement.action, Action::Find(_));
            let has_cursor = is_find || matches!(statement.action, Action::Aggregate(_));
            match method.text {
                "toArray" | "pretty" if has_cursor => {
                    self.arguments(0, 0)?;
                }
                "count" if is_find => {
                    self.arguments(1, 0)?;
                    let Action::Find(filter) = &mut statement.action else {
                        continue;
                    };
                    statement.action = Action::Count(std::mem::take(filter));
                    // As in the shell, these do not change the number.
                    statement.options.limit = None;
                    statement.options.skip = None;
                }
                "sort" | "skip" | "limit" | "projection" | "project" if is_find => {
                    let value = self.arguments(1, 1)?.pop().unwrap_or(Bson::Undefined);
                    let name = match method.text {
                        "project" => "projection",
                        name => name,
                    };
                    statement.options.set(name, value, line)?;
                }
                "hint" | "collation" | "maxTimeMS" | "batchSize" | "comment" | "allowDiskUse"
                    if has_cursor =>
                {
                    let value = self.arguments(1, 0)?.pop().unwrap_or(Bson::Boolean(true));
                    statement.options.set(method.text, value, line)?;
                }
                name => {
                    return Err(error_at(
                        line,
                        format!(
                            "Timora does not support {name} here. After find it supports sort, \
                             skip, limit, projection, hint, collation, maxTimeMS, batchSize, \
                             comment, allowDiskUse and count."
                        ),
                    ));
                }
            }
        }
        Ok(())
    }

    /// The values between brackets.
    fn arguments(&mut self, most: usize, depth: usize) -> Parsed<Vec<Bson>> {
        let line = self.line();
        self.expect("(")?;
        let mut arguments = Vec::new();
        while !self.takes(")") {
            arguments.push(self.value(depth + 1)?);
            if !self.takes(",") && !self.is_next(")") {
                return Err(self.expected("a comma or )"));
            }
        }
        if arguments.len() > most {
            return Err(error_at(
                line,
                format!(
                    "There are {} values here, but at most {most} are supported.",
                    arguments.len()
                ),
            ));
        }
        Ok(arguments)
    }

    fn text(&mut self, what: &str) -> Parsed<String> {
        match self.peek() {
            Some(token) if token.piece == Piece::Text => {
                self.next += 1;
                unescaped(token)
            }
            _ => Err(self.expected(what)),
        }
    }

    fn value(&mut self, depth: usize) -> Parsed<Bson> {
        if depth > DEPTH_LIMIT {
            return Err(self.error("This is nested too deeply."));
        }
        let Some(token) = self.peek() else {
            return Err(self.expected("a value"));
        };
        match token.piece {
            Piece::Text => self.text("text").map(Bson::String),
            Piece::Number => {
                self.next += 1;
                number(token, false)
            }
            Piece::Regex => {
                self.next += 1;
                let end = token.text.rfind('/').unwrap_or_default();
                regex(&token.text[1..end], &token.text[end + 1..], token.line)
            }
            Piece::Sign => match token.text {
                "{" => self.object(depth),
                "[" => {
                    self.next += 1;
                    let mut items = Vec::new();
                    while !self.takes("]") {
                        items.push(self.value(depth + 1)?);
                        if !self.takes(",") && !self.is_next("]") {
                            return Err(self.expected("a comma or ]"));
                        }
                    }
                    Ok(Bson::Array(items))
                }
                "-" | "+" => {
                    self.next += 1;
                    let negative = token.text == "-";
                    match self.take() {
                        Some(token) if token.piece == Piece::Number => number(token, negative),
                        Some(token) if token.text == "Infinity" => {
                            Ok(Bson::Double(match negative {
                                true => f64::NEG_INFINITY,
                                false => f64::INFINITY,
                            }))
                        }
                        _ => {
                            self.next -= 1;
                            Err(self.expected("a number"))
                        }
                    }
                }
                _ => Err(self.expected("a value")),
            },
            Piece::Word => {
                self.next += 1;
                let value = match token.text {
                    "true" => Bson::Boolean(true),
                    "false" => Bson::Boolean(false),
                    "null" => Bson::Null,
                    "undefined" => Bson::Undefined,
                    "NaN" => Bson::Double(f64::NAN),
                    "Infinity" => Bson::Double(f64::INFINITY),
                    "new" => match self.take() {
                        Some(token) if token.piece == Piece::Word => {
                            return self.constructor(token, depth);
                        }
                        _ => {
                            self.next -= 1;
                            return Err(self.expected("a type such as Date"));
                        }
                    },
                    _ => return self.constructor(token, depth),
                };
                Ok(value)
            }
            Piece::Space | Piece::Comment => Err(self.expected("a value")),
        }
    }

    fn object(&mut self, depth: usize) -> Parsed<Bson> {
        let line = self.line();
        self.expect("{")?;
        let mut fields = Document::new();
        while !self.takes("}") {
            let Some(token) = self.peek() else {
                return Err(self.expected("}"));
            };
            let name = match token.piece {
                Piece::Text => self.text("a name")?,
                Piece::Word | Piece::Number => {
                    self.next += 1;
                    token.text.to_owned()
                }
                _ => return Err(self.expected("the name of a field")),
            };
            if name.contains('\0') {
                return Err(error_at(
                    token.line,
                    "The name of a field cannot have a zero character.",
                ));
            }
            if !self.takes(":") {
                return Err(self.expected(&format!("a colon after {name}")));
            }
            let value = self.value(depth + 1)?;
            // The last one counts, as in JavaScript, but keeps the first place.
            fields.insert(name, value);
            if !self.takes(",") && !self.is_next("}") {
                return Err(self.expected("a comma or }"));
            }
        }
        extended(fields, line)
    }

    /// `ObjectId("...")` and the like, with or without `new`.
    fn constructor(&mut self, name: Token<'_>, depth: usize) -> Parsed<Bson> {
        let line = name.line;
        let name = name.text;
        if !self.is_next("(") {
            return Err(error_at(
                line,
                format!("{name} is not a value that Timora knows. Text needs quotes."),
            ));
        }
        let arguments = self.arguments(2, depth)?;
        let wrong = |example: &str| {
            Err(error_at(
                line,
                format!("Timora cannot read this {name}. It is written as {example}."),
            ))
        };
        let result = match (name, arguments.as_slice()) {
            ("ObjectId" | "ObjectID", [Bson::String(id)]) => {
                ObjectId::parse_str(id).ok().map(Bson::ObjectId)
            }
            ("ObjectId" | "ObjectID", _) => None,
            ("ISODate" | "Date", []) => Some(Bson::DateTime(DateTime::now())),
            ("ISODate" | "Date", [Bson::String(text)]) => date(text).map(Bson::DateTime),
            ("ISODate" | "Date", [milliseconds]) => {
                integer(milliseconds).map(|time| Bson::DateTime(DateTime::from_millis(time)))
            }
            ("ISODate" | "Date", _) => None,
            ("NumberInt" | "Int32", [value]) => integer(value)
                .and_then(|value| i32::try_from(value).ok())
                .map(Bson::Int32),
            ("NumberLong" | "Long", [value]) => integer(value).map(Bson::Int64),
            ("NumberDecimal" | "Decimal128", [value]) => {
                let text = match value {
                    Bson::String(text) => Some(text.clone()),
                    Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) => Some(value.to_string()),
                    _ => None,
                };
                text.and_then(|text| text.parse::<Decimal128>().ok())
                    .map(Bson::Decimal128)
            }
            ("Double", [value]) => match value {
                Bson::Int32(value) => Some(Bson::Double((*value).into())),
                Bson::Double(value) => Some(Bson::Double(*value)),
                Bson::String(text) => text.parse().ok().map(Bson::Double),
                _ => None,
            },
            ("UUID", [Bson::String(text)]) => bson::Uuid::parse_str(text)
                .ok()
                .map(|uuid| Bson::Binary(uuid.into())),
            ("BinData" | "Binary", [subtype, Bson::String(base64)]) => {
                let subtype = integer(subtype).and_then(|subtype| u8::try_from(subtype).ok());
                subtype
                    .zip(STANDARD.decode(base64).ok())
                    .map(|(subtype, bytes)| {
                        Bson::Binary(Binary {
                            subtype: BinarySubtype::from(subtype),
                            bytes,
                        })
                    })
            }
            ("Timestamp", arguments) => {
                let parts = match arguments {
                    [Bson::Document(parts)] => [parts.get("t"), parts.get("i")],
                    [time, increment] => [Some(time), Some(increment)],
                    _ => [None, None],
                };
                let parts = parts.map(|part| u32::try_from(integer(part?)?).ok());
                parts[0]
                    .zip(parts[1])
                    .map(|(time, increment)| Bson::Timestamp(Timestamp { time, increment }))
            }
            ("RegExp", [Bson::String(pattern)]) => return regex(pattern, "", line),
            ("RegExp", [Bson::String(pattern), Bson::String(flags)]) => {
                return regex(pattern, flags, line);
            }
            ("MinKey", []) => Some(Bson::MinKey),
            ("MaxKey", []) => Some(Bson::MaxKey),
            _ => None,
        };
        if let Some(value) = result {
            return Ok(value);
        }
        match name {
            "ObjectId" | "ObjectID" => wrong("ObjectId(\"65f0c1a2b3c4d5e6f7a8b9c0\")"),
            "ISODate" | "Date" => wrong("ISODate(\"2024-03-01T10:00:00Z\")"),
            "NumberInt" | "Int32" => wrong("NumberInt(5)"),
            "NumberLong" | "Long" => wrong("NumberLong(\"5\")"),
            "NumberDecimal" | "Decimal128" => wrong("NumberDecimal(\"1.50\")"),
            "Double" => wrong("Double(5)"),
            "UUID" => wrong("UUID(\"00112233-4455-6677-8899-aabbccddeeff\")"),
            "BinData" | "Binary" => wrong("BinData(0, \"AAEC\")"),
            "Timestamp" => wrong("Timestamp(1709287200, 1)"),
            "RegExp" => wrong("RegExp(\"^a\", \"i\")"),
            _ => Err(error_at(
                line,
                format!(
                    "Timora does not know {name}. It supports ObjectId, ISODate, Date, \
                     NumberInt, NumberLong, NumberDecimal, Double, UUID, BinData, Timestamp, \
                     RegExp, MinKey and MaxKey, and no other JavaScript."
                ),
            )),
        }
    }
}

impl Options {
    fn set(&mut self, name: &str, value: Bson, line: u32) -> Parsed<()> {
        let as_document = |value| document(Some(value), line, name);
        let as_number = |value: &Bson| {
            integer(value).ok_or_else(|| error_at(line, format!("{name} needs a whole number.")))
        };
        let not_negative = || error_at(line, format!("{name} cannot be negative."));
        match name {
            "projection" => self.projection = Some(as_document(value)?),
            "sort" => self.sort = Some(as_document(value)?),
            "skip" => {
                self.skip = Some(u64::try_from(as_number(&value)?).map_err(|_| not_negative())?);
            }
            // The shell takes a negative limit as well.
            "limit" => self.limit = Some(as_number(&value)?.saturating_abs()),
            "hint" => match value {
                Bson::Document(_) | Bson::String(_) => self.hint = Some(value),
                _ => {
                    return Err(error_at(
                        line,
                        "hint needs the name or the keys of an index.",
                    ));
                }
            },
            "collation" => self.collation = Some(as_document(value)?),
            "maxTimeMS" => {
                let time = u64::try_from(as_number(&value)?).map_err(|_| not_negative())?;
                self.max_time = Some(Duration::from_millis(time));
            }
            "batchSize" => {
                let size = u32::try_from(as_number(&value)?).map_err(|_| not_negative())?;
                self.batch_size = Some(size);
            }
            "comment" => self.comment = Some(value),
            "allowDiskUse" => self.allow_disk_use = Some(value != Bson::Boolean(false)),
            "let" => self.variables = Some(as_document(value)?),
            _ => {
                return Err(error_at(
                    line,
                    format!("Timora does not support the option {name}."),
                ));
            }
        }
        Ok(())
    }
}

fn only_reads(what: &str) -> String {
    format!("Timora only reads from MongoDB for now, so it does not run {what}.")
}

fn unsupported(method: Token<'_>, on_database: bool) -> DriverError {
    const WRITES: &[&str] = &[
        "adminCommand",
        "bulkWrite",
        "convertToCapped",
        "createCollection",
        "createIndex",
        "createIndexes",
        "createUser",
        "createView",
        "deleteMany",
        "deleteOne",
        "drop",
        "dropDatabase",
        "dropIndex",
        "dropIndexes",
        "dropUser",
        "findAndModify",
        "findOneAndDelete",
        "findOneAndReplace",
        "findOneAndUpdate",
        "insert",
        "insertMany",
        "insertOne",
        "mapReduce",
        "remove",
        "renameCollection",
        "replaceOne",
        "runCommand",
        "save",
        "update",
        "updateMany",
        "updateOne",
        "updateUser",
    ];
    let name = method.text;
    let message = if WRITES.contains(&name) {
        only_reads(name)
    } else if on_database && SUPPORTED.contains(name) {
        format!("{name} needs a collection, as in db.users.{name}(…).")
    } else {
        format!("Timora does not support {name}. It supports {SUPPORTED}.")
    };
    error_at(method.line, message)
}

fn document(value: Option<Bson>, line: u32, what: &str) -> Parsed<Document> {
    match value {
        None | Some(Bson::Undefined | Bson::Null) => Ok(Document::new()),
        Some(Bson::Document(document)) => Ok(document),
        Some(_) => Err(error_at(
            line,
            format!("{what} must be in curly brackets: {{ … }}"),
        )),
    }
}

fn integer(value: &Bson) -> Option<i64> {
    match value {
        Bson::Int32(value) => Some((*value).into()),
        Bson::Int64(value) => Some(*value),
        Bson::String(text) => text.trim().parse().ok(),
        // Only for whole numbers that it holds exactly.
        #[allow(clippy::cast_possible_truncation)]
        Bson::Double(value) if value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_992.0 => {
            Some(*value as i64)
        }
        _ => None,
    }
}

fn number(token: Token<'_>, negative: bool) -> Parsed<Bson> {
    let text = token.text.replace('_', "");
    let sign = if negative { "-" } else { "" };
    let hexadecimal = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X"));
    let whole = match hexadecimal {
        Some(digits) => i64::from_str_radix(&format!("{sign}{digits}"), 16).ok(),
        None => format!("{sign}{text}").parse().ok(),
    };
    if let Some(whole) = whole {
        return Ok(i32::try_from(whole).map_or(Bson::Int64(whole), Bson::Int32));
    }
    // Rust would also read `1infinity`-like words, but a number has only these.
    let valid = text
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-'));
    match format!("{sign}{text}").parse() {
        Ok(number) if valid => Ok(Bson::Double(number)),
        _ => Err(error_at(
            token.line,
            format!("{} is not a number.", token.text),
        )),
    }
}

fn regex(pattern: &str, flags: &str, line: u32) -> Parsed<Bson> {
    if let Some(flag) = flags.chars().find(|flag| !"imsux".contains(*flag)) {
        return Err(error_at(
            line,
            format!("MongoDB does not know the flag {flag} of a regular expression."),
        ));
    }
    // The server wants them in this order.
    let mut flags: Vec<_> = flags.chars().collect();
    flags.sort_unstable();
    let flags: String = flags.into_iter().collect();
    match (pattern.try_into(), flags.as_str().try_into()) {
        (Ok(pattern), Ok(options)) => Ok(Bson::RegularExpression(Regex { pattern, options })),
        _ => Err(error_at(
            line,
            "A regular expression cannot have a zero character.",
        )),
    }
}

/// Reads `2024-03-01`, with or without a time, seconds, parts of them and a
/// zone. Without a zone it is UTC, as `ISODate` has it.
pub(super) fn date(text: &str) -> Option<DateTime> {
    let (day, time) = match text.trim().split_once(['T', ' ']) {
        Some((day, time)) => (day, time),
        None => (text.trim(), "00:00:00Z"),
    };
    let zone = time.find(['Z', 'z', '+', '-']);
    let (time, zone) = time.split_at(zone.unwrap_or(time.len()));
    let time = match time.matches(':').count() {
        1 => format!("{time}:00"),
        _ => time.to_owned(),
    };
    let zone = match zone.as_bytes() {
        [] | [b'z'] => "Z".to_owned(),
        // `+0300`
        [_, _, _, _, _] if !zone.contains(':') => format!("{}:{}", &zone[..3], &zone[3..]),
        _ => zone.to_owned(),
    };
    DateTime::parse_rfc3339_str(format!("{day}T{time}{zone}")).ok()
}

/// Text without its quotes and backslashes.
fn unescaped(token: Token<'_>) -> Parsed<String> {
    let text = token.text;
    let wrong = || {
        error_at(
            token.line,
            "This text has a \\ that is not part of a code. Write \\\\.",
        )
    };
    let template = text.starts_with('`');
    if template && text.contains("${") {
        return Err(error_at(
            token.line,
            "Timora does not support ${…} in text.",
        ));
    }
    let mut characters = text.get(1..text.len() - 1).unwrap_or_default().chars();
    let mut result = String::new();
    // JavaScript writes one character as two codes if it needs more than four
    // digits.
    let mut units: Vec<u16> = Vec::new();
    while let Some(character) = characters.next() {
        let mut unit = None;
        let mut plain = Some(character);
        if character == '\\' {
            plain = None;
            match characters.next().ok_or_else(wrong)? {
                'x' => unit = Some(code(&mut characters, 2).ok_or_else(wrong)?),
                'u' if !characters.as_str().starts_with('{') => {
                    unit = Some(code(&mut characters, 4).ok_or_else(wrong)?);
                }
                'u' => {
                    let rest = characters.as_str();
                    let end = rest.find('}').ok_or_else(wrong)?;
                    let code = u32::from_str_radix(&rest[1..end], 16).ok();
                    plain = Some(code.and_then(char::from_u32).ok_or_else(wrong)?);
                    characters = rest[end + 1..].chars();
                }
                'n' => plain = Some('\n'),
                'r' => plain = Some('\r'),
                't' => plain = Some('\t'),
                'b' => plain = Some('\u{8}'),
                'f' => plain = Some('\u{c}'),
                'v' => plain = Some('\u{b}'),
                '0' => plain = Some('\0'),
                '\n' => {}
                other => plain = Some(other),
            }
        }
        if let Some(unit) = unit {
            units.push(unit);
            continue;
        }
        result.push_str(&String::from_utf16(&units).map_err(|_| wrong())?);
        units.clear();
        result.extend(plain);
    }
    result.push_str(&String::from_utf16(&units).map_err(|_| wrong())?);
    Ok(result)
}

/// Reads hexadecimal digits.
fn code(characters: &mut std::str::Chars<'_>, digits: usize) -> Option<u16> {
    let digits: String = characters.take(digits).collect();
    let valid = digits.chars().all(|digit| digit.is_ascii_hexdigit());
    u16::from_str_radix(&digits, 16).ok().filter(|_| valid)
}

/// Turns `{ "$oid": "..." }` into the value it stands for, so that JSON copied
/// from a result works in a query.
fn extended(fields: Document, line: u32) -> Parsed<Bson> {
    const TYPES: &[&str] = &[
        "$binary",
        "$code",
        "$date",
        "$maxKey",
        "$minKey",
        "$numberDecimal",
        "$numberDouble",
        "$numberInt",
        "$numberLong",
        "$oid",
        "$regularExpression",
        "$symbol",
        "$timestamp",
        "$undefined",
        "$uuid",
    ];
    let Some(name) = fields
        .keys()
        .next()
        .filter(|name| TYPES.contains(&name.as_str()))
    else {
        return Ok(Bson::Document(fields));
    };
    if let ("$date", Some(milliseconds)) = (name.as_str(), fields.get(name).and_then(integer)) {
        return Ok(Bson::DateTime(DateTime::from_millis(milliseconds)));
    }
    let error = error_at(line, format!("The value of {name} is not right."));
    let json: serde_json::Value = Bson::Document(fields).into_relaxed_extjson();
    match Bson::try_from(json) {
        Ok(Bson::Document(_)) | Err(_) => Err(error),
        Ok(value) => Ok(value),
    }
}

/// A `find` on this collection.
pub(super) fn browse(collection: &str) -> String {
    let word = |part: &str| {
        !part.is_empty()
            && !part.starts_with(|c: char| c.is_ascii_digit())
            && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    // In the shell, `db.stats` and `db.version` are methods.
    let is_method = |name: &str| {
        name.starts_with("get")
            || name.starts_with('_')
            || matches!(
                name,
                "aggregate"
                    | "auth"
                    | "commandHelp"
                    | "constructor"
                    | "currentOp"
                    | "disableFreeMonitoring"
                    | "eval"
                    | "fsyncLock"
                    | "hello"
                    | "help"
                    | "hostInfo"
                    | "listCommands"
                    | "logout"
                    | "printCollectionStats"
                    | "serverBuildInfo"
                    | "serverStatus"
                    | "stats"
                    | "toString"
                    | "version"
                    | "watch"
            )
            || unsafe_to_shorten(name)
    };
    match collection.split('.').all(word) && !is_method(collection) {
        true => format!("db.{collection}.find({{}})"),
        false => {
            let name = timora_core::Value::Text(collection.to_owned()).to_json();
            format!("db.getCollection({name}).find({{}})")
        }
    }
}

fn unsafe_to_shorten(name: &str) -> bool {
    matches!(
        name,
        "adminCommand"
            | "createCollection"
            | "createUser"
            | "createView"
            | "dropDatabase"
            | "dropUser"
            | "runCommand"
            | "shutdownServer"
            | "updateUser"
    )
}

#[cfg(test)]
mod tests {
    use bson::doc;

    use super::*;

    fn one(text: &str) -> Statement {
        let statements = parse(text).unwrap_or_else(|error| panic!("{text}: {error}"));
        let [statement] = statements.try_into().unwrap();
        statement
    }

    fn filter(text: &str) -> Document {
        match one(&format!("db.a.find({text})")).action {
            Action::Find(filter) => filter,
            other => panic!("{other:?}"),
        }
    }

    fn error(text: &str) -> (u32, String) {
        let error = parse(text).expect_err(text);
        (error.line.unwrap(), error.message)
    }

    #[test]
    fn reads_find_with_everything_after_it() {
        let statement = one(
            "// people\ndb.users.find({ age: { $gte: 18 } }, { name: 1, _id: 0 })\n  .sort({ name: 1, age: -1 })\n  .skip(5).limit(10).hint('name_1').maxTimeMS(50).allowDiskUse().pretty();",
        );
        assert_eq!(statement.line, 2);
        assert_eq!(statement.collection.as_deref(), Some("users"));
        assert_eq!(
            statement.action,
            Action::Find(doc! { "age": { "$gte": 18 } })
        );
        let expected = Options {
            projection: Some(doc! { "name": 1, "_id": 0 }),
            sort: Some(doc! { "name": 1, "age": -1 }),
            skip: Some(5),
            limit: Some(10),
            hint: Some("name_1".into()),
            max_time: Some(Duration::from_millis(50)),
            allow_disk_use: Some(true),
            ..Options::default()
        };
        assert_eq!(statement.options, expected);
    }

    #[test]
    fn reads_the_other_calls() {
        for (text, action) in [
            ("db.a.findOne()", Action::FindOne(doc! {})),
            (
                "db.a.countDocuments({ b: 1 })",
                Action::Count(doc! { "b": 1 }),
            ),
            (
                "db.a.find({ b: 1 }).limit(2).count()",
                Action::Count(doc! { "b": 1 }),
            ),
            ("db.a.estimatedDocumentCount()", Action::EstimatedCount),
            (
                "db.a.distinct('b.c', {})",
                Action::Distinct("b.c".into(), doc! {}),
            ),
            (
                "db.a.aggregate([{ $match: {} }, { $count: 'n' },])",
                Action::Aggregate(vec![doc! { "$match": {} }, doc! { "$count": "n" }]),
            ),
        ] {
            let statement = one(text);
            assert_eq!(statement.action, action, "{text}");
            assert_eq!(statement.options, Options::default(), "{text}");
        }
        let on_database = one("db.aggregate([{ $currentOp: {} }])");
        assert_eq!(on_database.collection, None);
    }

    #[test]
    fn reads_every_way_to_name_a_collection() {
        for (text, name) in [
            ("db.a.b.find()", "a.b"),
            ("db.getCollection('a-b').find()", "a-b"),
            ("db['a b'].find()", "a b"),
            ("db.getCollection(\"a\").b.find()", "a.b"),
            ("db.find.find()", "find"),
            ("db.müşteri.find()", "müşteri"),
        ] {
            assert_eq!(one(text).collection.as_deref(), Some(name), "{text}");
        }
        let statement = one("db.getSiblingDB('other').a.find()");
        assert_eq!(statement.database.as_deref(), Some("other"));
    }

    #[test]
    fn what_opens_a_collection_can_be_read_again() {
        for name in [
            "users",
            "a.b",
            "a-b",
            "1a",
            "stats",
            "getUsers",
            "a \"b\"\\",
            "müşteri",
            "runCommand",
            "a..b",
            "db",
        ] {
            let statement = one(&browse(name));
            assert_eq!(statement.collection.as_deref(), Some(name));
        }
        assert_eq!(browse("users"), "db.users.find({})");
        assert_eq!(browse("stats"), "db.getCollection(\"stats\").find({})");
    }

    #[test]
    fn reads_values() {
        let id = ObjectId::parse_str("65f0c1a2b3c4d5e6f7a8b9c0").unwrap();
        let date = |milliseconds| Bson::DateTime(DateTime::from_millis(milliseconds));
        let regex = |pattern: &str, options: &str| Regex {
            pattern: pattern.try_into().unwrap(),
            options: options.try_into().unwrap(),
        };
        for (text, value) in [
            ("5", Bson::Int32(5)),
            ("-5", Bson::Int32(-5)),
            ("9223372036854775807", Bson::Int64(i64::MAX)),
            ("-9223372036854775808", Bson::Int64(i64::MIN)),
            ("0xff", Bson::Int32(255)),
            ("1.5e3", Bson::Double(1500.0)),
            ("-Infinity", Bson::Double(f64::NEG_INFINITY)),
            (
                "'a\\'\\n\\u00e7\\ud83d\\ude00\\u{e7}\\x41'",
                "a'\nç😀çA".into(),
            ),
            ("\"it's\"", "it's".into()),
            ("`a\nb`", "a\nb".into()),
            ("null", Bson::Null),
            (
                "[1, 'a', [],]",
                Bson::Array(vec![1.into(), "a".into(), Bson::Array(vec![])]),
            ),
            ("/a\\/b[/]/mi", regex("a\\/b[/]", "im").into()),
            ("new RegExp('a', 'i')", regex("a", "i").into()),
            ("ObjectId('65f0c1a2b3c4d5e6f7a8b9c0')", id.into()),
            ("{ $oid: '65f0c1a2b3c4d5e6f7a8b9c0' }", id.into()),
            ("ISODate('2024-03-01')", date(1_709_251_200_000)),
            (
                "new Date('2024-03-01T13:00:00.120+03:00')",
                date(1_709_287_200_120),
            ),
            ("ISODate('2024-03-01T13:00+0300')", date(1_709_287_200_000)),
            ("new Date(5)", date(5)),
            ("{ $date: '2024-03-01T10:00:00Z' }", date(1_709_287_200_000)),
            ("{ $date: { $numberLong: '-5' } }", date(-5)),
            ("NumberLong('5')", Bson::Int64(5)),
            ("{ $numberLong: '5' }", Bson::Int64(5)),
            ("NumberInt(5)", Bson::Int32(5)),
            (
                "NumberDecimal('1.50')",
                Bson::Decimal128("1.50".parse().unwrap()),
            ),
            ("Double(5)", Bson::Double(5.0)),
            (
                "Timestamp(7, 9)",
                Timestamp {
                    time: 7,
                    increment: 9,
                }
                .into(),
            ),
            (
                "Timestamp({ t: 7, i: 9 })",
                Timestamp {
                    time: 7,
                    increment: 9,
                }
                .into(),
            ),
            (
                "{ $timestamp: { t: 7, i: 9 } }",
                Timestamp {
                    time: 7,
                    increment: 9,
                }
                .into(),
            ),
            ("MinKey()", Bson::MinKey),
            (
                "BinData(128, 'AAE=')",
                Bson::Binary(Binary {
                    subtype: BinarySubtype::from(128),
                    bytes: vec![0, 1],
                }),
            ),
            (
                "UUID('00112233-4455-6677-8899-aabbccddeeff')",
                bson::Uuid::parse_str("00112233-4455-6677-8899-aabbccddeeff")
                    .unwrap()
                    .into(),
            ),
        ] {
            assert_eq!(
                filter(&format!("{{ v: {text} }}")),
                doc! { "v": value },
                "{text}"
            );
        }
        assert_eq!(
            filter("{ $or: [{ 'a.b': 1 }], \"c\": 2, 3: 4, /* d */ e: true, }"),
            doc! { "$or": [{ "a.b": 1 }], "c": 2, "3": 4, "e": true }
        );
    }

    #[test]
    fn writing_is_refused() {
        for text in [
            "db.a.insertOne({ b: 1 })",
            "db.a.deleteMany({})",
            "db.a.drop()",
            "db.dropDatabase()",
            "db.runCommand({ ping: 1 })",
            "db.a.aggregate([{ $match: {} }, { $out: 'b' }])",
            "db.a.aggregate([{ '$merge': { into: 'b' } }])",
            "db.a.aggregate({ $out: 'b' })",
            "db.aggregate([{ \"\\u0024out\": 'b' }])",
        ] {
            assert!(error(text).1.contains("only reads"), "{text}");
        }
    }

    #[test]
    fn errors_name_the_line_and_the_problem() {
        for (text, line, part) in [
            ("", 1, "no query"),
            ("// only this", 1, "no query"),
            ("SELECT 1", 1, "begins with db"),
            ("use shop", 1, "above the query"),
            ("\ndb.a.mapIt()", 2, "does not support mapIt"),
            ("db.a.find({\n  b: 1\n  c: 2\n})", 3, "a comma or }"),
            ("db.a.find({\n  b: 1,", 2, "the query ends here"),
            ("db.a.find({ b: c })", 1, "Text needs quotes"),
            ("db.a.find({ b: Foo(1) })", 1, "does not know Foo"),
            ("db.a.find({ b: ObjectId('x') })", 1, "ObjectId(\""),
            ("db.a.find({ b: 'c })", 1, "closing quote"),
            ("db.a.find({ b: 1x })", 1, "not a number"),
            ("db.a.find({ b: /c/g })", 1, "flag g"),
            ("db.a.find({})\n.forEach(printjson)", 2, "forEach"),
            ("db.a.find({}).limit('x')", 1, "whole number"),
            ("db.a.find(5)", 1, "curly brackets"),
            ("db.find({})", 1, "needs a collection"),
            ("db.a", 1, "a method"),
            ("/* a", 1, "no end"),
            ("db.a.find({ $oid: 'x' })", 1, "$oid"),
            ("const a = 1", 1, "no other JavaScript"),
        ] {
            let (found, message) = error(text);
            assert!(message.contains(part), "{text}: {message}");
            assert_eq!(found, line, "{text}");
        }
        let deep = format!("db.a.find({{ a: {}", "[".repeat(100_000));
        assert!(error(&deep).1.contains("too deeply"));
    }

    #[test]
    fn several_calls_run_in_order() {
        let text = "db.a.find()\n\ndb.b.find();db.c.findOne();";
        let statements = parse(text).unwrap();
        let lines: Vec<_> = statements.iter().map(|statement| statement.line).collect();
        assert_eq!(lines, [1, 3, 3]);
    }
}
