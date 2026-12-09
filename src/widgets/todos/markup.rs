//! Task text as the Kotlin app showed it: a small Markdown subset
//! (`[text](url)`, `**bold**`, `*italic*`, `` `code` ``, `~~strike~~`),
//! because Todoist stores titles and notes as Markdown.
//!
//! Slint's `StyledText` draws it, but takes full CommonMark, where a title
//! like "1. call Ann" or "# 42" would turn into a list or be refused. So the
//! text is parsed here into the subset's spans, and those are written back
//! out as Markdown in which every other character is escaped: Slint then
//! sees exactly the subset, whatever the user typed.

use slint::StyledText;

#[derive(Clone, Debug, PartialEq)]
pub enum Span {
    Text(String),
    Bold(Vec<Span>),
    Italic(Vec<Span>),
    Strike(Vec<Span>),
    Code(String),
    Link { label: Vec<Span>, url: String },
}

/// The link as it may be opened: http, https and mailto only. Anything else
/// (`file:`, `javascript:`, a leading `-` that a launcher would read as an
/// option) is not a link.
pub fn allowed_link(url: &str) -> Option<&str> {
    let url = url.trim();
    let lower = url.to_ascii_lowercase();
    let known = ["https://", "http://", "mailto:"].iter().any(|scheme| lower.starts_with(scheme) && lower.len() > scheme.len());
    let clean = !url.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '<' | '>' | '"' | '`'));
    (known && clean).then_some(url)
}

/// A bare address without its scheme, `www.` and closing slash, as the rows
/// have always shown it.
fn short_url(url: &str) -> String {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")).unwrap_or(url);
    rest.strip_prefix("www.").unwrap_or(rest).trim_end_matches('/').to_string()
}

/// One line of task text. With `bare_links`, an address typed as it is
/// becomes a link too (the sheet); without, only its short form is shown.
pub fn parse(line: &str, bare_links: bool) -> Vec<Span> {
    // Four leading blanks would be a code block to CommonMark.
    let chars: Vec<char> = line.trim().chars().collect();
    let mut spans = Vec::new();
    walk(&chars, bare_links, true, &mut spans);
    spans
}

fn push_text(spans: &mut Vec<Span>, text: &str) {
    match spans.last_mut() {
        Some(Span::Text(last)) => last.push_str(text),
        _ => spans.push(Span::Text(text.to_string())),
    }
}

fn find(chars: &[char], from: usize, mark: &[char]) -> Option<usize> {
    (from..chars.len().saturating_sub(mark.len() - 1)).find(|at| chars[*at..].starts_with(mark))
}

fn is_punct(c: char) -> bool {
    c.is_ascii_punctuation()
}

/// CommonMark only opens and closes emphasis where the marks "flank" the
/// text. A pair it would not accept must stay literal here as well, or the
/// marks would come back on screen.
fn flanks(chars: &[char], open: usize, close: usize, mark: usize) -> bool {
    let (first, last) = (chars[open + mark], chars[close - 1]);
    let before = open.checked_sub(1).map(|at| chars[at]);
    let after = chars.get(close + mark).copied();
    let edge = |c: Option<char>| c.is_none_or(|c| c.is_whitespace() || is_punct(c));
    !first.is_whitespace() && !last.is_whitespace() && (!is_punct(first) || edge(before)) && (!is_punct(last) || edge(after))
}

fn walk(chars: &[char], bare_links: bool, links: bool, spans: &mut Vec<Span>) {
    let mut at = 0;
    while at < chars.len() {
        let rest = &chars[at..];
        if links && rest[0] == '[' {
            if let Some((label, url, used)) = link_at(rest) {
                let mut inner = Vec::new();
                walk(&label, false, false, &mut inner);
                match allowed_link(&url) {
                    Some(url) => spans.push(Span::Link { label: inner, url: url.to_string() }),
                    // Not a link Dwell would open: its label, as text.
                    None => spans.extend(inner),
                }
                at += used;
                continue;
            }
        }
        let pair: Option<(&[char], fn(Vec<Span>) -> Span)> = if rest.starts_with(&['*', '*']) {
            Some((&['*', '*'], Span::Bold))
        } else if rest.starts_with(&['_', '_']) {
            Some((&['_', '_'], Span::Bold))
        } else if rest.starts_with(&['~', '~']) {
            Some((&['~', '~'], Span::Strike))
        } else if rest[0] == '*' {
            // `_` alone is not italic: it sits inside too many plain words
            // and addresses to flip safely (the Kotlin app's rule).
            Some((&['*'], Span::Italic))
        } else {
            None
        };
        if let Some((mark, make)) = pair {
            let width = mark.len();
            let close = find(chars, at + width + 1, mark).filter(|close| flanks(chars, at, *close, width));
            // `__init__` is a word, not bold.
            let inside_word = mark[0] == '_'
                && close.is_some_and(|close| at.checked_sub(1).is_some_and(|b| chars[b].is_alphanumeric()) || chars.get(close + width).is_some_and(|c| c.is_alphanumeric()));
            if let Some(close) = close.filter(|_| !inside_word) {
                let mut inner = Vec::new();
                walk(&chars[at + width..close], bare_links, links, &mut inner);
                spans.push(make(inner));
                at = close + width;
                continue;
            }
            push_text(spans, &mark.iter().collect::<String>());
            at += width;
            continue;
        }
        if rest[0] == '`' {
            if let Some(close) = find(chars, at + 1, &['`']) {
                let code: String = chars[at + 1..close].iter().collect();
                if !code.trim().is_empty() {
                    spans.push(Span::Code(code.trim().to_string()));
                    at = close + 1;
                    continue;
                }
            }
        }
        let starts_word = at == 0 || chars[at - 1].is_whitespace();
        if starts_word && (rest.starts_with(&['h', 't', 't', 'p', ':', '/', '/']) || rest.starts_with(&['h', 't', 't', 'p', 's', ':', '/', '/'])) {
            let end = rest.iter().position(|c| c.is_whitespace()).unwrap_or(rest.len());
            // "see https://example.com." ends the sentence, not the address.
            let mut url_end = end;
            while url_end > 0 && matches!(rest[url_end - 1], '.' | ',' | ';' | ':' | '!' | '?' | ')' | '*' | '~') {
                url_end -= 1;
            }
            let url: String = rest[..url_end].iter().collect();
            let short = short_url(&url);
            if !short.is_empty() {
                match allowed_link(&url).filter(|_| bare_links && links) {
                    Some(url) => spans.push(Span::Link { label: vec![Span::Text(short)], url: url.to_string() }),
                    None => push_text(spans, &short),
                }
                at += url_end;
                continue;
            }
        }
        push_text(spans, &rest[0].to_string());
        at += 1;
    }
}

/// `[label](url)` at the start of `chars`: (label, url, characters used).
/// The label holds no `]`, the address no space or `)`.
fn link_at(chars: &[char]) -> Option<(Vec<char>, String, usize)> {
    let close = chars.iter().position(|c| *c == ']').filter(|close| *close > 1)?;
    if chars.get(close + 1) != Some(&'(') {
        return None;
    }
    let from = close + 2;
    let end = from + chars[from..].iter().position(|c| *c == ')' || c.is_whitespace())?;
    (chars[end] == ')' && end > from).then(|| (chars[1..close].to_vec(), chars[from..end].iter().collect(), end + 1))
}

pub fn plain(spans: &[Span]) -> String {
    let mut text = String::new();
    for span in spans {
        match span {
            Span::Text(part) | Span::Code(part) => text.push_str(part),
            Span::Bold(inner) | Span::Italic(inner) | Span::Strike(inner) | Span::Link { label: inner, .. } => text.push_str(&plain(inner)),
        }
    }
    text
}

/// Whether drawing the spans styled shows anything plain text would not.
pub fn is_rich(spans: &[Span]) -> bool {
    spans.iter().any(|span| !matches!(span, Span::Text(_)))
}

#[cfg(test)]
pub fn has_link(spans: &[Span]) -> bool {
    spans.iter().any(|span| match span {
        Span::Link { .. } => true,
        Span::Bold(inner) | Span::Italic(inner) | Span::Strike(inner) => has_link(inner),
        _ => false,
    })
}

fn escape(text: &str, out: &mut String) {
    for c in text.chars() {
        if is_punct(c) {
            out.push('\\');
        }
        out.push(c);
    }
}

fn write(spans: &[Span], out: &mut String) {
    for span in spans {
        match span {
            Span::Text(text) => escape(text, out),
            Span::Bold(inner) => wrap("**", inner, out),
            Span::Italic(inner) => wrap("*", inner, out),
            Span::Strike(inner) => wrap("~~", inner, out),
            Span::Code(code) => {
                out.push('`');
                out.push_str(code);
                out.push('`');
            }
            Span::Link { label, url } => {
                out.push('[');
                write(label, out);
                out.push_str("](<");
                out.push_str(&url.replace('\\', "%5C"));
                out.push_str(">)");
            }
        }
    }
}

fn wrap(mark: &str, inner: &[Span], out: &mut String) {
    out.push_str(mark);
    write(inner, out);
    out.push_str(mark);
}

/// The spans as Markdown that means the same in CommonMark.
pub fn to_markdown(spans: &[Span]) -> String {
    let mut out = String::new();
    write(spans, &mut out);
    out
}

/// What a task row shows.
pub struct Title {
    pub plain: String,
    /// Has something to style; otherwise the row keeps its plain `Text`,
    /// which elides and costs less.
    pub rich: bool,
    pub styled: StyledText,
}

/// A title: one line, runs of blanks collapsed.
pub fn title(raw: &str, bare_links: bool) -> Title {
    let line = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let spans = parse(&line, bare_links);
    let plain = plain(&spans);
    match StyledText::from_markdown(&to_markdown(&spans)) {
        Ok(styled) if is_rich(&spans) => Title { plain, rich: true, styled },
        // Refused by Slint (should not happen, the text is escaped): the
        // plain text is always right.
        _ => Title { rich: false, styled: StyledText::from_plain_text(&plain), plain },
    }
}

/// Notes: several lines, each parsed by itself. `None` when there is
/// nothing a plain text field does not already show.
pub fn notes(raw: &str) -> Option<StyledText> {
    let lines: Vec<Vec<Span>> = raw.trim_end().lines().map(|line| parse(line.trim(), true)).collect();
    if !lines.iter().any(|line| is_rich(line)) {
        return None;
    }
    // A paragraph each: Slint draws a paragraph per line anyway, and an
    // empty line in between would only add height.
    let markdown = lines.iter().filter(|line| !line.is_empty()).map(|line| to_markdown(line)).collect::<Vec<_>>().join("\n\n");
    StyledText::from_markdown(&markdown).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(part: &str) -> Span {
        Span::Text(part.to_string())
    }

    #[test]
    fn the_subset_parses_into_spans() {
        assert_eq!(
            parse("Read [the **RFC**](https://example.com/rfc) *today*, ~~not~~ `now()`", false),
            vec![
                text("Read "),
                Span::Link { label: vec![text("the "), Span::Bold(vec![text("RFC")])], url: "https://example.com/rfc".into() },
                text(" "),
                Span::Italic(vec![text("today")]),
                text(", "),
                Span::Strike(vec![text("not")]),
                text(" "),
                Span::Code("now()".into()),
            ]
        );
        assert_eq!(parse("__bold__ and snake_case and a__b__c", false), vec![Span::Bold(vec![text("bold")]), text(" and snake_case and a__b__c")]);
    }

    #[test]
    fn broken_markup_stays_as_typed() {
        for raw in ["**unclosed", "[x](", "[x](y z)", "a * b * c", "2 ** 3", "`", "``", "~~", "[]()", "]( )", "*", "** **", "a_b_c", "[a](b"] {
            let spans = parse(raw, true);
            assert!(!is_rich(&spans), "{raw:?} became {spans:?}");
            assert_eq!(plain(&spans), raw);
        }
    }

    #[test]
    fn bare_addresses_are_shortened_and_linked_only_when_asked() {
        assert_eq!(plain(&parse("Check https://www.example.com/a/ now", false)), "Check example.com/a now");
        assert!(!is_rich(&parse("Check https://www.example.com/a/ now", false)));
        assert_eq!(
            parse("see https://example.com/x.", true),
            vec![text("see "), Span::Link { label: vec![text("example.com/x")], url: "https://example.com/x".into() }, text(".")]
        );
        // Inside a word it is not an address.
        assert!(!is_rich(&parse("nothttps://example.com", true)));
    }

    #[test]
    fn only_web_and_mail_links_open() {
        for good in ["https://example.com/a?b=c#d", "http://example.com", "HTTPS://EXAMPLE.COM", "mailto:someone@example.com"] {
            assert_eq!(allowed_link(good), Some(good));
        }
        for bad in ["file:///C:/Windows/system32/calc.exe", "javascript:alert(1)", "-oProxyCommand=x", "example.com", "https://", "ms-settings:", "C:\\x.exe", "https://a b", "https://a\"b", "", "jar:https://example.com"] {
            assert_eq!(allowed_link(bad), None, "{bad}");
        }
        // A link Dwell would not open keeps its label and is not a link.
        let spans = parse("[run](file:///C:/x.exe) it", true);
        assert!(!has_link(&spans));
        assert_eq!(plain(&spans), "run it");
    }

    #[test]
    fn slint_accepts_whatever_is_typed_and_shows_the_same_text() {
        let nasty = [
            "1. call Ann",
            "# 42",
            "- [ ] box",
            "> quote",
            "<b>bold</b> & &amp; <script>",
            "    indented",
            "a | b | c",
            "![img](https://example.com/a.png)",
            "**\"quoted\"**x and x**\"y\"**",
            "*a **b** c*",
            "[**x**](https://example.com/(a)) tail",
            "back\\slash \\* and ***three***",
            "~~a~~b~~c~~",
            "emoji 🎉 **日本語**",
            "`code with * and _`",
            "---",
            "+ plus",
            "line with trailing backslash \\",
            "[a]: https://example.com",
            "https://example.com/a_b_c*d",
        ];
        for raw in nasty {
            for bare in [false, true] {
                let spans = parse(raw, bare);
                let markdown = to_markdown(&spans);
                let styled = StyledText::from_markdown(&markdown).unwrap_or_else(|why| panic!("{raw:?} -> {markdown:?}: {why}"));
                // No public way to read the text back; the debug form has it.
                let shown = format!("{styled:?}");
                let want = format!("{:?}", plain(&spans));
                assert!(shown.contains(&format!("text: {want}")), "{raw:?} -> {markdown:?} shows {shown}, wanted {want}");
            }
        }
    }

    #[test]
    fn titles_fall_back_to_plain_text() {
        let plain_one = title("  spaced   out  ", false);
        assert!(!plain_one.rich);
        assert_eq!(plain_one.plain, "spaced out");
        let rich = title("Fix **this**", false);
        assert!(rich.rich);
        assert_eq!(rich.plain, "Fix this");
        assert!(notes("just\ntext").is_none());
        assert!(notes("see https://example.com\n\n**why**").is_some());
    }
}
