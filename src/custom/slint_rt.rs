//! Every use of Slint's interpreter internals and experimental API lives in
//! this file: compiling a widget's .slint at run time, reading its property
//! types, embedding it through `ComponentFactory` / `create_embedded` (the
//! experimental `ComponentContainer`) and rendering off screen for
//! `dwell widget check` / `preview --shot`. Slint is pinned to one version
//! for this; a Slint upgrade that breaks something should break only here.

use super::manifest::Manifest;
use super::mapping::{PropSpec, PropType};
use super::problem::Problem;
use i_slint_compiler::langtype::{StructName, Type};
use i_slint_compiler::native_class::PropertyVisibility;
use slint::ComponentHandle;
use slint_interpreter::{ComponentDefinition, ComponentInstance, DiagnosticLevel, Value};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

/// The public widget API and the host file it builds on, served from the
/// executable so widgets can't drift from the built-ins' look.
const KIT: &str = include_str!("../../ui/custom_api.slint");
const BASE: &str = include_str!("../../ui/widget_api.slint");
/// A folder name no widget has; imports of `@dwell` resolve into it.
const VIRTUAL_DIR: &str = ".dwell-api";

/// A widget's compiled component, shared by all of its tiles.
pub struct Compiled {
    pub definition: ComponentDefinition,
    /// Properties data can set (`in` and `in-out`).
    pub props: Vec<PropSpec>,
    /// `out` properties, which data can't set.
    pub outputs: Vec<String>,
    pub callbacks: Vec<String>,
}

impl Compiled {
    pub fn has_prop(&self, name: &str) -> bool {
        self.props.iter().any(|prop| prop.name == name) || self.outputs.iter().any(|out| out == name)
    }
}

/// Compiles the widget's UI file. Problems are errors and warnings with
/// file, line and column; the result is `None` when any error was found.
pub fn compile(dir: &Path, manifest: &Manifest) -> (Option<Rc<Compiled>>, Vec<Problem>) {
    let ui_path = dir.join(&manifest.ui);
    let source = match std::fs::read(&ui_path) {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(_) => return (None, vec![Problem::error("ui.encoding", &manifest.ui, format!("{} is not UTF-8 text", manifest.ui), "Save it as UTF-8.")]),
        },
        Err(error) => {
            return (
                None,
                vec![Problem::error(
                    "ui.missing",
                    &manifest.ui,
                    format!("couldn't read {}: {error}", manifest.ui),
                    "Create the file, or point \"ui\" in widget.json at the .slint file.",
                )],
            )
        }
    };
    let api_dir = dir.join(VIRTUAL_DIR);
    let mut compiler = slint_interpreter::Compiler::default();
    // std-widgets, if a widget uses them, should at least be dark.
    compiler.set_style("fluent-dark".into());
    compiler.set_library_paths(HashMap::from([("dwell".to_string(), api_dir.join("dwell.slint"))]));
    let folder = normalize(dir);
    compiler.set_file_loader(move |path: &Path| {
        let answer = serve(path, &folder);
        Box::pin(async move { answer })
    });
    // The host reaches the Dwell global through the instance, which only
    // works for globals the main file exports. Appended after the author's
    // last line, so diagnostics keep their line numbers.
    let with_exports = |text: String| {
        let mut text = text;
        if !exports_dwell(&source) {
            text.push_str("\nexport { Dwell } from \"@dwell\";\n");
        }
        text
    };
    let mut opaque_root = false;
    let mut result = match transparent_root(&source) {
        Some(transparent) => spin_on::spin_on(compiler.build_from_source(with_exports(transparent), ui_path.clone())),
        None => spin_on::spin_on(compiler.build_from_source(with_exports(source.clone()), ui_path.clone())),
    };
    if result.has_errors() && transparent_root(&source).is_some() {
        // The rewrite didn't take (say the root sets border-radius, which a
        // Window lacks): report the author's own file as written.
        result = spin_on::spin_on(compiler.build_from_source(with_exports(source.clone()), ui_path.clone()));
        opaque_root = !result.has_errors();
    }
    let mut problems: Vec<Problem> = result
        .diagnostics()
        .filter(|diagnostic| diagnostic.level() != DiagnosticLevel::Note)
        // Warnings inside Dwell's own API files, and about the language
        // edition (which the interpreter's API can't set without changing
        // which component is shown), are not the author's to fix.
        .filter(|diagnostic| {
            diagnostic.level() == DiagnosticLevel::Error
                || !(diagnostic.source_file().is_some_and(|file| file.components().any(|part| part.as_os_str() == VIRTUAL_DIR))
                    || diagnostic.message().starts_with("No edition is set")
                    || diagnostic.message().contains("doesn't inherit Window"))
        })
        .map(|diagnostic| {
            let file = diagnostic.source_file().map(|file| relative(dir, file)).unwrap_or_else(|| manifest.ui.clone());
            let (line, column) = diagnostic.line_column();
            let message = diagnostic.message().to_string();
            let fix = hint(&message);
            let problem = if diagnostic.level() == DiagnosticLevel::Error {
                Problem::error("ui.compile", file, message, fix)
            } else {
                Problem::warning("ui.compile", file, message, fix)
            };
            if line > 0 {
                problem.at(line, column)
            } else {
                problem
            }
        })
        .collect();
    if result.has_errors() {
        return (None, problems);
    }
    if opaque_root {
        problems.push(Problem::warning(
            "ui.opaque-root",
            &manifest.ui,
            "the widget's root element sets properties only a Rectangle has (border-radius, border-*, clip, drop-shadow-*), so Dwell can't make it transparent: it draws an opaque box over the tile",
            "Keep the root plain and put those properties on a child: Rectangle { width: 100%; height: 100%; border-radius: 12px; ... }.",
        ));
    }
    let Some(definition) = result.components().last() else {
        problems.push(Problem::error(
            "ui.no-component",
            &manifest.ui,
            "the file exports no component",
            "Add `export component Widget inherits Rectangle { ... }` as the file's last exported component; Dwell shows that one.",
        ));
        return (None, problems);
    };
    let root_type = inherited(&source, definition.name());
    if matches!(root_type.as_deref(), Some("Window" | "Dialog" | "PopupWindow")) {
        problems.push(Problem::error(
            "ui.window",
            &manifest.ui,
            format!("`{}` inherits Window; a widget is a tile inside Dwell's window", definition.name()),
            format!("Write `export component {} inherits Rectangle {{ ... }}`.", definition.name()),
        ));
        return (None, problems);
    }
    let mut props = Vec::new();
    let mut outputs = Vec::new();
    let mut callbacks = Vec::new();
    for (name, (ty, visibility)) in definition.properties_and_callbacks() {
        match (&ty, visibility) {
            (Type::Callback(_), _) => callbacks.push(name),
            (Type::Function(_), _) => {}
            (_, PropertyVisibility::Input | PropertyVisibility::InOut) => props.push(PropSpec { name, ty: prop_type(&ty) }),
            (_, PropertyVisibility::Output) => outputs.push(name),
            _ => {}
        }
    }
    (Some(Rc::new(Compiled { definition, props, outputs, callbacks })), problems)
}

/// The interpreter wraps a non-window root in a window and moves the root's
/// bindings, `background` included, onto the wrapped element, so the
/// window keeps the style's opaque background and covers the tile's panel.
/// A root that already is a `Window` keeps its bindings, and the
/// `ComponentContainer` embeds it as is. So the last exported component's
/// `inherits Rectangle` becomes `inherits Window`, with a fully transparent
/// background unless it sets one, all on the same line so diagnostics keep
/// their positions. Not `transparent`: a binding equal to the default is
/// dropped and the style's colour comes back. `None` when there is nothing
/// to rewrite.
fn transparent_root(source: &str) -> Option<String> {
    let start = source.rfind("export component ")?;
    let open = source[start..].find('{').map(|at| start + at)?;
    let header = &source[start..open];
    let base = header.find("inherits Rectangle").map(|at| start + at + "inherits ".len())?;
    // A `background:` binding directly in the component's body?
    let mut depth = 0;
    let mut sets_background = false;
    let body = &source[open..];
    for (index, c) in body.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            _ if depth == 1 && body[index..].starts_with("background") => {
                let before = body[..index].chars().last().unwrap_or(' ');
                let rest = body[index + "background".len()..].trim_start();
                if !before.is_alphanumeric() && before != '-' && rest.starts_with(':') {
                    sets_background = true;
                }
            }
            _ => {}
        }
    }
    let inject = if sets_background { "" } else { " background: #10101400;" };
    // "Window" is three letters shorter than "Rectangle": pad with spaces.
    Some(format!("{}Window   {}{inject}{}", &source[..base], &source[base + "Rectangle".len()..=open], &source[open + 1..]))
}
/// The base of `component <name> inherits <Base>` in the source.
fn inherited(source: &str, name: &str) -> Option<String> {
    let mut words = source.split(|c: char| c.is_whitespace() || c == '{').filter(|word| !word.is_empty());
    while let Some(word) = words.next() {
        if word == "component" && words.next() == Some(name) {
            return match words.next() {
                Some("inherits") => words.next().map(str::to_string),
                _ => None,
            };
        }
    }
    None
}

fn exports_dwell(source: &str) -> bool {
    source.split("export").skip(1).any(|rest| {
        let rest = rest.trim_start();
        rest.starts_with('{') && rest.find('}').is_some_and(|end| rest[..end].split([',', '{', ' ', '\n', '\r', '\t']).any(|word| word == "Dwell"))
    })
}

/// Answers the compiler's file reads: the virtual API files, then files in
/// the widget folder (read normally); anything else is refused so a widget
/// can't pull in code from elsewhere on disk.
fn serve(path: &Path, folder: &str) -> Option<std::io::Result<String>> {
    let parent = path.parent().and_then(|parent| parent.file_name()).map(|name| name.to_string_lossy().to_string());
    if parent.as_deref() == Some(VIRTUAL_DIR) {
        let name = path.file_name().map(|name| name.to_string_lossy().to_string()).unwrap_or_default();
        return Some(match name.as_str() {
            "dwell.slint" => Ok(KIT.to_string()),
            "widget_api.slint" => Ok(BASE.to_string()),
            _ => Err(std::io::Error::new(std::io::ErrorKind::NotFound, format!("@dwell has no file {name}; import from \"@dwell\" itself"))),
        });
    }
    if normalize(path).starts_with(folder) {
        return None;
    }
    Some(Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "imports must stay inside the widget folder (or come from \"@dwell\")")))
}

fn normalize(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/").to_lowercase();
    text.trim_start_matches("//?/").to_string()
}

fn relative(dir: &Path, file: &Path) -> String {
    let full = normalize(file);
    let base = normalize(dir);
    match full.strip_prefix(&base) {
        Some(rest) => rest.trim_start_matches('/').to_string(),
        None => file.display().to_string(),
    }
}

/// What to do about a compiler message, for the most common mistakes.
fn hint(message: &str) -> String {
    let text = message.to_lowercase();
    let fix = if text.contains("unknown element") || text.contains("unknown type") {
        "Use Slint's built-in elements (Rectangle, Text, Image, VerticalLayout, HorizontalLayout, GridLayout, TouchArea, Flickable, Path) or import Dwell's: `import { Card, ListRow, Stat, ... } from \"@dwell\";`. Components defined later in the file must be declared before use."
    } else if text.contains("cannot find") || text.contains("cannot import") || text.contains("no such file") || text.contains("must stay inside") || text.contains("@dwell has no file") {
        "Import the widget API with `import { ... } from \"@dwell\";` and your own files with paths relative to this one, inside the widget folder."
    } else if text.contains("is not exported") || text.contains("no exported") {
        "@dwell exports: T, Tone, Dwell, Mono, PillButton, Eyebrow, Title, Body, Label, Meta, BigValue, Divider, Card, Chip, Meter, ListRow, Stat, EmptyState."
    } else if text.contains("unknown property") || text.contains("does not have a property") {
        "Check the spelling: properties are kebab-case (font-size, border-radius, horizontal-alignment). Your own need `in property <type> name;` before use."
    } else if text.contains("cannot convert") || text.contains("cannot be converted") {
        "Types must match: lengths need units (12px), so turn a number into a length with `value * 1px`; colours are #rrggbb or T.mint; text needs a string, so format numbers with `\"\\{n}\"` or `n.to-fixed(1)`."
    } else if text.contains("cannot override property") {
        "The element already has a built-in property of that name (row, col, x, y, width, height, visible, opacity, ...). Rename yours, e.g. `row-height`."
    } else if text.contains("binding loop") {
        "A value depends on itself, usually a size computed from children that is also given to them. Give the element a fixed width/height or let a layout size it."
    } else if text.contains("parse error") || text.contains("syntax error") || text.contains("expected") {
        "Check the syntax near this position: every property ends with `;`, blocks with `}`, and callbacks use `=> { ... }`."
    } else if text.contains("inherits") && text.contains("window") {
        "A widget inherits Rectangle, not Window."
    } else {
        "See the Slint language reference (https://slint.dev/releases/1.19.1/docs/slint/) and skills/dwell-widget/reference/slint-api.md."
    };
    fix.to_string()
}

fn prop_type(ty: &Type) -> PropType {
    match ty {
        Type::String => PropType::String,
        Type::Int32 => PropType::Number { int: true },
        Type::Float32
        | Type::Duration
        | Type::PhysicalLength
        | Type::LogicalLength
        | Type::Rem
        | Type::Angle
        | Type::Percent
        | Type::UnitProduct(_) => PropType::Number { int: false },
        Type::Bool => PropType::Bool,
        Type::Color | Type::Brush => PropType::Color,
        Type::Image => PropType::Image,
        Type::Array(item) => PropType::Array(Box::new(prop_type(item))),
        Type::Struct(definition) => PropType::Struct {
            name: match &definition.name {
                StructName::User { name, .. } => name.to_string(),
                _ => String::new(),
            },
            fields: definition.fields.iter().map(|(name, field)| (name.to_string(), prop_type(field))).collect(),
        },
        Type::Enumeration(enumeration) => {
            PropType::Enum { name: enumeration.name.to_string(), values: enumeration.values.iter().map(|value| value.to_string()).collect() }
        }
        other => PropType::Other(other.to_string()),
    }
}

/// What a widget's `Dwell` global calls back into.
#[derive(Clone)]
pub struct Hooks {
    pub refresh: Rc<dyn Fn()>,
    pub open_url: Rc<dyn Fn(String)>,
    pub run: Rc<dyn Fn(String, String)>,
}

/// Builds the widget's component into a `ComponentContainer`. `on_create`
/// gets each new instance (tiles are rebuilt on every show and layout
/// change) to fill it with the current data.
pub fn factory(
    compiled: impl Fn() -> Option<Rc<Compiled>> + 'static,
    hooks: Hooks,
    on_create: impl Fn(&ComponentInstance) + 'static,
) -> slint::ComponentFactory {
    slint::ComponentFactory::new(move |context| {
        let compiled = compiled()?;
        let instance = compiled.definition.create_embedded(context).ok()?;
        connect(&instance, &hooks);
        on_create(&instance);
        Some(instance)
    })
}

fn connect(instance: &ComponentInstance, hooks: &Hooks) {
    let refresh = hooks.refresh.clone();
    let _ = instance.set_global_callback("Dwell", "refresh", move |_| {
        refresh();
        Value::Void
    });
    let open_url = hooks.open_url.clone();
    let _ = instance.set_global_callback("Dwell", "open-url", move |args| {
        if let Some(Value::String(url)) = args.first() {
            open_url(url.to_string());
        }
        Value::Void
    });
    let run = hooks.run.clone();
    let _ = instance.set_global_callback("Dwell", "run", move |args| {
        let text = |index: usize| match args.get(index) {
            Some(Value::String(text)) => text.to_string(),
            _ => String::new(),
        };
        run(text(0), text(1));
        Value::Void
    });
}

/// Sets mapped values on an instance; returns what didn't take (which
/// mapping should have caught, so it is reported, not hidden).
pub fn apply(instance: &ComponentInstance, values: &[(String, Value)]) -> Vec<String> {
    values
        .iter()
        .filter_map(|(name, value)| instance.set_property(name, value.clone()).err().map(|error| format!("couldn't set \"{name}\": {error}")))
        .collect()
}

pub fn read_string(instance: &ComponentInstance, name: &str) -> Option<String> {
    match instance.get_property(name) {
        Ok(Value::String(text)) => Some(text.to_string()),
        _ => None,
    }
}

pub type Weak = slint::Weak<ComponentInstance>;

pub fn downgrade(instance: &ComponentInstance) -> Weak {
    instance.as_weak()
}

/// Off-screen rendering for `check` and `preview --shot`: a software window
/// with no display behind it.
pub struct Headless {
    window: Rc<slint::platform::software_renderer::MinimalSoftwareWindow>,
}

struct HeadlessPlatform {
    window: Rc<slint::platform::software_renderer::MinimalSoftwareWindow>,
}

impl slint::platform::Platform for HeadlessPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
        Ok(self.window.clone())
    }
}

impl Headless {
    /// Must run before any Slint window exists in the process.
    pub fn install() -> Result<Headless, String> {
        use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(HeadlessPlatform { window: window.clone() })).map_err(|error| format!("couldn't set up off-screen rendering: {error}"))?;
        Ok(Headless { window })
    }

    /// Sizes the window in design pixels at `scale` and lets timers and
    /// animations settle, rendering as it goes so everything gets built.
    pub fn settle(&self, width: f32, height: f32, scale: f32) {
        use slint::platform::{WindowAdapter, WindowEvent};
        let window = self.window.window();
        window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: scale });
        self.window.set_size(slint::PhysicalSize::new((width * scale).round() as u32, (height * scale).round() as u32));
        let (pixel_width, pixel_height) = ((width * scale).round() as u32, (height * scale).round() as u32);
        let mut buffer = vec![slint::platform::software_renderer::PremultipliedRgbaColor::default(); (pixel_width * pixel_height) as usize];
        for _ in 0..8 {
            slint::platform::update_timers_and_animations();
            self.window.request_redraw();
            self.window.draw_if_needed(|renderer| {
                renderer.render(&mut buffer, pixel_width as usize);
            });
            std::thread::sleep(std::time::Duration::from_millis(60));
        }
    }

    pub fn save_png(&self, window: &slint::Window, path: &Path) -> Result<(u32, u32), String> {
        let shot = window.take_snapshot().map_err(|error| format!("couldn't render: {error}"))?;
        let (width, height) = (shot.width(), shot.height());
        if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|error| format!("couldn't create {}: {error}", parent.display()))?;
        }
        let file = std::fs::File::create(path).map_err(|error| format!("couldn't write {}: {error}", path.display()))?;
        let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|error| format!("couldn't write the PNG: {error}"))?;
        writer.write_image_data(shot.as_bytes()).map_err(|error| format!("couldn't write the PNG: {error}"))?;
        Ok((width, height))
    }
}

/// Keeps the compiled `WidgetPreview` (and its fonts) reachable from this
/// module's callers without them naming Slint types.
pub fn preview_window(preview: &crate::WidgetPreview) -> &slint::Window {
    preview.window()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_widget_root_becomes_transparent_unless_it_has_a_background() {
        let plain = "component A inherits Rectangle { background: red; }\nexport component W inherits Rectangle {\n    Text { }\n}\n";
        assert_eq!(transparent_root(plain).unwrap(), plain.replacen("W inherits Rectangle {", "W inherits Window    { background: #10101400;", 1));
        let own = "export component W inherits Rectangle {\n    background: #101014;\n}\n";
        assert_eq!(transparent_root(own).unwrap(), own.replace("Rectangle {", "Window    {"));
        let nested = "export component W inherits Rectangle {\n    Rectangle { background: red; }\n}\n";
        assert!(transparent_root(nested).unwrap().contains("{ background: #10101400;\n"));
        assert_eq!(transparent_root("export component W inherits VerticalLayout { }"), None);
    }

    #[test]
    fn the_base_of_a_component_is_found() {
        let source = "component Row inherits Rectangle { }\nexport component W inherits Window{ }";
        assert_eq!(inherited(source, "W").as_deref(), Some("Window"));
        assert_eq!(inherited(source, "Row").as_deref(), Some("Rectangle"));
        assert_eq!(inherited("export component X { }", "X"), None);
    }

    #[test]
    fn dwell_exports_are_detected() {
        assert!(exports_dwell("import { Dwell } from \"@dwell\";\nexport { Dwell }"));
        assert!(exports_dwell("export { T, Dwell } from \"@dwell\";"));
        assert!(!exports_dwell("export component W inherits Rectangle { }"));
        assert!(!exports_dwell("export { DwellLike }"));
    }

    #[test]
    fn only_the_widget_folder_and_the_api_are_served() {
        let root = Path::new(if cfg!(windows) { "C:\\" } else { "/" });
        let demo = root.join("w").join("demo");
        let folder = normalize(&demo);
        assert_eq!(serve(&demo.join(".dwell-api").join("dwell.slint"), &folder).unwrap().unwrap(), KIT);
        assert!(serve(&demo.join(".dwell-api").join("widget_api.slint"), &folder).unwrap().is_ok());
        assert!(serve(&demo.join("parts").join("row.slint"), &folder).is_none());
        assert!(serve(&root.join("elsewhere").join("x.slint"), &folder).unwrap().is_err());
    }
}
