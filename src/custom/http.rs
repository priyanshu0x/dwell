//! The URL data source: Dwell itself fetches JSON over HTTPS, so a widget
//! that only reads an API needs no script. Unlike a script's `network`
//! declaration, the hosts here are enforced: requests and redirects go only
//! to the URL's host and the hosts in `network`, and only over https.
//!
//! Secrets (`{{secret.NAME}}`) and options from settings
//! (`{{option.name}}`, `{{option.name|default}}`) are substituted into
//! headers, query values and the body; options also into the URL's path.
//! Substitution happens on the UI thread (the secret store isn't
//! thread-safe); the request runs on a worker thread. Secret values never
//! appear in what this module shows or reports: displays keep the
//! `{{secret.NAME}}` reference and responses are scrubbed of the values.

use serde_json::{Map, Value as Json};
use std::time::{Duration, Instant};

pub const MAX_RESPONSE: u64 = 4 * 1024 * 1024;
const MAX_REDIRECTS: usize = 3;
const USER_AGENT: &str = "Dwell (custom widget)";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Method {
    Get,
    Post,
}

impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
        }
    }
}

/// `{{...}}` in a manifest string.
#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    Literal(String),
    Secret(String),
    Option { name: String, default: Option<String> },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Template(pub Vec<Part>);

impl Template {
    pub fn parse(text: &str) -> Result<Template, String> {
        let mut parts = Vec::new();
        let mut rest = text;
        while let Some(start) = rest.find("{{") {
            if start > 0 {
                parts.push(Part::Literal(rest[..start].to_string()));
            }
            let Some(end) = rest[start + 2..].find("}}") else {
                return Err(format!("\"{text}\" has {{{{ without a closing }}}}"));
            };
            let inner = rest[start + 2..start + 2 + end].trim();
            if let Some(name) = inner.strip_prefix("secret.") {
                parts.push(Part::Secret(name.trim().to_string()));
            } else if let Some(option) = inner.strip_prefix("option.") {
                let (name, default) = match option.split_once('|') {
                    Some((name, default)) => (name.trim(), Some(default.to_string())),
                    None => (option.trim(), None),
                };
                if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
                    return Err(format!("\"{{{{{inner}}}}}\" doesn't name an option (letters, digits, - and _)"));
                }
                parts.push(Part::Option { name: name.to_string(), default });
            } else {
                return Err(format!("\"{{{{{inner}}}}}\" is neither {{{{secret.NAME}}}} nor {{{{option.name}}}}"));
            }
            rest = &rest[start + 2 + end + 2..];
        }
        if !rest.is_empty() {
            parts.push(Part::Literal(rest.to_string()));
        }
        Ok(Template(parts))
    }

    pub fn secrets(&self) -> impl Iterator<Item = &str> {
        self.0.iter().filter_map(|part| match part {
            Part::Secret(name) => Some(name.as_str()),
            _ => None,
        })
    }

    fn has_refs(&self) -> bool {
        self.0.iter().any(|part| !matches!(part, Part::Literal(_)))
    }

    /// As written, with references left in: safe to show anywhere.
    pub fn display(&self) -> String {
        self.0
            .iter()
            .map(|part| match part {
                Part::Literal(text) => text.clone(),
                Part::Secret(name) => format!("{{{{secret.{name}}}}}"),
                Part::Option { name, default: None } => format!("{{{{option.{name}}}}}"),
                Part::Option { name, default: Some(default) } => format!("{{{{option.{name}|{default}}}}}"),
            })
            .collect()
    }

    /// `encode` applies to substituted values only.
    fn fill(&self, values: &Values, encode: impl Fn(&str) -> String) -> Result<String, (String, String)> {
        let mut out = String::new();
        for part in &self.0 {
            match part {
                Part::Literal(text) => out.push_str(text),
                Part::Secret(name) => match values.secrets.iter().find(|(secret, _)| secret == name) {
                    Some((_, value)) => out.push_str(&encode(value)),
                    None => return Err((format!("secret {name} isn't set"), "Enter it on the widget's tile, or for `dwell widget check` set it in the environment for this run.".into())),
                },
                Part::Option { name, default } => {
                    let found = values.options.get(name).filter(|value| !value.is_null());
                    match (found, default) {
                        (Some(value), _) => match super::extract::to_text(value) {
                            Some(text) => out.push_str(&encode(&text)),
                            None => return Err((format!("option \"{name}\" is {}, not text", super::extract::describe(value)), "Give it a string or number in settings.json.".into())),
                        },
                        (None, Some(default)) => out.push_str(&encode(default)),
                        (None, None) => {
                            return Err((
                                format!("option \"{name}\" isn't set"),
                                format!("Set it in settings.json: \"widgets\": {{ \"custom:{}\": {{ \"{name}\": \"...\" }} }}.", values.widget),
                            ))
                        }
                    }
                }
            }
        }
        Ok(out)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct UrlSpec {
    pub method: Method,
    /// Up to the path's end; the query is in `query`.
    pub url: Template,
    /// Lower-case host name (no port), fixed: templates can't reach it.
    pub host: String,
    pub query: Vec<(String, Template)>,
    pub headers: Vec<(String, Template)>,
    /// POST only: sent as JSON, with templates in its strings.
    pub body: Option<Json>,
    pub timeout: Duration,
}

/// Where a secret goes, for the approval screen and `check`.
#[derive(Clone, Debug, PartialEq)]
pub struct SecretUse {
    pub name: String,
    pub place: String,
}

impl UrlSpec {
    pub fn secret_uses(&self) -> Vec<SecretUse> {
        let mut uses = Vec::new();
        for (name, value) in &self.headers {
            uses.extend(value.secrets().map(|secret| SecretUse { name: secret.to_string(), place: format!("the {name} header") }));
        }
        for (name, value) in &self.query {
            uses.extend(value.secrets().map(|secret| SecretUse { name: secret.to_string(), place: format!("the query parameter {name}") }));
        }
        if let Some(body) = &self.body {
            let mut found = Vec::new();
            body_templates(body, &mut |template| found.extend(template.secrets().map(str::to_string)));
            uses.extend(found.into_iter().map(|secret| SecretUse { name: secret, place: "the request body".into() }));
        }
        uses
    }

    /// The URL with its query, references left in.
    pub fn display_url(&self) -> String {
        let mut url = self.url.display();
        for (index, (name, value)) in self.query.iter().enumerate() {
            url.push(if index == 0 && !url.contains('?') { '?' } else { '&' });
            url.push_str(&format!("{}={}", encode_component(name), display_query(&value.display())));
        }
        url
    }

    /// Hosts it may reach: its own and those the manifest lists in `network`.
    pub fn allowed_hosts(&self, network: &[String]) -> Vec<String> {
        let mut hosts = vec![self.host.clone()];
        for host in network {
            let host = host.trim().to_ascii_lowercase();
            if !hosts.contains(&host) {
                hosts.push(host);
            }
        }
        hosts
    }
}

fn display_query(value: &str) -> String {
    // Keep {{...}} readable; encode only what would break the URL.
    value.replace(' ', "%20").replace('&', "%26").replace('#', "%23")
}

fn body_templates(value: &Json, visit: &mut dyn FnMut(&Template)) {
    match value {
        Json::String(text) => {
            if let Ok(template) = Template::parse(text) {
                visit(&template);
            }
        }
        Json::Array(items) => items.iter().for_each(|item| body_templates(item, visit)),
        Json::Object(object) => object.values().for_each(|item| body_templates(item, visit)),
        _ => {}
    }
}

/// Reads `source` when it has a `url`. Errors are (key path, message, fix).
pub fn parse_spec(object: &Map<String, Json>, declared_secrets: &[String]) -> Result<UrlSpec, Vec<(Vec<&'static str>, String, String)>> {
    let mut errors: Vec<(Vec<&'static str>, String, String)> = Vec::new();
    let raw = object.get("url").and_then(Json::as_str).unwrap_or_default().trim().to_string();
    let lower = raw.to_ascii_lowercase();
    let mut host = String::new();
    let mut url = Template(Vec::new());
    if lower.starts_with("http://") {
        errors.push((vec!["source", "url"], format!("\"source.url\" is \"{raw}\"; Dwell only fetches https:// URLs"), "Use the https:// address of the API; plain http would expose what is sent and received.".into()));
    } else if !lower.starts_with("https://") {
        errors.push((vec!["source", "url"], format!("\"source.url\" is \"{raw}\"; it must start with https://"), "Write the full address, e.g. \"https://api.example.org/v1/items\".".into()));
    } else {
        let after = &raw["https://".len()..];
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        let authority = &after[..end];
        let name = authority.rsplit_once(':').map_or(authority, |(name, port)| if port.chars().all(|c| c.is_ascii_digit()) { name } else { authority });
        if authority.contains('@') {
            errors.push((vec!["source", "url"], "\"source.url\" has a user name or password in it".into(), "Put credentials in a header with a secret: \"headers\": { \"Authorization\": \"Bearer {{secret.TOKEN}}\" }.".into()));
        } else if authority.contains("{{") {
            errors.push((vec!["source", "url"], "\"source.url\" has a {{...}} in its host".into(), "The host must be written out, so the user can see where requests go; options may only appear in the path.".into()));
        } else if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.') {
            errors.push((vec!["source", "url"], format!("\"source.url\" has no usable host (\"{authority}\")"), "Write e.g. \"https://api.example.org/v1/items\".".into()));
        } else {
            host = name.to_ascii_lowercase();
        }
        if after[end..].contains('#') {
            errors.push((vec!["source", "url"], "\"source.url\" has a #fragment".into(), "Remove it: fragments are never sent to the server.".into()));
        }
        match Template::parse(&raw) {
            Ok(template) => {
                if template.secrets().next().is_some() {
                    errors.push((
                        vec!["source", "url"],
                        "\"source.url\" contains a secret".into(),
                        "Pass secrets in \"headers\" or \"query\" (e.g. \"query\": { \"key\": \"{{secret.API_KEY}}\" }), so they are never part of the URL Dwell shows.".into(),
                    ));
                }
                url = template;
            }
            Err(why) => errors.push((vec!["source", "url"], why, "Write {{option.name}} for a value from settings.".into())),
        }
    }
    let method = match object.get("method").map(|value| value.as_str().map(str::to_ascii_uppercase)) {
        None => Method::Get,
        Some(Some(method)) if method == "GET" => Method::Get,
        Some(Some(method)) if method == "POST" => Method::Post,
        Some(_) => {
            errors.push((vec!["source", "method"], "\"source.method\" must be \"GET\" or \"POST\"".into(), "Data sources only read: use GET, or POST for query APIs such as GraphQL.".into()));
            Method::Get
        }
    };
    let pairs = |key: &'static str, header: bool, errors: &mut Vec<(Vec<&'static str>, String, String)>| -> Vec<(String, Template)> {
        let mut out = Vec::new();
        match object.get(key) {
            None => {}
            Some(Json::Object(map)) => {
                for (name, value) in map {
                    let text = match value {
                        Json::String(text) => text.clone(),
                        Json::Number(_) | Json::Bool(_) => value.to_string(),
                        _ => {
                            errors.push((vec!["source", key], format!("\"source.{key}.{name}\" must be a string"), format!("Write \"{name}\": \"...\".")));
                            continue;
                        }
                    };
                    if header && !valid_header_name(name) {
                        errors.push((vec!["source", key], format!("\"{name}\" is not a header name Dwell sends"), "Use a plain header name such as \"Authorization\" or \"Accept\"; Host, Content-Length, Connection and the like are set by Dwell.".into()));
                        continue;
                    }
                    if !header && name.is_empty() {
                        errors.push((vec!["source", key], "a query parameter has no name".into(), "Write \"query\": { \"name\": \"value\" }.".into()));
                        continue;
                    }
                    match Template::parse(&text) {
                        Ok(template) => out.push((name.clone(), template)),
                        Err(why) => errors.push((vec!["source", key], why, "Write {{secret.NAME}} or {{option.name}}.".into())),
                    }
                }
            }
            Some(_) => errors.push((vec!["source", key], format!("\"source.{key}\" must be an object of names to values"), format!("Write \"{key}\": {{ \"name\": \"value\" }}."))),
        }
        out
    };
    let query = pairs("query", false, &mut errors);
    let headers = pairs("headers", true, &mut errors);
    let body = object.get("body").cloned();
    if body.is_some() && method != Method::Post {
        errors.push((vec!["source", "body"], "\"source.body\" is only sent with \"method\": \"POST\"".into(), "Add \"method\": \"POST\", or remove \"body\".".into()));
    }
    if let Some(body) = &body {
        let mut bad = Vec::new();
        visit_strings(body, &mut |text| {
            if let Err(why) = Template::parse(text) {
                bad.push(why);
            }
        });
        for why in bad {
            errors.push((vec!["source", "body"], why, "Write {{secret.NAME}} or {{option.name}}.".into()));
        }
    }
    let timeout = match object.get("timeoutSeconds") {
        None => 15,
        Some(value) => match value.as_u64() {
            Some(seconds) if (1..=60).contains(&seconds) => seconds,
            _ => {
                errors.push((vec!["source", "timeoutSeconds"], format!("\"source.timeoutSeconds\" is {value}; for a URL it must be 1 to 60"), "Use for example \"timeoutSeconds\": 15.".into()));
                15
            }
        },
    };
    let spec = UrlSpec { method, url, host, query, headers, body, timeout: Duration::from_secs(timeout) };
    for used in spec.secret_uses() {
        if !declared_secrets.contains(&used.name) {
            errors.push((
                vec!["source"],
                format!("{} uses secret {}, which \"secrets\" doesn't declare", used.place, used.name),
                format!("Add {{ \"name\": \"{}\", \"description\": \"where to get it\" }} to \"secrets\".", used.name),
            ));
        }
    }
    if errors.is_empty() {
        Ok(spec)
    } else {
        Err(errors)
    }
}

fn visit_strings(value: &Json, visit: &mut dyn FnMut(&str)) {
    match value {
        Json::String(text) => visit(text),
        Json::Array(items) => items.iter().for_each(|item| visit_strings(item, visit)),
        Json::Object(object) => object.values().for_each(|item| visit_strings(item, visit)),
        _ => {}
    }
}

pub fn valid_header_name(name: &str) -> bool {
    const RESERVED: &[&str] = &["host", "content-length", "transfer-encoding", "connection", "upgrade", "te", "trailer", "keep-alive", "proxy-authorization", "proxy-connection"];
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)) && !RESERVED.contains(&name.to_ascii_lowercase().as_str())
}

/// What substitution draws on.
pub struct Values<'a> {
    pub widget: &'a str,
    pub options: &'a Map<String, Json>,
    pub secrets: &'a [(String, String)],
}

/// A request ready to send: everything substituted.
pub struct Prepared {
    pub method: Method,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub timeout: Duration,
    pub host: String,
    pub allowed: Vec<String>,
    /// Headers that carry a secret: dropped if a redirect leaves the host.
    secret_headers: Vec<String>,
    /// Scrubbed from anything shown.
    secret_values: Vec<String>,
}

impl Prepared {
    pub fn redact(&self, text: &str) -> String {
        redact(text, &self.secret_values)
    }

    /// A request a widget script built (see script.rs), held to the same
    /// rules as a URL source: `host` must be one of `allowed`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        method: Method,
        url: String,
        headers: Vec<(String, String)>,
        body: Option<Vec<u8>>,
        timeout: Duration,
        host: String,
        allowed: Vec<String>,
        secret_headers: Vec<String>,
        secret_values: Vec<String>,
    ) -> Prepared {
        Prepared { method, url, headers, body, timeout, host, allowed, secret_headers, secret_values }
    }
}

pub fn redact(text: &str, secrets: &[String]) -> String {
    let mut out = text.to_string();
    for secret in secrets.iter().filter(|secret| secret.len() >= 4) {
        out = out.replace(secret.as_str(), "[secret]");
    }
    out
}

pub fn redact_json(value: Json, secrets: &[String]) -> Json {
    match value {
        Json::String(text) => Json::String(redact(&text, secrets)),
        Json::Array(items) => Json::Array(items.into_iter().map(|item| redact_json(item, secrets)).collect()),
        Json::Object(object) => Json::Object(object.into_iter().map(|(key, item)| (redact(&key, secrets), redact_json(item, secrets))).collect()),
        other => other,
    }
}

pub fn prepare(spec: &UrlSpec, network: &[String], values: &Values) -> Result<Prepared, (String, String)> {
    let mut url = spec.url.fill(values, encode_path)?;
    for (index, (name, value)) in spec.query.iter().enumerate() {
        url.push(if index == 0 && !url.contains('?') { '?' } else { '&' });
        url.push_str(&encode_component(name));
        url.push('=');
        url.push_str(&value.fill(values, encode_component)?);
    }
    let mut headers = Vec::new();
    let mut secret_headers = Vec::new();
    for (name, value) in &spec.headers {
        let filled = value.fill(values, |text| text.to_string())?;
        if filled.chars().any(|c| c == '\r' || c == '\n' || c == '\0') {
            return Err((format!("the {name} header would contain a line break"), "Check the secret or option it uses: it must be a single line.".into()));
        }
        if value.secrets().next().is_some() {
            secret_headers.push(name.to_ascii_lowercase());
        }
        headers.push((name.clone(), filled));
    }
    let body = match &spec.body {
        Some(body) => Some(serde_json::to_vec(&fill_body(body, values)?).unwrap_or_default()),
        None => None,
    };
    let secret_values = values.secrets.iter().map(|(_, value)| value.clone()).filter(|value| !value.is_empty()).collect();
    Ok(Prepared { method: spec.method, url, headers, body, timeout: spec.timeout, host: spec.host.clone(), allowed: spec.allowed_hosts(network), secret_headers, secret_values })
}

fn fill_body(value: &Json, values: &Values) -> Result<Json, (String, String)> {
    Ok(match value {
        Json::String(text) => match Template::parse(text) {
            Ok(template) if template.has_refs() => Json::String(template.fill(values, |text| text.to_string())?),
            _ => value.clone(),
        },
        Json::Array(items) => Json::Array(items.iter().map(|item| fill_body(item, values)).collect::<Result<_, _>>()?),
        Json::Object(object) => Json::Object(object.iter().map(|(key, item)| Ok((key.clone(), fill_body(item, values)?))).collect::<Result<_, (String, String)>>()?),
        other => other.clone(),
    })
}

/// RFC 3986 unreserved characters stay; everything else is %-encoded.
pub fn encode_component(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Like `encode_component`, but `/` stays: an option may name a path
/// such as "owner/repo".
fn encode_path(text: &str) -> String {
    text.split('/').map(encode_component).collect::<Vec<_>>().join("/")
}

pub struct Fetched {
    pub status: u16,
    pub content_type: String,
    pub bytes: Vec<u8>,
    pub elapsed: Duration,
    /// Where the answer came from (after redirects).
    pub host: String,
}

/// Sends the request, following up to three redirects that stay on https
/// and on an allowed host. Blocking: call it off the UI thread. Errors are
/// (message, fix) and never contain the URL (it may carry a secret).
pub fn fetch(request: &Prepared) -> Result<Fetched, (String, String)> {
    fetch_with(&agent(), request)
}

/// The client widget requests go through; one per script run lets its
/// requests to the same host share a connection.
pub fn agent() -> ureq::Agent {
    crate::net::agent_config().http_status_as_error(false).https_only(true).max_redirects(0).user_agent(USER_AGENT).build().into()
}

pub fn fetch_with(agent: &ureq::Agent, request: &Prepared) -> Result<Fetched, (String, String)> {
    let started = Instant::now();
    let mut url = request.url.clone();
    let mut host = request.host.clone();
    let mut method = request.method;
    let mut body = request.body.clone();
    let mut keep_secrets = true;
    for _ in 0..=MAX_REDIRECTS {
        let headers: Vec<&(String, String)> = request.headers.iter().filter(|(name, _)| keep_secrets || !request.secret_headers.contains(&name.to_ascii_lowercase())).collect();
        // The timeout covers the whole exchange, redirects included.
        let left = Some(request.timeout.saturating_sub(started.elapsed()).max(Duration::from_millis(1)));
        let result = match (method, &body) {
            (Method::Post, Some(bytes)) => {
                let mut call = agent.post(&url).config().timeout_global(left).build().header("Content-Type", "application/json").header("Accept", "application/json");
                for (name, value) in &headers {
                    call = call.header(name.as_str(), value.as_str());
                }
                call.send(&bytes[..])
            }
            (Method::Post, None) => {
                let mut call = agent.post(&url).config().timeout_global(left).build();
                for (name, value) in &headers {
                    call = call.header(name.as_str(), value.as_str());
                }
                call.send_empty()
            }
            (Method::Get, _) => {
                let mut call = agent.get(&url).config().timeout_global(left).build().header("Accept", "application/json");
                for (name, value) in &headers {
                    call = call.header(name.as_str(), value.as_str());
                }
                call.call()
            }
        };
        let mut response = result.map_err(|error| transport(&error, &host, request.timeout))?;
        let status = response.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let location = response.headers().get("location").and_then(|value| value.to_str().ok()).unwrap_or_default().to_string();
            let next = resolve_location(&url, &location).ok_or_else(|| (format!("{host} redirected to an address Dwell can't follow"), "Use the final address of the API in \"url\".".to_string()))?;
            let next_host = host_of(&next).unwrap_or_default();
            if !next.to_ascii_lowercase().starts_with("https://") {
                return Err((format!("{host} redirected to a plain http:// address; refused"), "Use an https:// API address that doesn't redirect to http.".into()));
            }
            if !request.allowed.contains(&next_host) {
                return Err((
                    format!("{host} redirected to {next_host}, which widget.json doesn't list; refused"),
                    format!("If you trust {next_host}, add it to \"network\" in widget.json (that changes the widget, so the user is asked again), or use its address in \"url\"."),
                ));
            }
            if next_host != request.host {
                keep_secrets = false;
            }
            if status == 303 || (matches!(status, 301 | 302) && method == Method::Post) {
                method = Method::Get;
                body = None;
            }
            url = next;
            host = next_host;
            continue;
        }
        let content_type = response.headers().get("content-type").and_then(|value| value.to_str().ok()).unwrap_or_default().to_string();
        let bytes = response.body_mut().with_config().limit(MAX_RESPONSE).read_to_vec().map_err(|error| transport(&error, &host, request.timeout))?;
        return Ok(Fetched { status, content_type, bytes, elapsed: started.elapsed(), host });
    }
    Err((format!("{} redirected more than {MAX_REDIRECTS} times", request.host), "Use the final address of the API in \"url\".".into()))
}

/// ureq's errors can quote the URL (and with it a secret): only their kind
/// is reported.
fn transport(error: &ureq::Error, host: &str, timeout: Duration) -> (String, String) {
    match error {
        ureq::Error::Timeout(_) => (format!("{host} didn't answer within {} s", timeout.as_secs()), "Raise \"timeoutSeconds\" (at most 60), or check that the service is up.".into()),
        ureq::Error::BodyExceedsLimit(_) => (format!("the response from {host} is larger than {} MB", MAX_RESPONSE / 1024 / 1024), "Ask the API for less (a page size or limit parameter in \"query\").".into()),
        ureq::Error::HostNotFound => (format!("{host} wasn't found"), "Check the host name in \"url\" and the network connection.".into()),
        ureq::Error::Tls(_) | ureq::Error::TlsRequired | ureq::Error::NativeTls(_) => (format!("the secure connection to {host} failed"), "Check the date and time of the PC, and that the host serves a valid certificate.".into()),
        ureq::Error::RequireHttpsOnly(_) => (format!("{host} sent Dwell to a plain http:// address; refused"), "Use an https:// API address.".into()),
        ureq::Error::BadUri(_) | ureq::Error::Http(_) => ("the request isn't a valid HTTP request".into(), "Check \"url\", \"query\" and \"headers\" (and the options they use) for unusual characters.".into()),
        _ => (format!("couldn't reach {host}"), "Check the network connection; Dwell tries again later.".into()),
    }
}

fn host_of(url: &str) -> Option<String> {
    let lower = url.to_ascii_lowercase();
    let after = lower.strip_prefix("https://").or_else(|| lower.strip_prefix("http://"))?;
    let authority = &after[..after.find(['/', '?', '#']).unwrap_or(after.len())];
    let authority = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    Some(authority.rsplit_once(':').filter(|(_, port)| port.chars().all(|c| c.is_ascii_digit())).map_or(authority, |(host, _)| host).to_string())
}

fn resolve_location(current: &str, location: &str) -> Option<String> {
    let location = location.trim();
    if location.is_empty() {
        return None;
    }
    let lower = location.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
        return Some(location.to_string());
    }
    if let Some(rest) = location.strip_prefix("//") {
        return Some(format!("https://{rest}"));
    }
    let scheme_end = current.find("://")? + 3;
    let path_start = current[scheme_end..].find('/').map_or(current.len(), |at| scheme_end + at);
    let origin = &current[..path_start];
    if location.starts_with('/') {
        return Some(format!("{origin}{location}"));
    }
    let path = current[path_start..].split(['?', '#']).next().unwrap_or("/");
    let dir = &path[..path.rfind('/').map_or(0, |at| at + 1)];
    Some(format!("{origin}{}{location}", if dir.is_empty() { "/" } else { dir }))
}

/// The response as JSON, or why not. Messages are scrubbed of secrets.
pub fn parse_response(fetched: &Fetched, request: &Prepared) -> Result<Json, (String, String)> {
    check_status(fetched, request)?;
    let host = &fetched.host;
    let text = String::from_utf8_lossy(&fetched.bytes);
    let bytes = fetched.bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&fetched.bytes);
    match serde_json::from_slice::<Json>(bytes) {
        // An API that echoes the request back (headers, query) must not put
        // a secret on the tile.
        Ok(json) if request.secret_values.is_empty() => Ok(json),
        Ok(json) => Ok(redact_json(json, &request.secret_values)),
        Err(_) => {
            let kind = if fetched.content_type.is_empty() { String::new() } else { format!(" ({})", fetched.content_type.split(';').next().unwrap_or("").trim()) };
            let start = request.redact(&first_line(&text));
            let starts = if fetched.bytes.is_empty() { "it is empty".to_string() } else { format!("it starts with: {start}") };
            Err((
                format!("the response from {host} isn't JSON{kind}; {starts}"),
                "Point \"url\" at the API's JSON endpoint (not its web page); some APIs need a format parameter in \"query\" (e.g. \"format\": \"json\").".into(),
            ))
        }
    }
}

/// A non-2xx answer as an error naming the status and the API's own message.
pub fn check_status(fetched: &Fetched, request: &Prepared) -> Result<(), (String, String)> {
    let host = &fetched.host;
    let text = String::from_utf8_lossy(&fetched.bytes);
    if !(200..300).contains(&fetched.status) {
        let said = serde_json::from_slice::<Json>(&fetched.bytes).ok().and_then(|json| super::extract::api_message(&json)).unwrap_or_else(|| first_line(&text));
        let said = request.redact(&said);
        let detail = if said.is_empty() { String::new() } else { format!(": {said}") };
        let fix = match fetched.status {
            401 | 403 => "The server refused the request: check the secret (save a new one on the tile) and that it has the access this API needs.",
            404 => "Check the path in \"url\" and the options it uses.",
            429 => "The API is rate limiting: raise \"refreshSeconds\".",
            400 | 405 | 415 | 422 => "Check \"method\", \"query\", \"headers\" and \"body\" against the API's documentation.",
            500..=599 => "The service had a problem; Dwell tries again later.",
            _ => "Check the request against the API's documentation.",
        };
        return Err((format!("HTTP {} {} from {host}{detail}", fetched.status, reason(fetched.status)), fix.into()));
    }
    Ok(())
}

fn first_line(text: &str) -> String {
    super::runner::clip(text.trim().lines().next().unwrap_or("").trim(), 120)
}

fn reason(status: u16) -> &'static str {
    match status {
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        410 => "Gone",
        415 => "Unsupported Media Type",
        422 => "Unprocessable Content",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn spec(source: Json, secrets: &[&str]) -> Result<UrlSpec, Vec<(Vec<&'static str>, String, String)>> {
        let declared: Vec<String> = secrets.iter().map(|name| name.to_string()).collect();
        parse_spec(source.as_object().unwrap(), &declared)
    }

    #[test]
    fn templates_parse_and_display_without_values() {
        let template = Template::parse("Bearer {{secret.TOKEN}} for {{ option.user | nobody }}").unwrap();
        assert_eq!(template.secrets().collect::<Vec<_>>(), ["TOKEN"]);
        assert_eq!(template.display(), "Bearer {{secret.TOKEN}} for {{option.user| nobody}}");
        assert!(Template::parse("{{secret.X").is_err());
        assert!(Template::parse("{{env.PATH}}").is_err());
        assert!(Template::parse("{{option.a b}}").is_err());
    }

    #[test]
    fn urls_must_be_https_with_a_fixed_host() {
        let errors = |url: &str| spec(json!({ "url": url }), &[]).err().map(|errors| errors[0].1.clone()).unwrap_or_default();
        assert!(errors("http://example.org/x").contains("only fetches https"));
        assert!(errors("ftp://example.org").contains("must start with https://"));
        assert!(errors("https://{{option.host}}/x").contains("in its host"));
        assert!(errors("https://user:pw@example.org/").contains("user name or password"));
        assert!(errors("https://example.org/x?key={{secret.K}}").contains("contains a secret"));
        let ok = spec(json!({ "url": "https://API.Example.org:8443/v1/{{option.repo}}/items", "query": { "q": "a b&c", "n": 5 } }), &[]).unwrap();
        assert_eq!(ok.host, "api.example.org");
        assert_eq!(ok.display_url(), "https://API.Example.org:8443/v1/{{option.repo}}/items?q=a%20b%26c&n=5");
    }

    #[test]
    fn secrets_must_be_declared_and_their_uses_are_named() {
        let source = json!({ "url": "https://api.github.com/graphql", "method": "POST", "headers": { "Authorization": "Bearer {{secret.GITHUB_TOKEN}}" }, "body": { "query": "{ viewer { login } }" } });
        let errors = spec(source.clone(), &[]).unwrap_err();
        assert!(errors[0].1.contains("the Authorization header uses secret GITHUB_TOKEN"), "{errors:?}");
        let parsed = spec(source, &["GITHUB_TOKEN"]).unwrap();
        assert_eq!(parsed.secret_uses(), [SecretUse { name: "GITHUB_TOKEN".into(), place: "the Authorization header".into() }]);
        assert!(spec(json!({ "url": "https://a.org", "body": {} }), &[]).unwrap_err()[0].1.contains("only sent with"));
        assert!(spec(json!({ "url": "https://a.org", "headers": { "Host": "b.org" } }), &[]).unwrap_err()[0].1.contains("not a header name"));
    }

    #[test]
    fn preparing_fills_in_options_secrets_and_encodes() {
        let parsed = spec(
            json!({ "url": "https://api.github.com/repos/{{option.repo}}/pulls", "query": { "state": "{{option.state|open}}", "key": "{{secret.KEY}}" },
                    "headers": { "Authorization": "Bearer {{secret.KEY}}" }, "method": "POST", "body": { "q": "user {{option.repo}}", "n": 3 } }),
            &["KEY"],
        )
        .unwrap();
        let options = json!({ "repo": "slint-ui/slint #1" });
        let secrets = vec![("KEY".to_string(), "s3cr3t+/=".to_string())];
        let prepared = prepare(&parsed, &["uploads.github.com".into()], &Values { widget: "w", options: options.as_object().unwrap(), secrets: &secrets }).unwrap();
        assert_eq!(prepared.url, "https://api.github.com/repos/slint-ui/slint%20%231/pulls?state=open&key=s3cr3t%2B%2F%3D");
        assert_eq!(prepared.headers, [("Authorization".to_string(), "Bearer s3cr3t+/=".to_string())]);
        assert_eq!(serde_json::from_slice::<Json>(prepared.body.as_ref().unwrap()).unwrap(), json!({ "q": "user slint-ui/slint #1", "n": 3 }));
        assert_eq!(prepared.allowed, ["api.github.com", "uploads.github.com"]);
        assert_eq!(prepared.redact("bad key s3cr3t+/= given"), "bad key [secret] given");
        let missing = prepare(&parsed, &[], &Values { widget: "w", options: &Map::new(), secrets: &secrets }).err().unwrap();
        assert!(missing.0.contains("option \"repo\" isn't set") && missing.1.contains("\"custom:w\""), "{missing:?}");
    }

    #[test]
    fn redirects_resolve_and_hosts_are_read() {
        assert_eq!(resolve_location("https://a.org/x/y?z=1", "/b").unwrap(), "https://a.org/b");
        assert_eq!(resolve_location("https://a.org/x/y", "c").unwrap(), "https://a.org/x/c");
        assert_eq!(resolve_location("https://a.org", "//b.org/c").unwrap(), "https://b.org/c");
        assert_eq!(host_of("https://User@B.org:8443/x").unwrap(), "b.org");
    }

    #[test]
    fn responses_report_status_and_non_json_without_secrets() {
        let request = Prepared {
            method: Method::Get,
            url: String::new(),
            headers: Vec::new(),
            body: None,
            timeout: Duration::from_secs(5),
            host: "api.example.org".into(),
            allowed: Vec::new(),
            secret_headers: Vec::new(),
            secret_values: vec!["abcd1234".into()],
        };
        let fetched = |status, body: &str, kind: &str| Fetched { status, content_type: kind.into(), bytes: body.as_bytes().to_vec(), elapsed: Duration::ZERO, host: "api.example.org".into() };
        let (message, fix) = parse_response(&fetched(401, r#"{"message":"Bad credentials: abcd1234"}"#, "application/json"), &request).unwrap_err();
        assert_eq!(message, "HTTP 401 Unauthorized from api.example.org: Bad credentials: [secret]");
        assert!(fix.contains("secret"));
        let (message, _) = parse_response(&fetched(200, "<!DOCTYPE html>\n<html>", "text/html; charset=utf-8"), &request).unwrap_err();
        assert_eq!(message, "the response from api.example.org isn't JSON (text/html); it starts with: <!DOCTYPE html>");
        assert_eq!(parse_response(&fetched(200, "{\"a\":1}", ""), &request).unwrap(), json!({ "a": 1 }));
        // An echo service hands the secret back; the tile must never show it.
        let echoed = parse_response(&fetched(200, r#"{"headers":{"x-token":"abcd1234","abcd1234":["Bearer abcd1234"]}}"#, "application/json"), &request).unwrap();
        assert_eq!(echoed, json!({ "headers": { "x-token": "[secret]", "[secret]": ["Bearer [secret]"] } }));
    }

    /// Live: a public keyless API, and its redirect and status handling.
    /// `cargo test live_url_source -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_url_source() {
        let parsed = spec(json!({ "url": "https://hn.algolia.com/api/v1/search", "query": { "tags": "front_page", "hitsPerPage": "3" } }), &[]).unwrap();
        let prepared = prepare(&parsed, &[], &Values { widget: "w", options: &Map::new(), secrets: &[] }).unwrap();
        let fetched = fetch(&prepared).unwrap();
        let json = parse_response(&fetched, &prepared).unwrap();
        println!("hn: HTTP {} in {:?}, {} hits", fetched.status, fetched.elapsed, json["hits"].as_array().map_or(0, Vec::len));
        // github.com/<x> answers 301 to the canonical address on the same host.
        let parsed = spec(json!({ "url": "https://api.github.com/repos/octocat/hello-world" }), &[]).unwrap();
        let prepared = prepare(&parsed, &[], &Values { widget: "w", options: &Map::new(), secrets: &[] }).unwrap();
        match fetch(&prepared) {
            Ok(fetched) => println!("github: HTTP {} from {}", fetched.status, fetched.host),
            Err(error) => println!("github: {error:?}"),
        }
    }
}
