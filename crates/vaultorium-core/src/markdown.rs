use std::sync::OnceLock;

use regex::Regex;
use serde::Serialize;
use serde_json::Value;

use crate::error::{CoreError, Result};

#[derive(Debug, Clone, Serialize)]
pub struct Heading {
    pub level: u8,
    pub text: String,
    pub line: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Link {
    pub target: String,
    pub heading: Option<String>,
    pub alias: Option<String>,
    pub embed: bool,
    pub kind: &'static str,
    pub external: bool,
    pub line: usize,
}

#[derive(Debug, Clone)]
pub struct ParsedNote {
    pub frontmatter: Option<Value>,
    pub frontmatter_error: Option<String>,
    pub body: String,
    pub tags: Vec<String>,
    pub aliases: Vec<String>,
    pub headings: Vec<Heading>,
    pub links: Vec<Link>,
}

/// Split a note into its YAML frontmatter and body. The opening `---` must be
/// the first non-BOM line and the closing delimiter must be a whole line.
pub fn split_frontmatter(raw: &str) -> (Option<&str>, &str) {
    let text = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let mut lines = text.split_inclusive('\n');
    let Some(first) = lines.next() else {
        return (None, text);
    };
    if first.trim_end_matches(['\r', '\n']) != "---" {
        return (None, text);
    }

    let mut offset = first.len();
    let frontmatter_start = offset;
    for line in lines {
        let clean = line.trim_end_matches(['\r', '\n']);
        if clean == "---" || clean == "..." {
            let frontmatter = &text[frontmatter_start..offset];
            let body_start = offset + line.len();
            return (Some(frontmatter), &text[body_start..]);
        }
        offset += line.len();
    }

    // An unterminated block is just content; Obsidian will show the dashes.
    (None, text)
}

/// Number of file lines occupied by the frontmatter block, including both
/// delimiters. Body-relative line numbers add this to report file lines.
pub fn body_line_offset(raw: &str) -> usize {
    let (_, body) = split_frontmatter(raw);
    let consumed = raw.len() - body.len();
    raw[..consumed].matches('\n').count()
}

/// YAML anchors and aliases can expand far beyond the file size, so they are
/// refused before the document is parsed. See the memory parser's guard.
fn yaml_has_anchor_or_alias(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut previous = 0u8;
    for (index, byte) in bytes.iter().copied().enumerate() {
        if byte != b'&' && byte != b'*' {
            previous = byte;
            continue;
        }
        let boundary = index == 0
            || matches!(
                previous,
                b' ' | b'\t' | b'\n' | b'\r' | b'-' | b'[' | b',' | b'{' | b':'
            );
        let next = bytes.get(index + 1).copied().unwrap_or(0);
        if boundary && (next.is_ascii_alphanumeric() || next == b'_' || next == b'-') {
            return true;
        }
        previous = byte;
    }
    false
}

fn yaml_to_json(frontmatter: &str) -> std::result::Result<Option<Value>, String> {
    if frontmatter.trim().is_empty() {
        return Ok(None);
    }
    if yaml_has_anchor_or_alias(frontmatter) {
        return Err("frontmatter uses YAML anchors or aliases, which are not supported".into());
    }
    let yaml: serde_yaml::Value =
        serde_yaml::from_str(frontmatter).map_err(|error| error.to_string())?;
    if yaml.is_null() {
        return Ok(None);
    }
    serde_json::to_value(&yaml)
        .map(Some)
        .map_err(|error| error.to_string())
}

fn frontmatter_strings(frontmatter: &Value, keys: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for key in keys {
        match frontmatter.get(*key) {
            Some(Value::String(value)) => out.push(value.clone()),
            Some(Value::Array(values)) => {
                for value in values {
                    if let Value::String(value) = value {
                        out.push(value.clone());
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn normalize_tag(tag: &str) -> Option<String> {
    let tag = tag.trim().trim_start_matches('#').trim();
    if tag.is_empty() {
        None
    } else {
        Some(tag.to_string())
    }
}

fn dedupe(values: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out = Vec::new();
    for value in values {
        if !out.iter().any(|existing| existing == &value) {
            out.push(value);
        }
    }
    out
}

fn strip_inline_code(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut in_code = false;
    for ch in line.chars() {
        if ch == '`' {
            in_code = !in_code;
            continue;
        }
        if !in_code {
            out.push(ch);
        }
    }
    out
}

fn tag_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?:^|[ \t])#([A-Za-z0-9_][A-Za-z0-9_/-]*)").expect("tag regex"))
}

fn heading_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(#{1,6})[ \t]+(.+?)[ \t]*#*[ \t]*$").expect("heading regex"))
}

fn wikilink_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(!?)\[\[([^\[\]]+)\]\]").expect("wikilink regex"))
}

fn markdown_link_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(!?)\[([^\[\]]*)\]\(([^()\s]+)(?:\s+"[^"]*")?\)"#)
            .expect("markdown link regex")
    })
}

fn inline_tags(body: &str) -> Vec<String> {
    let mut tags = Vec::new();
    let mut fence: Option<String> = None;

    for line in body.lines() {
        let trimmed = line.trim_start();
        if let Some(active) = &fence {
            if trimmed.starts_with(active.as_str()) {
                fence = None;
            }
            continue;
        }
        if trimmed.starts_with("```") {
            fence = Some("```".into());
            continue;
        }
        if trimmed.starts_with("~~~") {
            fence = Some("~~~".into());
            continue;
        }

        let line = strip_inline_code(line);
        for capture in tag_regex().captures_iter(&line) {
            if let Some(tag) = capture.get(1).and_then(|m| normalize_tag(m.as_str())) {
                tags.push(tag);
            }
        }
    }

    dedupe(tags)
}

fn headings(body: &str, offset: usize) -> Vec<Heading> {
    let mut out = Vec::new();
    let mut fence: Option<&str> = None;

    for (index, line) in body.lines().enumerate() {
        let trimmed = line.trim_start();
        if let Some(active) = fence {
            if trimmed.starts_with(active) {
                fence = None;
            }
            continue;
        }
        if trimmed.starts_with("```") {
            fence = Some("```");
            continue;
        }
        if trimmed.starts_with("~~~") {
            fence = Some("~~~");
            continue;
        }
        if let Some(capture) = heading_regex().captures(line) {
            let level = capture.get(1).map_or(0, |m| m.as_str().len() as u8);
            let text = capture
                .get(2)
                .map(|m| m.as_str().trim().to_string())
                .unwrap_or_default();
            if !text.is_empty() {
                out.push(Heading {
                    level,
                    text,
                    line: index + 1 + offset,
                });
            }
        }
    }

    out
}

fn mask_code(body: &str) -> String {
    let mut bytes = body.as_bytes().to_vec();
    let mut fence: Option<String> = None;
    let mut line_start = 0usize;

    for line in body.split_inclusive('\n') {
        let content_len = line.trim_end_matches('\n').len();
        let content = &line[..content_len];
        let trimmed = content.trim_start();
        let mut mask_line = false;

        if let Some(active) = &fence {
            if trimmed.starts_with(active.as_str()) {
                fence = None;
            }
            mask_line = true;
        } else if trimmed.starts_with("```") {
            fence = Some("```".into());
            mask_line = true;
        } else if trimmed.starts_with("~~~") {
            fence = Some("~~~".into());
            mask_line = true;
        }

        if mask_line {
            for byte in &mut bytes[line_start..line_start + content.len()] {
                *byte = b' ';
            }
        } else {
            let mut in_code = false;
            for (offset, ch) in content.char_indices() {
                if ch == '`' {
                    in_code = !in_code;
                    for byte in &mut bytes[line_start + offset..line_start + offset + ch.len_utf8()]
                    {
                        *byte = b' ';
                    }
                } else if in_code {
                    for byte in &mut bytes[line_start + offset..line_start + offset + ch.len_utf8()]
                    {
                        *byte = b' ';
                    }
                }
            }
        }

        line_start += line.len();
    }

    String::from_utf8(bytes).unwrap_or_else(|_| body.to_string())
}

fn links(body: &str, offset: usize) -> Vec<Link> {
    let masked = mask_code(body);
    let mut found: Vec<(usize, Link)> = Vec::new();

    for capture in wikilink_regex().captures_iter(&masked) {
        let whole = capture.get(0).expect("wikilink match");
        let inner = capture.get(2).map_or("", |m| m.as_str());
        let (left, alias) = match inner.split_once('|') {
            Some((left, alias)) => (left, Some(alias.trim().to_string())),
            None => (inner, None),
        };
        let (target, heading) = match left.split_once('#') {
            Some((target, heading)) => (target.trim(), Some(heading.trim().to_string())),
            None => (left.trim(), None),
        };
        found.push((
            whole.start(),
            Link {
                target: target.to_string(),
                heading: heading.filter(|value| !value.is_empty()),
                alias: alias.filter(|value| !value.is_empty()),
                embed: capture.get(1).is_some_and(|m| m.as_str() == "!"),
                kind: "wikilink",
                external: false,
                line: body[..whole.start()].lines().count() + 1 + offset,
            },
        ));
    }

    for capture in markdown_link_regex().captures_iter(&masked) {
        let whole = capture.get(0).expect("markdown match");
        let raw_target = capture.get(3).map_or("", |m| m.as_str());
        let raw_target = raw_target.trim_matches('<').trim_matches('>');
        let external = raw_target.starts_with("http://")
            || raw_target.starts_with("https://")
            || raw_target.starts_with("mailto:")
            || raw_target.starts_with("obsidian://")
            || raw_target.starts_with("tel:")
            || raw_target.starts_with("ftp://");
        let (target, heading) = if external {
            (raw_target, None)
        } else {
            match raw_target.split_once('#') {
                Some((target, heading)) => (target, Some(heading.trim().to_string())),
                None => (raw_target, None),
            }
        };
        found.push((
            whole.start(),
            Link {
                target: target.trim().to_string(),
                heading: heading.filter(|value| !value.is_empty()),
                alias: capture
                    .get(2)
                    .map(|m| m.as_str().trim().to_string())
                    .filter(|value| !value.is_empty()),
                embed: capture.get(1).is_some_and(|m| m.as_str() == "!"),
                kind: "markdown",
                external,
                line: body[..whole.start()].lines().count() + 1 + offset,
            },
        ));
    }

    found.sort_by_key(|(start, _)| *start);
    found.into_iter().map(|(_, link)| link).collect()
}

pub fn parse(raw: &str) -> ParsedNote {
    let (frontmatter_raw, body) = split_frontmatter(raw);
    let offset = body_line_offset(raw);
    let (frontmatter, frontmatter_error) = match frontmatter_raw {
        Some(raw) => match yaml_to_json(raw) {
            Ok(value) => (value, None),
            Err(error) => (None, Some(error)),
        },
        None => (None, None),
    };

    let mut tags = Vec::new();
    let mut aliases = Vec::new();
    if let Some(frontmatter) = &frontmatter {
        tags.extend(
            frontmatter_strings(frontmatter, &["tags", "tag"])
                .into_iter()
                .filter_map(|tag| normalize_tag(&tag)),
        );
        aliases.extend(
            frontmatter_strings(frontmatter, &["aliases", "alias"])
                .into_iter()
                .map(|alias| alias.trim().to_string())
                .filter(|alias| !alias.is_empty()),
        );
    }
    tags.extend(inline_tags(body));

    ParsedNote {
        frontmatter,
        frontmatter_error,
        body: body.to_string(),
        tags: dedupe(tags),
        aliases: dedupe(aliases),
        headings: headings(body, offset),
        links: links(body, offset),
    }
}

pub fn title(parsed: &ParsedNote, fallback: &str) -> String {
    parsed
        .headings
        .iter()
        .find(|heading| heading.level == 1)
        .map(|heading| heading.text.clone())
        .unwrap_or_else(|| fallback.to_string())
}

/// Render a body with an optional YAML frontmatter object. `Value::Null`
/// removes the frontmatter block, which is useful for set_frontmatter.
pub fn render(frontmatter: Option<&Value>, body: &str) -> Result<String> {
    let Some(frontmatter) = frontmatter else {
        return Ok(body.to_string());
    };
    if frontmatter.is_null() {
        return Ok(body.to_string());
    }
    let yaml = serde_yaml::to_string(frontmatter)
        .map_err(|error| CoreError::invalid(format!("frontmatter is not valid YAML: {error}")))?;
    let yaml = yaml.trim_end();
    if yaml.is_empty() {
        return Ok(body.to_string());
    }
    Ok(format!("---\n{yaml}\n---\n\n{body}"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn frontmatter_shifts_lines_to_file_numbers() {
        let note = "---\ntags: [x]\n---\n\n# Head\n\n[[Target]]\n";
        let parsed = parse(note);
        assert_eq!(body_line_offset(note), 3);
        assert_eq!(parsed.headings[0].line, 5);
        assert_eq!(parsed.links[0].line, 7);
    }

    #[test]
    fn parses_frontmatter_tags_links_and_headings() {
        let raw = r##"---
title: Hello
tags: [project, "#idea"]
aliases: [hi]
---
# Hello

Body with #inline and [[Other#Part|alias]].

```md
#not-a-tag [[Ignored]]
```
"##;
        let parsed = parse(raw);
        assert_eq!(parsed.frontmatter.as_ref().unwrap()["title"], "Hello");
        assert_eq!(parsed.tags, vec!["project", "idea", "inline"]);
        assert_eq!(parsed.aliases, vec!["hi"]);
        assert_eq!(parsed.headings.len(), 1);
        assert_eq!(parsed.headings[0].text, "Hello");
        assert!(parsed.links.iter().any(|link| {
            link.target == "Other"
                && link.heading.as_deref() == Some("Part")
                && link.alias.as_deref() == Some("alias")
        }));
        assert!(!parsed.links.iter().any(|link| link.target == "Ignored"));
    }

    #[test]
    fn unterminated_frontmatter_is_body() {
        let raw = "---\ntitle: no close\n# heading\n";
        let parsed = parse(raw);
        assert!(parsed.frontmatter.is_none());
        assert_eq!(parsed.body, raw);
        assert!(parsed.frontmatter_error.is_none());
    }

    #[test]
    fn renders_frontmatter() {
        let rendered = render(Some(&json!({"tags": ["a"]})), "# Body\n").unwrap();
        assert!(rendered.starts_with("---\n"));
        assert!(rendered.contains("tags:"));
        assert!(rendered.ends_with("# Body\n"));
    }
}
