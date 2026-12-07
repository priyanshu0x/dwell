//! JSON from a widget's data source onto the properties its Slint component
//! declares. Every mismatch names the JSON path, the type the property
//! expects and what arrived, so the script or the UI can be fixed.
//!
//! Rules (see docs/custom-widgets.md):
//! - the output is one JSON object; each key sets the `in` / `in-out`
//!   property of that name (`-` and `_` are the same, as in Slint);
//! - keys without a property are ignored, properties without a key keep
//!   their value;
//! - `null` means empty (`""`, 0, false, `[]`, a struct of defaults);
//! - numbers and booleans become text for `string` properties; nothing else
//!   is converted (a `"12"` string is not a number);
//! - a lone object where an array is expected becomes a one-item array
//!   (PowerShell unwraps one-item arrays), with a warning;
//! - colours are `"#rgb"`, `"#rrggbb"` or `"#rrggbbaa"`; images are file
//!   paths, relative to the widget folder or absolute.

use serde_json::Value as Json;
use slint::{Brush, Color, Image, ModelRc, SharedString, VecModel};
use slint_interpreter::{Struct, Value};
use std::path::Path;

/// A property's type, as far as data can reach it.
#[derive(Clone, Debug, PartialEq)]
pub enum PropType {
    String,
    /// `int`, `float`, `length`, `duration`, ...; `int` flags whole numbers.
    Number { int: bool },
    Bool,
    Color,
    Image,
    Array(Box<PropType>),
    Struct { name: String, fields: Vec<(String, PropType)> },
    Enum { name: String, values: Vec<String> },
    /// Anything data can't set (callbacks, component factories, ...).
    Other(String),
}

impl PropType {
    /// As written in Slint, for messages: `[{title: string, done: bool}]`.
    pub fn describe(&self) -> String {
        match self {
            PropType::String => "string".into(),
            PropType::Number { int: true } => "int".into(),
            PropType::Number { int: false } => "float".into(),
            PropType::Bool => "bool".into(),
            PropType::Color => "color".into(),
            PropType::Image => "image".into(),
            PropType::Array(item) => format!("[{}]", item.describe()),
            PropType::Struct { name, fields } => {
                let inner: Vec<String> = fields.iter().map(|(field, ty)| format!("{field}: {}", ty.describe())).collect();
                if name.is_empty() {
                    format!("{{{}}}", inner.join(", "))
                } else {
                    format!("{name} {{{}}}", inner.join(", "))
                }
            }
            PropType::Enum { name, .. } => name.clone(),
            PropType::Other(what) => what.clone(),
        }
    }

    /// An example JSON value of this type, for fixes and `check` reports.
    pub fn example(&self) -> Json {
        match self {
            PropType::String => Json::String("text".into()),
            PropType::Number { int: true } => serde_json::json!(3),
            PropType::Number { int: false } => serde_json::json!(0.5),
            PropType::Bool => Json::Bool(true),
            PropType::Color => Json::String("#a9dfad".into()),
            PropType::Image => Json::String("icon.png".into()),
            PropType::Array(item) => Json::Array(vec![item.example()]),
            PropType::Struct { fields, .. } => Json::Object(fields.iter().map(|(name, ty)| (name.clone(), ty.example())).collect()),
            PropType::Enum { values, .. } => Json::String(values.first().cloned().unwrap_or_default()),
            PropType::Other(_) => Json::Null,
        }
    }

    pub fn default_value(&self) -> Value {
        match self {
            PropType::String => Value::String(SharedString::new()),
            PropType::Number { .. } => Value::Number(0.0),
            PropType::Bool => Value::Bool(false),
            PropType::Color => Value::Brush(Brush::SolidColor(Color::from_argb_u8(0, 0, 0, 0))),
            PropType::Image => Value::Image(Image::default()),
            PropType::Array(_) => Value::Model(ModelRc::new(VecModel::<Value>::default())),
            PropType::Struct { fields, .. } => Value::Struct(fields.iter().map(|(name, ty)| (name.clone(), ty.default_value())).collect::<Struct>()),
            PropType::Enum { name, values } => Value::EnumerationValue(name.clone(), values.first().cloned().unwrap_or_default()),
            PropType::Other(_) => Value::Void,
        }
    }
}

/// One settable property of the component.
#[derive(Clone, Debug, PartialEq)]
pub struct PropSpec {
    pub name: String,
    pub ty: PropType,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mismatch {
    /// JSON path, e.g. `items[3].title`.
    pub path: String,
    pub message: String,
    pub fix: String,
    /// Warnings don't stop the data from being shown.
    pub warning: bool,
}

pub struct Mapped {
    pub values: Vec<(String, Value)>,
    pub problems: Vec<Mismatch>,
}

impl Mapped {
    pub fn errors(&self) -> impl Iterator<Item = &Mismatch> {
        self.problems.iter().filter(|problem| !problem.warning)
    }
}

const MAX_PROBLEMS: usize = 40;

pub fn same_name(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).all(|(x, y)| x == y || (x == b'_' && y == b'-') || (x == b'-' && y == b'_'))
}

/// Maps a whole data document. `folder` resolves relative image paths.
pub fn map(data: &Json, props: &[PropSpec], folder: &Path) -> Mapped {
    let mut mapper = Mapper { folder, problems: Vec::new() };
    let mut values = Vec::new();
    let Some(object) = data.as_object() else {
        mapper.problems.push(Mismatch {
            path: "(top level)".into(),
            message: format!("the data must be one JSON object, but it is {}", kind(data)),
            fix: "Print an object whose keys are your component's property names, e.g. {\"items\": [...], \"subtitle\": \"...\"}.".into(),
            warning: false,
        });
        return Mapped { values, problems: mapper.problems };
    };
    for (key, value) in object {
        match props.iter().find(|prop| same_name(&prop.name, key)) {
            Some(prop) => {
                if let PropType::Other(what) = &prop.ty {
                    mapper.error(key, format!("property \"{}\" has type {what}, which data can't set", prop.name), "Use string, int, float, bool, color, image, a struct or an array of those.");
                    continue;
                }
                if let Some(mapped) = mapper.value(value, &prop.ty, key) {
                    values.push((prop.name.clone(), mapped));
                }
            }
            None => {
                let known: Vec<&str> = props.iter().map(|prop| prop.name.as_str()).collect();
                mapper.warn(
                    key,
                    format!("\"{key}\" has no matching property, so it is ignored"),
                    if known.is_empty() {
                        "Declare it in the component: in property <string> name;".to_string()
                    } else {
                        format!("Declare `in property <...> {key};` on the component, or rename the key to one of: {}.", known.join(", "))
                    },
                );
            }
        }
    }
    Mapped { values, problems: mapper.problems }
}

struct Mapper<'a> {
    folder: &'a Path,
    problems: Vec<Mismatch>,
}

impl Mapper<'_> {
    fn error(&mut self, path: &str, message: impl Into<String>, fix: impl Into<String>) {
        if self.problems.len() < MAX_PROBLEMS {
            self.problems.push(Mismatch { path: path.into(), message: message.into(), fix: fix.into(), warning: false });
        }
    }

    fn warn(&mut self, path: &str, message: impl Into<String>, fix: impl Into<String>) {
        if self.problems.len() < MAX_PROBLEMS {
            self.problems.push(Mismatch { path: path.into(), message: message.into(), fix: fix.into(), warning: true });
        }
    }

    fn mismatch(&mut self, path: &str, ty: &PropType, got: &Json) {
        let example = serde_json::to_string(&ty.example()).unwrap_or_default();
        let mut fix = format!("Print a {} here, e.g. {}", ty.describe(), clip(&example, 120));
        if matches!(ty, PropType::Number { .. }) && got.is_string() {
            fix.push_str(" (a number without quotes; in PowerShell cast it: [int]$x or [double]$x)");
        }
        if matches!(ty, PropType::Array(_)) {
            fix.push_str(" (in PowerShell: ConvertTo-Json -InputObject @($list) -Depth 6)");
        }
        fix.push_str(", or change the property's type in the .slint file.");
        self.error(path, format!("expected {}, got {} {}", ty.describe(), kind(got), clip(&got.to_string(), 60)), fix);
    }

    fn value(&mut self, json: &Json, ty: &PropType, path: &str) -> Option<Value> {
        if json.is_null() {
            return Some(ty.default_value());
        }
        match ty {
            PropType::String => match json {
                Json::String(text) => Some(Value::String(text.as_str().into())),
                Json::Number(number) => Some(Value::String(format_number(number).into())),
                Json::Bool(flag) => Some(Value::String(flag.to_string().into())),
                _ => {
                    self.mismatch(path, ty, json);
                    None
                }
            },
            PropType::Number { .. } => match json.as_f64() {
                Some(number) => Some(Value::Number(number)),
                None => {
                    self.mismatch(path, ty, json);
                    None
                }
            },
            PropType::Bool => match json {
                Json::Bool(flag) => Some(Value::Bool(*flag)),
                _ => {
                    self.mismatch(path, ty, json);
                    None
                }
            },
            PropType::Color => match json.as_str().map(parse_color) {
                Some(Some(color)) => Some(Value::Brush(Brush::SolidColor(color))),
                _ => {
                    self.error(path, format!("expected a colour like \"#8db5ff\", got {}", clip(&json.to_string(), 40)), "Use \"#rgb\", \"#rrggbb\" or \"#rrggbbaa\".");
                    None
                }
            },
            PropType::Image => match json.as_str() {
                Some("") => Some(Value::Image(Image::default())),
                Some(file) => {
                    let candidate = Path::new(file);
                    let full = if candidate.is_absolute() { candidate.to_path_buf() } else { self.folder.join(candidate) };
                    match Image::load_from_path(&full) {
                        Ok(image) => Some(Value::Image(image)),
                        Err(_) => {
                            self.error(path, format!("couldn't load the image \"{file}\""), "Give a PNG, JPEG or SVG file path, relative to the widget folder or absolute (e.g. a file in DWELL_CACHE_DIR).");
                            None
                        }
                    }
                }
                None => {
                    self.mismatch(path, ty, json);
                    None
                }
            },
            PropType::Enum { name, values } => match json.as_str() {
                Some(text) if values.iter().any(|value| same_name(value, text)) => {
                    let value = values.iter().find(|value| same_name(value, text)).cloned().unwrap_or_default();
                    Some(Value::EnumerationValue(name.clone(), value))
                }
                _ => {
                    self.error(path, format!("expected one of {} for {name}, got {}", values.join(", "), clip(&json.to_string(), 40)), format!("Print one of: {}.", values.join(", ")));
                    None
                }
            },
            PropType::Array(item) => {
                let items: Vec<&Json> = match json {
                    Json::Array(items) => items.iter().collect(),
                    Json::Object(_) => {
                        self.warn(
                            path,
                            format!("expected an array ({}), got a single object; showing it as a one-item list", ty.describe()),
                            "PowerShell turns one-item arrays into plain objects: use ConvertTo-Json -InputObject @($items) -Depth 6, or wrap with @().",
                        );
                        vec![json]
                    }
                    _ => {
                        self.mismatch(path, ty, json);
                        return None;
                    }
                };
                let mut out = Vec::with_capacity(items.len());
                let mut ok = true;
                for (index, entry) in items.into_iter().enumerate() {
                    match self.value(entry, item, &format!("{path}[{index}]")) {
                        Some(value) => out.push(value),
                        None => ok = false,
                    }
                }
                ok.then(|| Value::Model(ModelRc::new(VecModel::from(out))))
            }
            PropType::Struct { fields, .. } => {
                let Some(object) = json.as_object() else {
                    self.mismatch(path, ty, json);
                    return None;
                };
                for key in object.keys() {
                    if !fields.iter().any(|(field, _)| same_name(field, key)) {
                        let known: Vec<&str> = fields.iter().map(|(field, _)| field.as_str()).collect();
                        self.warn(&format!("{path}.{key}"), format!("\"{key}\" is not a field of {}, so it is ignored", ty.describe()), format!("Add `{key}: <type>` to the struct, or use one of: {}.", known.join(", ")));
                    }
                }
                let mut out = Vec::with_capacity(fields.len());
                let mut ok = true;
                for (field, field_ty) in fields {
                    let found = object.iter().find(|(key, _)| same_name(field, key)).map(|(_, value)| value);
                    match found {
                        None => out.push((field.clone(), field_ty.default_value())),
                        Some(value) => match self.value(value, field_ty, &format!("{path}.{field}")) {
                            Some(mapped) => out.push((field.clone(), mapped)),
                            None => ok = false,
                        },
                    }
                }
                ok.then(|| Value::Struct(out.into_iter().collect::<Struct>()))
            }
            PropType::Other(what) => {
                self.error(path, format!("this property has type {what}, which data can't set"), "Use string, int, float, bool, color, image, a struct or an array of those.");
                None
            }
        }
    }
}

fn format_number(number: &serde_json::Number) -> String {
    match number.as_f64() {
        Some(value) if value.fract() == 0.0 && value.abs() < 1e15 => format!("{}", value as i64),
        _ => number.to_string(),
    }
}

pub fn parse_color(text: &str) -> Option<Color> {
    let hex = text.trim().strip_prefix('#')?;
    if !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let nibble = |index: usize| u8::from_str_radix(&hex[index..index + 1], 16).ok().map(|value| value * 17);
    let byte = |index: usize| u8::from_str_radix(&hex[index..index + 2], 16).ok();
    let (r, g, b, a) = match hex.len() {
        3 => (nibble(0)?, nibble(1)?, nibble(2)?, 255),
        4 => (nibble(0)?, nibble(1)?, nibble(2)?, nibble(3)?),
        6 => (byte(0)?, byte(2)?, byte(4)?, 255),
        8 => (byte(0)?, byte(2)?, byte(4)?, byte(6)?),
        _ => return None,
    };
    Some(Color::from_argb_u8(a, r, g, b))
}

pub fn kind(value: &Json) -> &'static str {
    match value {
        Json::Null => "null",
        Json::Bool(_) => "a boolean",
        Json::Number(_) => "a number",
        Json::String(_) => "a string",
        Json::Array(_) => "an array",
        Json::Object(_) => "an object",
    }
}

fn clip(text: &str, max: usize) -> String {
    super::runner::clip(text, max)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use slint::Model;

    fn row() -> PropType {
        PropType::Struct { name: "Row".into(), fields: vec![("title".into(), PropType::String), ("done".into(), PropType::Bool), ("due-in".into(), PropType::Number { int: true })] }
    }

    fn props() -> Vec<PropSpec> {
        vec![
            PropSpec { name: "items".into(), ty: PropType::Array(Box::new(row())) },
            PropSpec { name: "subtitle".into(), ty: PropType::String },
            PropSpec { name: "tint".into(), ty: PropType::Color },
            PropSpec { name: "count".into(), ty: PropType::Number { int: true } },
        ]
    }

    #[test]
    fn arrays_of_structs_map_with_defaults_for_missing_fields() {
        let data = json!({ "items": [ { "title": "a", "done": true, "due_in": 2 }, { "title": "b" } ], "subtitle": 3, "count": null });
        let mapped = map(&data, &props(), Path::new("."));
        assert!(mapped.problems.is_empty(), "{:?}", mapped.problems);
        let items = mapped.values.iter().find(|(name, _)| name == "items").unwrap();
        let Value::Model(model) = &items.1 else { panic!() };
        assert_eq!(model.row_count(), 2);
        let Some(Value::Struct(second)) = model.row_data(1) else { panic!() };
        assert_eq!(second.get_field("done"), Some(&Value::Bool(false)));
        let Some(Value::Struct(first)) = model.row_data(0) else { panic!() };
        assert_eq!(first.get_field("due-in"), Some(&Value::Number(2.0)));
        let subtitle = mapped.values.iter().find(|(name, _)| name == "subtitle").unwrap();
        assert_eq!(subtitle.1, Value::String("3".into()));
    }

    #[test]
    fn mismatches_name_the_path_the_type_and_the_fix() {
        let data = json!({ "items": [ { "title": "a" }, { "title": ["x"] } ], "count": "12", "tint": "blue" });
        let mapped = map(&data, &props(), Path::new("."));
        let errors: Vec<&Mismatch> = mapped.errors().collect();
        assert_eq!(errors.len(), 3, "{errors:?}");
        assert_eq!(errors[0].path, "items[1].title");
        assert!(errors[0].message.starts_with("expected string, got an array"), "{}", errors[0].message);
        let count = errors.iter().find(|error| error.path == "count").unwrap();
        assert!(count.fix.contains("without quotes"), "{}", count.fix);
        assert!(errors.iter().any(|error| error.path == "tint" && error.message.contains("colour")));
    }

    #[test]
    fn lone_objects_become_one_item_lists_with_a_warning() {
        let mapped = map(&json!({ "items": { "title": "only" } }), &props(), Path::new("."));
        assert_eq!(mapped.errors().count(), 0);
        assert!(mapped.problems[0].warning && mapped.problems[0].fix.contains("@("));
        let Value::Model(model) = &mapped.values[0].1 else { panic!() };
        assert_eq!(model.row_count(), 1);
    }

    #[test]
    fn unknown_keys_and_fields_are_warnings() {
        let mapped = map(&json!({ "itemz": [], "items": [ { "title": "a", "extra": 1 } ] }), &props(), Path::new("."));
        assert_eq!(mapped.errors().count(), 0);
        let paths: Vec<&str> = mapped.problems.iter().map(|problem| problem.path.as_str()).collect();
        assert_eq!(paths, ["itemz", "items[0].extra"]);
    }

    #[test]
    fn the_top_level_must_be_an_object() {
        let mapped = map(&json!([1, 2]), &props(), Path::new("."));
        assert_eq!(mapped.errors().count(), 1);
        assert!(mapped.problems[0].message.contains("one JSON object"));
    }

    #[test]
    fn colours_parse_in_every_hex_form() {
        assert_eq!(parse_color("#fff"), Some(Color::from_argb_u8(255, 255, 255, 255)));
        assert_eq!(parse_color("#8db5ff80"), Some(Color::from_argb_u8(0x80, 0x8d, 0xb5, 0xff)));
        assert_eq!(parse_color("8db5ff"), None);
        assert_eq!(parse_color("#12345"), None);
    }

    #[test]
    fn descriptions_read_like_slint() {
        assert_eq!(PropType::Array(Box::new(row())).describe(), "[Row {title: string, done: bool, due-in: int}]");
    }
}
