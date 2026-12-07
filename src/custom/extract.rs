//! The manifest's `map`: picks values out of a data source's JSON (usually
//! an API response) and shapes them into the widget's properties, without
//! code. Paths are JSON Pointers (RFC 6901), relative to the document or,
//! inside `each`, to the current element. A few fixed transforms cover what
//! API responses need; there are no expressions and nothing is executed.
//! Logic beyond this belongs in a script, presentation logic in the Slint
//! file. The result is then typed against the component by `mapping`.
//!
//! A rule is a JSON Pointer string (`"/hits/0/title"`) or an object with
//! one getter (`path`, `value`, `text`, `concat`, `each`) and optional
//! steps, applied in this order: `default` (when missing or null; used as
//! is), `count`, `join`, `multiply`, `divide`, `add`, `round`, `lookup`,
//! `format`/`strftime` (with `decimals`), `truncate`, `prefix`/`suffix`.
//! See docs/custom-widgets.md.

use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, TimeZone, Utc};
use serde_json::{Map, Value as Json};

const MAX_ERRORS: usize = 20;

#[derive(Clone, Debug, PartialEq)]
pub struct DataMap {
    pub entries: Vec<(String, Rule)>,
}

/// An RFC 6901 JSON Pointer: "" is the whole value, "/a/0/b~1c" is
/// `a`, then item 0, then key `b/c`.
#[derive(Clone, Debug, PartialEq)]
pub struct Pointer {
    text: String,
    tokens: Vec<String>,
}

impl Pointer {
    pub fn parse(text: &str) -> Result<Pointer, String> {
        if text.is_empty() {
            return Ok(Pointer { text: String::new(), tokens: Vec::new() });
        }
        let Some(rest) = text.strip_prefix('/') else {
            return Err(format!("\"{text}\" is not a JSON Pointer: it must start with / (e.g. \"/items/0/title\"), or be \"\" for the whole value"));
        };
        let mut tokens = Vec::new();
        for raw in rest.split('/') {
            let mut token = String::new();
            let mut chars = raw.chars();
            while let Some(c) = chars.next() {
                if c == '~' {
                    match chars.next() {
                        Some('0') => token.push('~'),
                        Some('1') => token.push('/'),
                        _ => return Err(format!("\"{text}\" has a ~ that isn't ~0 (for ~) or ~1 (for /)")),
                    }
                } else {
                    token.push(c);
                }
            }
            tokens.push(token);
        }
        Ok(Pointer { text: text.to_string(), tokens })
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// The value it points at, or how far it got: the number of tokens
    /// that matched and the value there.
    fn resolve<'a>(&self, node: &'a Json) -> Result<&'a Json, (usize, &'a Json)> {
        let mut current = node;
        for (depth, token) in self.tokens.iter().enumerate() {
            let next = match current {
                Json::Object(object) => object.get(token),
                Json::Array(items) => token.parse::<usize>().ok().filter(|_| !token.starts_with('+') && (token == "0" || !token.starts_with('0'))).and_then(|index| items.get(index)),
                _ => None,
            };
            match next {
                Some(next) => current = next,
                None => return Err((depth, current)),
            }
        }
        Ok(current)
    }

    fn prefix(&self, depth: usize) -> String {
        self.tokens[..depth].iter().map(|token| format!("/{}", token.replace('~', "~0").replace('/', "~1"))).collect()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Piece {
    Literal(String),
    Path(Pointer),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Get {
    Path(Pointer),
    Value(Json),
    Text(Vec<Piece>),
    Concat { parts: Vec<Rule>, separator: String },
    Each { path: Pointer, limit: Option<usize>, fields: Vec<(String, Rule)>, item: Option<Box<Rule>> },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Format {
    Number,
    Bytes,
    /// "3h ago", "in 2d", "just now".
    Ago,
    /// "3h", the compact form of `Ago`.
    Age,
    Date,
    Time,
    DateTime,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Steps {
    default: Option<Json>,
    count: bool,
    join: Option<String>,
    multiply: Option<f64>,
    divide: Option<f64>,
    add: Option<f64>,
    round: Option<u32>,
    lookup: Option<Map<String, Json>>,
    format: Option<Format>,
    strftime: Option<String>,
    decimals: Option<u32>,
    truncate: Option<usize>,
    prefix: Option<String>,
    suffix: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    pub get: Get,
    steps: Steps,
}

/// A mistake in the `map` of widget.json: where (keys from the manifest's
/// root, for a line number), what and the fix.
#[derive(Clone, Debug, PartialEq)]
pub struct SpecProblem {
    pub at: Vec<String>,
    pub message: String,
    pub fix: String,
}

const GETTERS: &[&str] = &["path", "value", "text", "concat", "each"];
pub const RULE_KEYS: &[&str] = &[
    "path", "value", "text", "concat", "separator", "each", "limit", "fields", "item", "default", "count", "join", "multiply", "divide", "add", "round",
    "lookup", "format", "strftime", "decimals", "truncate", "prefix", "suffix",
];
const FORMATS: &[&str] = &["number", "bytes", "ago", "age", "date", "time", "datetime"];

/// Reads `map` from the manifest. Problems carry the key path for locating.
pub fn parse(value: &Json, problems: &mut Vec<SpecProblem>) -> Option<DataMap> {
    let Some(object) = value.as_object() else {
        problems.push(SpecProblem {
            at: vec!["map".into()],
            message: "\"map\" must be an object of property names to rules".into(),
            fix: "Write \"map\": { \"subtitle\": \"/title\", \"items\": { \"each\": \"/results\", \"fields\": { \"text\": \"/name\" } } }.".into(),
        });
        return None;
    };
    let before = problems.len();
    let mut entries = Vec::new();
    for (key, rule) in object {
        let at = vec!["map".to_string(), key.clone()];
        if let Some(rule) = parse_rule(rule, &at, &format!("map.{key}"), problems) {
            entries.push((key.clone(), rule));
        }
    }
    (problems.len() == before).then_some(DataMap { entries })
}

fn parse_rule(value: &Json, at: &[String], label: &str, problems: &mut Vec<SpecProblem>) -> Option<Rule> {
    let mut problem = |message: String, fix: &str| problems.push(SpecProblem { at: at.to_vec(), message, fix: fix.to_string() });
    let object = match value {
        Json::String(text) => {
            return match Pointer::parse(text) {
                Ok(pointer) => Some(Rule { get: Get::Path(pointer), steps: Steps::default() }),
                Err(why) => {
                    problem(
                        format!("{label}: {why}"),
                        "A string rule is a JSON Pointer into the data (\"/items/0/title\"). For fixed text write { \"value\": \"...\" }; to mix text and values write { \"text\": \"{/count} new\" }.",
                    );
                    None
                }
            };
        }
        Json::Object(object) => object,
        other => {
            problem(
                format!("{label} is {}; a rule is a JSON Pointer string or an object", super::mapping::kind(other)),
                "Write a path such as \"/title\", or { \"value\": ... } for a fixed value.",
            );
            return None;
        }
    };
    for key in object.keys() {
        if !RULE_KEYS.contains(&key.as_str()) {
            let suggestion = super::manifest::closest(key, RULE_KEYS).map(|known| format!("Did you mean \"{known}\"? ")).unwrap_or_default();
            problem(format!("{label}: unknown key \"{key}\""), &format!("{suggestion}A rule takes: {}.", RULE_KEYS.join(", ")));
        }
    }
    let getters: Vec<&str> = GETTERS.iter().copied().filter(|getter| object.contains_key(*getter)).collect();
    if getters.len() != 1 {
        let message = if getters.is_empty() { format!("{label} has none of {}", GETTERS.join(", ")) } else { format!("{label} has both {}", getters.join(" and ")) };
        problem(message, "Give each rule exactly one of: path (a JSON Pointer), value (a fixed value), text (\"{/a} and {/b}\"), concat (a list of rules) or each (an array of objects).");
        return None;
    }
    let pointer = |key: &str, problems: &mut Vec<SpecProblem>| -> Option<Pointer> {
        match object.get(key) {
            Some(Json::String(text)) => match Pointer::parse(text) {
                Ok(pointer) => Some(pointer),
                Err(why) => {
                    problems.push(SpecProblem { at: at.to_vec(), message: format!("{label}.{key}: {why}"), fix: "Use a JSON Pointer such as \"/items\".".into() });
                    None
                }
            },
            _ => {
                problems.push(SpecProblem { at: at.to_vec(), message: format!("{label}.{key} must be a JSON Pointer string"), fix: "Use a JSON Pointer such as \"/items\".".into() });
                None
            }
        }
    };
    let before = problems.len();
    let get = match getters[0] {
        "path" => Get::Path(pointer("path", problems)?),
        "value" => Get::Value(object["value"].clone()),
        "text" => match object["text"].as_str().map(parse_text) {
            Some(Ok(pieces)) => Get::Text(pieces),
            Some(Err(why)) => {
                problems.push(SpecProblem { at: at.to_vec(), message: format!("{label}.text: {why}"), fix: "Put JSON Pointers in braces: \"{/points} points\"; write {{ and }} for literal braces.".into() });
                return None;
            }
            None => {
                problems.push(SpecProblem { at: at.to_vec(), message: format!("{label}.text must be a string"), fix: "Write \"text\": \"{/points} points\".".into() });
                return None;
            }
        },
        "concat" => {
            let Some(list) = object["concat"].as_array() else {
                problems.push(SpecProblem { at: at.to_vec(), message: format!("{label}.concat must be an array of rules"), fix: "Write \"concat\": [\"/repo\", { \"path\": \"/updated\", \"format\": \"age\" }], \"separator\": \" · \".".into() });
                return None;
            };
            let parts: Vec<Rule> = list.iter().enumerate().filter_map(|(index, part)| parse_rule(part, at, &format!("{label}.concat[{index}]"), problems)).collect();
            let separator = object.get("separator").and_then(Json::as_str).unwrap_or("").to_string();
            Get::Concat { parts, separator }
        }
        _ => {
            let path = pointer("each", problems)?;
            let limit = match object.get("limit") {
                None => None,
                Some(value) => match value.as_u64() {
                    Some(limit) if limit > 0 => Some(limit as usize),
                    _ => {
                        problems.push(SpecProblem { at: at.to_vec(), message: format!("{label}.limit must be a whole number above 0"), fix: "Write \"limit\": 20.".into() });
                        None
                    }
                },
            };
            let mut fields = Vec::new();
            if let Some(value) = object.get("fields") {
                match value.as_object() {
                    Some(map) => {
                        for (field, rule) in map {
                            let mut field_at = at.to_vec();
                            field_at.push(field.clone());
                            if let Some(rule) = parse_rule(rule, &field_at, &format!("{label}.fields.{field}"), problems) {
                                fields.push((field.clone(), rule));
                            }
                        }
                    }
                    None => problems.push(SpecProblem { at: at.to_vec(), message: format!("{label}.fields must be an object"), fix: "Write \"fields\": { \"title\": \"/title\" }: struct field names to rules, relative to each element.".into() }),
                }
            }
            let item = match object.get("item") {
                Some(rule) => parse_rule(rule, at, &format!("{label}.item"), problems).map(Box::new),
                None => None,
            };
            if !fields.is_empty() && item.is_some() {
                problems.push(SpecProblem { at: at.to_vec(), message: format!("{label} has both fields and item"), fix: "Use fields for a list of structs, item for a list of plain values.".into() });
            }
            Get::Each { path, limit, fields, item }
        }
    };
    for (key, belongs) in [("separator", "concat"), ("limit", "each"), ("fields", "each"), ("item", "each")] {
        if object.contains_key(key) && getters[0] != belongs {
            problems.push(SpecProblem { at: at.to_vec(), message: format!("{label}.{key} only applies to {belongs}"), fix: "Remove it.".into() });
        }
    }
    let steps = parse_steps(object, at, label, problems);
    (problems.len() == before).then_some(Rule { get, steps })
}

fn parse_text(text: &str) -> Result<Vec<Piece>, String> {
    let mut pieces = Vec::new();
    let mut literal = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                literal.push('{');
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                literal.push('}');
            }
            '{' => {
                let mut inner = String::new();
                loop {
                    match chars.next() {
                        Some('}') => break,
                        Some(c) => inner.push(c),
                        None => return Err(format!("\"{text}\" has a {{ without a closing }}")),
                    }
                }
                if !literal.is_empty() {
                    pieces.push(Piece::Literal(std::mem::take(&mut literal)));
                }
                pieces.push(Piece::Path(Pointer::parse(inner.trim())?));
            }
            '}' => return Err(format!("\"{text}\" has a }} without an opening {{ (write }}}} for a literal one)")),
            c => literal.push(c),
        }
    }
    if !literal.is_empty() {
        pieces.push(Piece::Literal(literal));
    }
    Ok(pieces)
}

fn parse_steps(object: &Map<String, Json>, at: &[String], label: &str, problems: &mut Vec<SpecProblem>) -> Steps {
    let mut issues: Vec<(String, String)> = Vec::new();
    let mut bad = |key: &str, what: &str, example: &str| issues.push((format!("{label}.{key} must be {what}"), format!("Write \"{key}\": {example}.")));
    let mut steps = Steps { default: object.get("default").cloned(), ..Steps::default() };
    match object.get("count") {
        None | Some(Json::Bool(false)) => {}
        Some(Json::Bool(true)) => steps.count = true,
        Some(_) => bad("count", "true", "true"),
    }
    for (key, slot) in [("join", &mut steps.join), ("prefix", &mut steps.prefix), ("suffix", &mut steps.suffix)] {
        match object.get(key) {
            None => {}
            Some(Json::String(text)) => *slot = Some(text.clone()),
            Some(_) => bad(key, "a string", "\" \""),
        }
    }
    for (key, slot) in [("multiply", &mut steps.multiply), ("divide", &mut steps.divide), ("add", &mut steps.add)] {
        match object.get(key).map(Json::as_f64) {
            None => {}
            Some(Some(number)) if number.is_finite() && !(key == "divide" && number == 0.0) => *slot = Some(number),
            Some(_) => bad(key, "a number (not 0 for divide)", "1024"),
        }
    }
    let small = |key: &str, max: u64, bad: &mut dyn FnMut(&str, &str, &str)| match object.get(key) {
        None => None,
        Some(value) => match value.as_u64() {
            Some(n) if n <= max => Some(n),
            _ => {
                bad(key, &format!("a whole number from 0 to {max}"), "1");
                None
            }
        },
    };
    steps.round = small("round", 6, &mut bad).map(|n| n as u32);
    steps.decimals = small("decimals", 6, &mut bad).map(|n| n as u32);
    steps.truncate = match small("truncate", 10_000, &mut bad) {
        Some(0) => {
            bad("truncate", "at least 1", "40");
            None
        }
        other => other.map(|n| n as usize),
    };
    match object.get("lookup") {
        None => {}
        Some(Json::Object(table)) => steps.lookup = Some(table.clone()),
        Some(_) => bad("lookup", "an object from values to results", "{ \"open\": 1, \"closed\": 0 }"),
    }
    match object.get("format") {
        None => {}
        Some(Json::String(name)) => {
            steps.format = match name.as_str() {
                "number" => Some(Format::Number),
                "bytes" => Some(Format::Bytes),
                "ago" => Some(Format::Ago),
                "age" => Some(Format::Age),
                "date" => Some(Format::Date),
                "time" => Some(Format::Time),
                "datetime" => Some(Format::DateTime),
                other => {
                    issues.push((
                        format!("{label}.format \"{other}\" is not a format"),
                        format!("Use one of {} (or \"strftime\": \"%a %H:%M\" for a date pattern of your own).", FORMATS.join(", ")),
                    ));
                    None
                }
            }
        }
        Some(_) => issues.push((format!("{label}.format must be a string"), "Write \"format\": \"ago\".".into())),
    }
    match object.get("strftime") {
        None => {}
        Some(Json::String(pattern)) => {
            if steps.format.is_some() {
                issues.push((format!("{label} has both format and strftime"), "Keep one.".into()));
            } else if pattern.is_empty() || chrono::format::StrftimeItems::new(pattern).any(|item| matches!(item, chrono::format::Item::Error)) {
                issues.push((
                    format!("{label}.strftime \"{pattern}\" is not a valid date pattern"),
                    "Use strftime codes, e.g. \"%a %d %b\" (Mon 07 Dec) or \"%H:%M\"; see https://docs.rs/chrono/latest/chrono/format/strftime/.".into(),
                ));
            } else {
                steps.strftime = Some(pattern.clone());
            }
        }
        Some(_) => issues.push((format!("{label}.strftime must be a string"), "Write \"strftime\": \"%a %H:%M\".".into())),
    }
    if steps.decimals.is_some() && steps.format != Some(Format::Number) {
        issues.push((format!("{label}.decimals only applies to \"format\": \"number\""), "Add \"format\": \"number\", or use \"round\" for a number.".into()));
    }
    problems.extend(issues.into_iter().map(|(message, fix)| SpecProblem { at: at.to_vec(), message, fix }));
    steps
}
/// What `apply` needs besides the data.
pub struct Context {
    pub now: DateTime<Local>,
    pub hour24: bool,
}

impl Context {
    pub fn now(hour24: bool) -> Context {
        Context { now: Local::now(), hour24 }
    }
}

/// A rule that didn't fit the data. `key` is where in the result (as the
/// typed mapping names it: `stories[3].age`), `message` names the JSON
/// Pointer in the data and what was found there.
#[derive(Clone, Debug, PartialEq)]
pub struct MapError {
    pub key: String,
    pub message: String,
    pub fix: String,
}

/// The data, reshaped; errors (at most 20) mean the result is incomplete.
pub fn apply(map: &DataMap, data: &Json, context: &Context) -> (Json, Vec<MapError>) {
    let mut run = Run { context, root: data, errors: Vec::new(), repeats: Vec::new() };
    let mut out = Map::new();
    for (key, rule) in &map.entries {
        if let Some(value) = run.rule(rule, data, "", key) {
            out.insert(key.clone(), value);
        }
    }
    let errors = run.errors.into_iter().zip(run.repeats).map(|(mut error, more)| {
        if more > 0 {
            error.message.push_str(&format!(" (and the same for {more} more item{})", if more == 1 { "" } else { "s" }));
        }
        error
    });
    (Json::Object(out), errors.collect())
}

struct Run<'a> {
    context: &'a Context,
    root: &'a Json,
    errors: Vec<MapError>,
    /// Further failures like rrors[i] (other list items).
    repeats: Vec<usize>,
}

/// The result of a getter: absent (the path matched nothing) is not null.
enum Got {
    Missing(String),
    Value(Json),
}

impl Run<'_> {
    /// The same rule failing for many list items is reported once, with a count.
    fn fail(&mut self, key: &str, message: String, fix: &str) {
        let shape = |text: &str| text.split(|c: char| c.is_ascii_digit()).filter(|part| !part.is_empty()).collect::<Vec<_>>().join("#");
        let (key_shape, message_shape) = (shape(key), shape(&message));
        if let Some(index) = self.errors.iter().position(|error| shape(&error.key) == key_shape && shape(&error.message) == message_shape) {
            self.repeats[index] += 1;
            return;
        }
        if self.errors.len() < MAX_ERRORS {
            self.errors.push(MapError { key: key.to_string(), message, fix: fix.to_string() });
            self.repeats.push(0);
        }
    }

    /// `base` is the JSON Pointer of `node` in the document, for messages.
    fn rule(&mut self, rule: &Rule, node: &Json, base: &str, key: &str) -> Option<Json> {
        let got = match &rule.get {
            Get::Path(pointer) => self.lookup(pointer, node, base),
            Get::Value(value) => Got::Value(value.clone()),
            Get::Text(pieces) => {
                let mut text = String::new();
                for piece in pieces {
                    match piece {
                        Piece::Literal(literal) => text.push_str(literal),
                        Piece::Path(pointer) => match self.lookup(pointer, node, base) {
                            Got::Value(value) => match to_text(&value) {
                                Some(part) => text.push_str(&part),
                                None => {
                                    self.fail(key, format!("{base}{} is {}, which can't go into text", pointer.as_str(), describe(&value)), "Point at a string, number or boolean, or use \"count\": true in a rule of its own.");
                                    return None;
                                }
                            },
                            Got::Missing(why) => {
                                self.fail(key, why, &self.missing_fix());
                                return None;
                            }
                        },
                    }
                }
                Got::Value(Json::String(text))
            }
            Get::Concat { parts, separator } => {
                let mut pieces = Vec::new();
                for (index, part) in parts.iter().enumerate() {
                    let value = self.rule(part, node, base, &format!("{key} (concat[{index}])"))?;
                    match to_text(&value) {
                        Some(text) if !text.is_empty() => pieces.push(text),
                        Some(_) => {}
                        None => {
                            self.fail(key, format!("concat[{index}] gave {}, which can't go into text", describe(&value)), "Each part must give a string, number or boolean.");
                            return None;
                        }
                    }
                }
                Got::Value(Json::String(pieces.join(separator)))
            }
            Get::Each { path, limit, fields, item } => match self.lookup(path, node, base) {
                Got::Missing(why) => Got::Missing(why),
                Got::Value(Json::Null) => Got::Value(Json::Array(Vec::new())),
                Got::Value(Json::Array(items)) => {
                    let mut out = Vec::new();
                    let mut failed = false;
                    for (index, element) in items.iter().take(limit.unwrap_or(usize::MAX)).enumerate() {
                        let element_base = format!("{base}{}/{index}", path.as_str());
                        let element_key = format!("{key}[{index}]");
                        let mapped = if !fields.is_empty() {
                            let mut object = Map::new();
                            for (field, rule) in fields {
                                match self.rule(rule, element, &element_base, &format!("{element_key}.{field}")) {
                                    Some(value) => {
                                        object.insert(field.clone(), value);
                                    }
                                    None => failed = true,
                                }
                            }
                            Some(Json::Object(object))
                        } else if let Some(item) = item {
                            self.rule(item, element, &element_base, &element_key)
                        } else {
                            Some(element.clone())
                        };
                        match mapped {
                            Some(value) => out.push(value),
                            None => failed = true,
                        }
                        if self.errors.len() >= MAX_ERRORS {
                            break;
                        }
                    }
                    if failed {
                        return None;
                    }
                    Got::Value(Json::Array(out))
                }
                Got::Value(other) => {
                    self.fail(key, format!("each: {base}{} is {}, not an array", path.as_str(), describe(&other)), "Point \"each\" at the array of items (e.g. \"/results\"); check the response with `dwell widget check --save response.json`.");
                    return None;
                }
            },
        };
        let value = match got {
            Got::Missing(why) => match &rule.steps.default {
                Some(default) => return Some(default.clone()),
                None => {
                    let fix = self.missing_fix();
                    self.fail(key, why, &fix);
                    return None;
                }
            },
            Got::Value(Json::Null) => match &rule.steps.default {
                Some(default) => return Some(default.clone()),
                None => return Some(Json::Null),
            },
            Got::Value(value) => value,
        };
        let at = match &rule.get {
            Get::Path(pointer) => format!("{base}{}", pointer.as_str()),
            _ => key.to_string(),
        };
        match self.steps(&rule.steps, value, &at) {
            Ok(value) => Some(value),
            Err((message, fix)) => {
                self.fail(key, message, &fix);
                None
            }
        }
    }

    fn lookup(&self, pointer: &Pointer, node: &Json, base: &str) -> Got {
        match pointer.resolve(node) {
            Ok(value) => Got::Value(value.clone()),
            Err((depth, found)) => {
                let full = format!("{base}{}", pointer.as_str());
                let reached = format!("{base}{}", pointer.prefix(depth));
                let place = if reached.is_empty() { "the data".to_string() } else { reached };
                let mut message = format!("{full} matches nothing: {place} is {}", describe(found));
                if let Some(said) = api_message(self.root) {
                    message.push_str(&format!(". The response says: {said}"));
                }
                Got::Missing(message)
            }
        }
    }

    fn missing_fix(&self) -> String {
        "Check the path against the data (`dwell widget check <widget> --save response.json` writes it to a file); paths are JSON Pointers, relative to each element inside \"each\". Add \"default\": ... if it may be absent.".to_string()
    }

    fn steps(&self, steps: &Steps, mut value: Json, at: &str) -> Result<Json, (String, String)> {
        if steps.count {
            value = Json::from(match &value {
                Json::Array(items) => items.len(),
                Json::Object(object) => object.len(),
                Json::String(text) => text.chars().count(),
                other => return Err((format!("count: {at} is {}; count needs an array, object or string", describe(other)), "Point at the array to count.".into())),
            });
        }
        if let Some(separator) = &steps.join {
            let Json::Array(items) = &value else {
                return Err((format!("join: {at} is {}, not an array", describe(&value)), "Point at an array of strings or numbers.".into()));
            };
            let mut parts = Vec::new();
            for item in items {
                match to_text(item) {
                    Some(text) => parts.push(text),
                    None => return Err((format!("join: {at} holds {}; join needs strings or numbers", describe(item)), "Use \"each\" with \"item\" to pick a value from each element first.".into())),
                }
            }
            value = Json::String(parts.join(separator));
        }
        let arithmetic = [("multiply", steps.multiply), ("divide", steps.divide), ("add", steps.add)];
        if arithmetic.iter().any(|(_, operand)| operand.is_some()) || steps.round.is_some() {
            let name = arithmetic.iter().find(|(_, operand)| operand.is_some()).map_or("round", |(name, _)| *name);
            let Some(mut number) = as_number(&value) else {
                return Err((format!("{name}: {at} is {}, not a number", describe(&value)), "Point at a number (numbers in quotes are read as numbers too).".into()));
            };
            if let Some(by) = steps.multiply {
                number *= by;
            }
            if let Some(by) = steps.divide {
                number /= by;
            }
            if let Some(by) = steps.add {
                number += by;
            }
            if let Some(places) = steps.round {
                let scale = 10f64.powi(places as i32);
                number = (number * scale).round() / scale;
            }
            value = number_json(number);
        }
        if let Some(table) = &steps.lookup {
            let key = lookup_key(&value);
            value = match table.get(&key) {
                Some(found) => found.clone(),
                None => match &steps.default {
                    Some(default) => default.clone(),
                    None => {
                        let known: Vec<&str> = table.keys().map(String::as_str).collect();
                        return Err((
                            format!("lookup: {at} is {}, which the lookup table doesn't list (it has {})", clip(&key, 40), known.join(", ")),
                            "Add it to \"lookup\", or give a \"default\".".into(),
                        ));
                    }
                },
            };
        }
        if let Some(format) = steps.format {
            value = Json::String(self.format(format, &value, steps.decimals.unwrap_or(0), at)?);
        }
        if let Some(pattern) = &steps.strftime {
            let time = as_time(&value).ok_or_else(|| date_error("strftime", at, &value))?;
            value = Json::String(time.format(pattern).to_string());
        }
        if let Some(max) = steps.truncate {
            let text = to_text(&value).ok_or_else(|| (format!("truncate: {at} is {}, not text", describe(&value)), "Point at a string.".to_string()))?;
            value = Json::String(if text.chars().count() > max { text.chars().take(max.saturating_sub(1)).chain(std::iter::once('…')).collect() } else { text });
        }
        if steps.prefix.is_some() || steps.suffix.is_some() {
            let text = to_text(&value).ok_or_else(|| (format!("prefix/suffix: {at} is {}, not text", describe(&value)), "Point at a string or number.".to_string()))?;
            value = Json::String(format!("{}{text}{}", steps.prefix.as_deref().unwrap_or(""), steps.suffix.as_deref().unwrap_or("")));
        }
        Ok(value)
    }

    fn format(&self, format: Format, value: &Json, decimals: u32, at: &str) -> Result<String, (String, String)> {
        format_value(format, value, decimals, self.context, at)
    }
}

/// One of the map's formats, also offered to widget scripts. `at` names
/// the value in errors.
pub fn format_value(format: Format, value: &Json, decimals: u32, context: &Context, at: &str) -> Result<String, (String, String)> {
    {
        let number = || as_number(value).ok_or_else(|| (format!("format: {at} is {}, not a number", describe(value)), "Point at a number.".to_string()));
        let time = || as_time(value).ok_or_else(|| date_error("format", at, value));
        let now = context.now;
        let clock = if context.hour24 { "%H:%M" } else { "%-I:%M %p" };
        Ok(match format {
            Format::Number => group(number()?, decimals),
            Format::Bytes => bytes(number()?),
            Format::Ago => {
                let then = time()?;
                let seconds = (now - then).num_seconds();
                match age(seconds.abs()) {
                    None => "just now".to_string(),
                    Some(span) if seconds < 0 => format!("in {span}"),
                    Some(span) => format!("{span} ago"),
                }
            }
            Format::Age => age((now - time()?).num_seconds().abs()).unwrap_or_else(|| "now".to_string()),
            Format::Date => day(time()?, now),
            Format::Time => time()?.format(clock).to_string(),
            Format::DateTime => {
                let then = time()?;
                format!("{} {}", day(then, now), then.format(clock))
            }
        })
    }
}

fn day(then: DateTime<Local>, now: DateTime<Local>) -> String {
    use chrono::Datelike;
    if then.year() == now.year() {
        then.format("%a %-d %b").to_string()
    } else {
        then.format("%-d %b %Y").to_string()
    }
}

/// "5m", "3h", "2d", "4mo", "2y"; `None` under a minute.
fn age(seconds: i64) -> Option<String> {
    let minutes = seconds / 60;
    let hours = minutes / 60;
    let days = hours / 24;
    Some(match () {
        _ if minutes < 1 => return None,
        _ if minutes < 60 => format!("{minutes}m"),
        _ if hours < 48 => format!("{hours}h"),
        _ if days < 60 => format!("{days}d"),
        _ if days < 730 => format!("{}mo", days / 30),
        _ => format!("{}y", days / 365),
    })
}

/// "12,345.6": thousands grouped, `decimals` places.
fn group(number: f64, decimals: u32) -> String {
    let text = format!("{:.*}", decimals as usize, number.abs());
    let (whole, fraction) = text.split_once('.').map_or((text.as_str(), None), |(whole, fraction)| (whole, Some(fraction)));
    let mut grouped = String::new();
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    let sign = if number < 0.0 && text.trim_start_matches(['0', '.']).len() > 0 { "-" } else { "" };
    match fraction {
        Some(fraction) => format!("{sign}{grouped}.{fraction}"),
        None => format!("{sign}{grouped}"),
    }
}

/// Binary units as Windows shows them: "512 B", "4.5 GB", "91 GB", "1.1 TB".
fn bytes(number: f64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut value = number.abs();
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let sign = if number < 0.0 { "-" } else { "" };
    if unit == 0 || value >= 10.0 {
        format!("{sign}{} {}", value.round() as i64, UNITS[unit])
    } else {
        format!("{sign}{:.1} {}", value, UNITS[unit])
    }
}

fn date_error(step: &str, at: &str, value: &Json) -> (String, String) {
    (
        format!("{step}: {at} is {}, not a date", describe(value)),
        "Point at an ISO-8601 date (\"2026-12-07T08:30:00Z\", \"2026-12-07\") or a unix time in seconds or milliseconds.".to_string(),
    )
}

/// ISO-8601 text (with an offset, or UTC when it has none; a date alone is
/// local midnight) or a unix time (seconds, or milliseconds when larger
/// than any plausible seconds value).
pub fn as_time(value: &Json) -> Option<DateTime<Local>> {
    let from_number = |number: f64| {
        let millis = if number.abs() > 1e11 { number } else { number * 1000.0 };
        Utc.timestamp_millis_opt(millis as i64).single().map(|time| time.with_timezone(&Local))
    };
    match value {
        Json::Number(number) => from_number(number.as_f64()?),
        Json::String(text) => {
            let text = text.trim();
            if let Ok(time) = DateTime::parse_from_rfc3339(text) {
                return Some(time.with_timezone(&Local));
            }
            for pattern in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M"] {
                if let Ok(naive) = NaiveDateTime::parse_from_str(text, pattern) {
                    return Some(Utc.from_utc_datetime(&naive).with_timezone(&Local));
                }
            }
            if let Ok(date) = NaiveDate::parse_from_str(text, "%Y-%m-%d") {
                return Local.from_local_datetime(&date.and_hms_opt(0, 0, 0)?).earliest();
            }
            text.parse::<f64>().ok().and_then(from_number)
        }
        _ => None,
    }
}

fn as_number(value: &Json) -> Option<f64> {
    match value {
        Json::Number(number) => number.as_f64(),
        Json::String(text) => text.trim().parse::<f64>().ok().filter(|number| number.is_finite()),
        _ => None,
    }
}

fn number_json(number: f64) -> Json {
    if number.fract() == 0.0 && number.abs() < 9e15 {
        Json::from(number as i64)
    } else {
        serde_json::Number::from_f64(number).map_or(Json::Null, Json::Number)
    }
}

fn lookup_key(value: &Json) -> String {
    match value {
        Json::Null => "null".into(),
        other => to_text(other).unwrap_or_else(|| other.to_string()),
    }
}

/// Text of a scalar; `None` for arrays and objects.
pub fn to_text(value: &Json) -> Option<String> {
    match value {
        Json::String(text) => Some(text.clone()),
        Json::Number(number) => Some(match number.as_f64() {
            Some(float) if float.fract() == 0.0 && float.abs() < 1e15 => format!("{}", float as i64),
            _ => number.to_string(),
        }),
        Json::Bool(flag) => Some(flag.to_string()),
        Json::Null => Some(String::new()),
        _ => None,
    }
}

/// What a value is, for messages: `an object with keys a, b, c`.
pub fn describe(value: &Json) -> String {
    match value {
        Json::Object(object) if object.is_empty() => "an empty object".into(),
        Json::Object(object) => {
            let keys: Vec<&str> = object.keys().take(8).map(String::as_str).collect();
            let more = if object.len() > 8 { format!(" (+{} more)", object.len() - 8) } else { String::new() };
            format!("an object with keys {}{more}", keys.join(", "))
        }
        Json::Array(items) if items.is_empty() => "an empty array".into(),
        Json::Array(items) => format!("an array of {} item{}", items.len(), if items.len() == 1 { "" } else { "s" }),
        Json::String(text) => format!("the string \"{}\"", clip(text, 50)),
        Json::Number(number) => format!("the number {number}"),
        Json::Bool(flag) => format!("{flag}"),
        Json::Null => "null".into(),
    }
}

/// An API's own error text at the top of its response, if it has one:
/// `{"message": ...}`, `{"error": ...}`, `{"errors": [{"message": ...}]}`.
pub fn api_message(root: &Json) -> Option<String> {
    let object = root.as_object()?;
    let text = |value: &Json| value.as_str().map(str::to_string).or_else(|| value.get("message").and_then(Json::as_str).map(str::to_string));
    object
        .get("errors")
        .and_then(Json::as_array)
        .and_then(|errors| errors.first())
        .and_then(text)
        .or_else(|| object.get("error").and_then(text))
        .or_else(|| object.get("message").and_then(Json::as_str).map(str::to_string))
        .map(|said| clip(&said, 160))
}

fn clip(text: &str, max: usize) -> String {
    super::runner::clip(text, max)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn map(spec: Json) -> DataMap {
        let mut problems = Vec::new();
        let parsed = parse(&spec, &mut problems);
        assert!(problems.is_empty(), "{problems:?}");
        parsed.unwrap()
    }

    fn context() -> Context {
        Context { now: Utc.with_ymd_and_hms(2026, 12, 7, 12, 0, 0).unwrap().with_timezone(&Local), hour24: true }
    }

    fn run(spec: Json, data: Json) -> (Json, Vec<MapError>) {
        apply(&map(spec), &data, &context())
    }

    #[test]
    fn pointers_follow_rfc_6901() {
        let data = json!({ "a/b": { "m~n": [10, 20] }, "": 1 });
        assert_eq!(Pointer::parse("/a~1b/m~0n/1").unwrap().resolve(&data), Ok(&json!(20)));
        assert_eq!(Pointer::parse("").unwrap().resolve(&data), Ok(&data));
        assert_eq!(Pointer::parse("/").unwrap().resolve(&data), Ok(&json!(1)));
        assert!(Pointer::parse("a/b").is_err());
        assert!(Pointer::parse("/a~2").is_err());
        // Leading zeros and signs are not array indexes.
        assert!(Pointer::parse("/a~1b/m~0n/01").unwrap().resolve(&data).is_err());
    }

    #[test]
    fn a_list_of_structs_with_renamed_fields_and_transforms() {
        let data = json!({ "hits": [
            { "objectID": "1", "title": "First", "points": 412, "created_at_i": 1_796_601_600, "url": null },
            { "objectID": "2", "title": "Second", "points": 7, "created_at_i": 1_796_608_800, "url": "https://example.org" },
            { "objectID": "3", "title": "Third", "points": 1, "created_at_i": 1_796_608_800, "url": "x" }
        ] });
        let spec = json!({
            "subtitle": { "path": "/hits", "count": true, "prefix": "front page · ", "suffix": " stories" },
            "stories": { "each": "/hits", "limit": 2, "fields": {
                "id": "/objectID", "title": { "path": "/title", "truncate": 4 }, "points": "/points",
                "age": { "path": "/created_at_i", "format": "age" }, "url": { "path": "/url", "default": "" }
            } }
        });
        let (out, errors) = run(spec, data);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(out["subtitle"], "front page · 3 stories");
        assert_eq!(out["stories"].as_array().unwrap().len(), 2);
        assert_eq!(out["stories"][0]["title"], "Fir…");
        assert_eq!(out["stories"][0]["url"], "");
        assert_eq!(out["stories"][1]["points"], 7);
        let first_age = out["stories"][0]["age"].as_str().unwrap().to_string();
        assert!(first_age.ends_with('h') || first_age.ends_with('d'), "{first_age}");
    }

    #[test]
    fn missing_paths_name_the_pointer_and_what_was_there() {
        let data = json!({ "data": { "viewer": null, "items": [ { "name": "a" }, { "title": "b" } ] }, "errors": [ { "message": "Bad credentials" } ] });
        let (_, errors) = run(json!({ "who": "/data/user/login", "names": { "each": "/data/items", "fields": { "name": "/name" } } }), data);
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert_eq!(errors[0].key, "who");
        assert_eq!(errors[0].message, "/data/user/login matches nothing: /data is an object with keys viewer, items. The response says: Bad credentials");
        assert_eq!(errors[1].key, "names[1].name");
        assert!(errors[1].message.starts_with("/data/items/1/name matches nothing: /data/items/1 is an object with keys title"), "{}", errors[1].message);
        // null is not missing: it passes through (and maps to an empty value).
        let (out, errors) = run(json!({ "who": "/data/viewer" }), json!({ "data": { "viewer": null } }));
        assert!(errors.is_empty());
        assert_eq!(out["who"], Json::Null);
    }

    #[test]
    fn the_same_failure_in_every_item_is_reported_once() {
        let (_, errors) = run(json!({ "rows": { "each": "/items", "fields": { "t": "/title" } } }), json!({ "items": vec![json!({}); 12] }));
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].key, "rows[0].t");
        assert!(errors[0].message.ends_with("(and the same for 11 more items)"), "{}", errors[0].message);
    }

    #[test]
    fn text_concat_and_lookup() {
        let data = json!({ "n": 3, "repo": "a/b", "when": "2026-12-07T09:00:00Z", "state": "closed", "draft": true });
        let (out, errors) = run(
            json!({
                "line": { "text": "{/n} open in {/repo} {{x}}" },
                "meta": { "concat": ["/repo", { "path": "/missing", "default": "" }, { "path": "/n", "suffix": " PRs" }], "separator": " · " },
                "tone": { "path": "/state", "lookup": { "open": 1, "closed": 0 } },
                "other": { "path": "/state", "lookup": { "open": 1 }, "default": 4 },
                "flag": { "path": "/draft", "lookup": { "true": "DRAFT", "false": "" } }
            }),
            data,
        );
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(out["line"], "3 open in a/b {x}");
        assert_eq!(out["meta"], "a/b · 3 PRs");
        assert_eq!((out["tone"].clone(), out["other"].clone(), out["flag"].clone()), (json!(0), json!(4), json!("DRAFT")));
        let (_, errors) = run(json!({ "tone": { "path": "/state", "lookup": { "open": 1 } } }), json!({ "state": "merged" }));
        assert!(errors[0].message.contains("merged") && errors[0].message.contains("it has open"), "{errors:?}");
    }

    #[test]
    fn arithmetic_numbers_and_bytes() {
        let data = json!({ "k": 293.15, "free": 97_710_505_984u64, "size": "1048576", "big": 1234567.891 });
        let (out, errors) = run(
            json!({
                "c": { "path": "/k", "add": -273.15, "round": 1 },
                "gb": { "path": "/free", "divide": 1073741824, "round": 0, "suffix": " GB" },
                "human": { "path": "/free", "format": "bytes" },
                "mb": { "path": "/size", "format": "bytes" },
                "n": { "path": "/big", "format": "number", "decimals": 1 },
                "whole": { "path": "/big", "format": "number" }
            }),
            data,
        );
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(out["c"], json!(20));
        assert_eq!(out["gb"], "91 GB");
        assert_eq!(out["human"], "91 GB");
        assert_eq!(out["mb"], "1.0 MB");
        assert_eq!(out["n"], "1,234,567.9");
        assert_eq!(out["whole"], "1,234,568");
        assert_eq!(bytes(512.0), "512 B");
        assert_eq!(bytes(4.5 * 1024.0 * 1024.0 * 1024.0), "4.5 GB");
        assert_eq!(group(-1234.0, 0), "-1,234");
        let (_, errors) = run(json!({ "x": { "path": "/k", "multiply": 2 } }), json!({ "k": "warm" }));
        assert_eq!(errors[0].message, "multiply: /k is the string \"warm\", not a number");
    }

    #[test]
    fn dates_and_relative_times() {
        let data = json!({ "iso": "2026-12-07T09:00:00Z", "naive": "2026-12-07 11:30:00", "secs": 1_796_600_000, "ms": 1_796_600_000_000u64, "day": "2026-12-25", "soon": "2026-12-09T12:00:00+01:00", "bad": "yesterday" });
        let spec = json!({
            "ago": { "path": "/iso", "format": "ago" }, "age": { "path": "/iso", "format": "age" },
            "same": { "path": "/secs", "format": "datetime" }, "same-ms": { "path": "/ms", "format": "datetime" },
            "date": { "path": "/day", "format": "date" }, "future": { "path": "/soon", "format": "ago" },
            "custom": { "path": "/day", "strftime": "%d/%m" }
        });
        let (out, errors) = run(spec, data.clone());
        assert!(errors.is_empty(), "{errors:?}");
        assert!(out["ago"].as_str().unwrap().ends_with("h ago"), "{}", out["ago"]);
        assert!(!out["age"].as_str().unwrap().contains("ago"));
        assert_eq!(out["same"], out["same-ms"]);
        assert_eq!(out["date"], "Fri 25 Dec");
        assert!(out["future"].as_str().unwrap().starts_with("in "), "{}", out["future"]);
        assert_eq!(out["custom"], "25/12");
        let (_, errors) = run(json!({ "x": { "path": "/bad", "format": "time" } }), data);
        assert!(errors[0].message.contains("not a date") && errors[0].fix.contains("ISO-8601"));
        assert_eq!(age(30), None);
        assert_eq!(age(3 * 3600).as_deref(), Some("3h"));
        assert_eq!(age(90 * 86400).as_deref(), Some("3mo"));
    }

    #[test]
    fn join_count_and_plain_lists() {
        let data = json!({ "tags": ["a", "b", 3], "items": [ { "n": 1 }, { "n": 2 } ] });
        let (out, errors) = run(
            json!({ "tags": { "path": "/tags", "join": ", " }, "count": { "path": "/items", "count": true }, "ns": { "each": "/items", "item": "/n" }, "raw": { "each": "/tags" } }),
            data,
        );
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(out["tags"], "a, b, 3");
        assert_eq!(out["count"], 2);
        assert_eq!(out["ns"], json!([1, 2]));
        assert_eq!(out["raw"], json!(["a", "b", 3]));
    }

    #[test]
    fn spec_mistakes_are_caught_when_reading_the_manifest() {
        let spec = json!({
            "a": "title",
            "b": { "path": "/x", "fromat": "ago" },
            "c": { "path": "/x", "value": 1 },
            "d": { "path": "/x", "format": "relative" },
            "e": { "path": "/x", "strftime": "%Q" },
            "f": { "each": "/x", "fields": { "g": 3 } },
            "h": { "text": "{/x" },
            "i": { "path": "/x", "separator": "," }
        });
        let mut problems = Vec::new();
        assert!(parse(&spec, &mut problems).is_none());
        let messages: Vec<&str> = problems.iter().map(|problem| problem.message.as_str()).collect();
        for expected in ["map.a: \"title\" is not a JSON Pointer", "unknown key \"fromat\"", "map.c has both path and value", "\"relative\" is not a format", "not a valid date pattern", "map.f.fields.g is a number", "without a closing", "separator only applies to concat"] {
            assert!(messages.iter().any(|message| message.contains(expected)), "{expected} missing from {messages:#?}");
        }
        let typo = problems.iter().find(|problem| problem.message.contains("fromat")).unwrap();
        assert!(typo.fix.starts_with("Did you mean \"format\""), "{}", typo.fix);
        assert_eq!(problems.iter().find(|problem| problem.message.contains("fields.g")).unwrap().at, ["map", "f", "g"]);
    }
}
