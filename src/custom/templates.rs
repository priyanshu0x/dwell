//! The starting points `dwell widget new` writes: each checks clean as it
//! is, so an author (or an AI) starts from something that works.

pub struct Template {
    pub name: &'static str,
    pub about: &'static str,
    pub files: &'static [(&'static str, &'static str)],
}

pub const TEMPLATES: &[Template] = &[
    Template {
        name: "url",
        about: "a list from a JSON API that Dwell fetches itself, no script (no approval needed)",
        files: &[
            ("widget.json", include_str!("templates/url/widget.json")),
            ("widget.slint", include_str!("templates/url/widget.slint")),
            ("sample.json", include_str!("templates/url/sample.json")),
        ],
    },
    Template {
        name: "script",
        about: "a list worked out by a script (data.rhai): combine requests, filter, sort, keep state; runs on every system",
        files: &[
            ("widget.json", include_str!("templates/script/widget.json")),
            ("widget.slint", include_str!("templates/script/widget.slint")),
            ("data.rhai", include_str!("templates/script/data.rhai")),
            ("sample.json", include_str!("templates/script/sample.json")),
        ],
    },
    Template {
        name: "stat",
        about: "one big number with a label, caption and gauge, from a script (memory in use)",
        files: &[
            ("widget.json", include_str!("templates/stat/widget.json")),
            ("widget.slint", include_str!("templates/stat/widget.slint")),
            ("data.rhai", include_str!("templates/stat/data.rhai")),
            ("sample.json", include_str!("templates/stat/sample.json")),
        ],
    },
    Template {
        name: "kv",
        about: "a grid of labelled values, from a script (facts about the machine)",
        files: &[
            ("widget.json", include_str!("templates/kv/widget.json")),
            ("widget.slint", include_str!("templates/kv/widget.slint")),
            ("data.rhai", include_str!("templates/kv/data.rhai")),
            ("sample.json", include_str!("templates/kv/sample.json")),
        ],
    },
    Template {
        name: "blank",
        about: "UI only, no data source (no approval needed)",
        files: &[("widget.json", include_str!("templates/blank/widget.json")), ("widget.slint", include_str!("templates/blank/widget.slint"))],
    },
];

pub fn find(name: &str) -> Option<&'static Template> {
    TEMPLATES.iter().find(|template| template.name == name)
}

/// "github-prs" -> "Github prs".
pub fn default_name(id: &str) -> String {
    let spaced = id.replace('-', " ");
    let mut chars = spaced.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Writes a template into `dir` (which must not exist yet).
pub fn write(template: &Template, dir: &std::path::Path, id: &str, name: &str) -> Result<Vec<String>, String> {
    if dir.exists() {
        return Err(format!("{} already exists; pick another id or delete the folder", dir.display()));
    }
    std::fs::create_dir_all(dir).map_err(|error| format!("couldn't create {}: {error}", dir.display()))?;
    let name_json = serde_json::to_string(name).unwrap_or_else(|_| "\"Widget\"".into());
    let mut written = Vec::new();
    for (file, text) in template.files {
        let text = text.replace("\"{{name}}\"", &name_json).replace("{{id}}", id);
        // Windows PowerShell 5.1 reads BOM-less scripts as ANSI; a BOM keeps
        // any non-ASCII text the author adds intact.
        let bytes: Vec<u8> = if file.ends_with(".ps1") { [&[0xef, 0xbb, 0xbf][..], text.as_bytes()].concat() } else { text.into_bytes() };
        std::fs::write(dir.join(file), bytes).map_err(|error| format!("couldn't write {file}: {error}"))?;
        written.push(file.to_string());
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_templates() {
        assert_eq!(default_name("github-prs"), "Github prs");
        assert!(find("url").is_some() && find("script").is_some() && find("kv").is_some() && find("stat").is_some() && find("blank").is_some());
        assert!(find("nope").is_none());
    }

    #[test]
    fn every_template_manifest_parses_after_filling_in() {
        for template in TEMPLATES {
            let (_, manifest) = template.files.iter().find(|(file, _)| *file == "widget.json").unwrap();
            let text = manifest.replace("\"{{name}}\"", "\"Demo \\\"quoted\\\"\"").replace("{{id}}", "demo-widget");
            let (parsed, problems) = super::super::manifest::parse(&text, "demo-widget");
            assert!(problems.is_empty(), "{}: {problems:?}", template.name);
            assert_eq!(parsed.unwrap().name, "Demo \"quoted\"");
        }
    }
}
