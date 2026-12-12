use std::collections::BTreeMap;

use serde_yaml::Value;

use crate::error::{MemoryError, Result};
use crate::text::truncate_chars;
use crate::time;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObjectValue {
    Entity(String),
    Literal(String),
}

#[derive(Debug, Clone)]
pub struct ParsedClaim {
    pub subject: String,
    pub predicate: String,
    pub object: ObjectValue,
    pub polarity: i64,
    pub qualifiers: BTreeMap<String, String>,
    pub valid_from: Option<String>,
    pub valid_until: Option<String>,
    pub observed_at: Option<String>,
    pub authority: i64,
    pub method: String,
    pub excerpt: String,
    pub start_line: i64,
    pub end_line: i64,
    pub heading_path: String,
}

#[derive(Debug, Clone)]
pub struct PredicateDecl {
    pub name: String,
    pub functional: bool,
    pub description: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ParsedNote {
    pub id: Option<String>,
    pub title: String,
    pub aliases: Vec<(String, String)>,
    pub predicates: Vec<PredicateDecl>,
    pub claims: Vec<ParsedClaim>,
}

struct Frontmatter {
    yaml: Option<Value>,
    yaml_error: Option<String>,
    end_line: usize,
    body_start: usize,
}

/// YAML anchors and aliases can expand far beyond the file size. A chain of
/// aliases in a small note can exhaust the parser, and vaultorium notes have
/// no need for them, so they are refused before the document is parsed.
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

fn split_frontmatter(lines: &[&str]) -> Frontmatter {
    if lines.first().map(|line| line.trim()) == Some("---")
        && let Some(end) = (1..lines.len()).find(|&i| {
            let line = lines[i].trim();
            line == "---" || line == "..."
        })
    {
        let raw = &lines[1..end];
        let joined = raw.join("\n");
        if yaml_has_anchor_or_alias(&joined) {
            return Frontmatter {
                yaml: None,
                yaml_error: Some(
                    "frontmatter uses YAML anchors or aliases, which are not supported".into(),
                ),
                end_line: end,
                body_start: end + 1,
            };
        }
        let parsed = serde_yaml::from_str::<Value>(&joined);
        let (yaml, yaml_error) = match parsed {
            Ok(value) => (Some(value), None),
            Err(error) => (None, Some(error.to_string())),
        };
        return Frontmatter {
            yaml,
            yaml_error,
            end_line: end,
            body_start: end + 1,
        };
    }
    Frontmatter {
        yaml: None,
        yaml_error: None,
        end_line: 0,
        body_start: 0,
    }
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// Raw YAML list items under `vaultorium: claims:`, with absolute 1-based lines.
fn claim_items(lines: &[&str], start: usize, end: usize) -> Vec<(String, i64, i64)> {
    let mut vault_line = None;
    for (i, line) in lines.iter().enumerate().take(end).skip(start) {
        let trimmed = line.trim_end();
        if trimmed == "vaultorium:" || trimmed.starts_with("vaultorium:") {
            vault_line = Some(i);
            break;
        }
    }
    let Some(vault_line) = vault_line else {
        return Vec::new();
    };
    let vault_indent = indent(lines[vault_line]);
    let mut claims_line = None;
    for (i, line) in lines.iter().enumerate().take(end).skip(vault_line + 1) {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if indent(line) <= vault_indent {
            break;
        }
        if trimmed == "claims:" || trimmed.starts_with("claims:") {
            claims_line = Some(i);
            break;
        }
    }
    let Some(claims_line) = claims_line else {
        return Vec::new();
    };
    let claims_indent = indent(lines[claims_line]);
    let mut item_indent = None;
    for line in lines.iter().take(end).skip(claims_line + 1) {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if indent(line) < claims_indent {
            break;
        }
        if trimmed.starts_with("- ") {
            item_indent = Some(indent(line));
            break;
        }
    }
    let Some(item_indent) = item_indent else {
        return Vec::new();
    };

    let mut items = Vec::new();
    let mut current: Option<(usize, usize)> = None;
    for (i, line) in lines.iter().enumerate().take(end).skip(claims_line + 1) {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let line_indent = indent(line);
        if line_indent < item_indent {
            if let Some((first, last)) = current.take() {
                items.push((first, last));
            }
            break;
        }
        if line_indent == item_indent {
            if trimmed.starts_with("- ") {
                if let Some((first, last)) = current.replace((i, i)) {
                    items.push((first, last));
                }
            } else {
                if let Some((first, last)) = current.take() {
                    items.push((first, last));
                }
                break;
            }
        } else if let Some((_, last)) = current.as_mut() {
            *last = i;
        }
    }
    if let Some((first, last)) = current {
        items.push((first, last));
    }

    items
        .into_iter()
        .map(|(first, last)| {
            let mut text = String::new();
            for (offset, line) in lines[first..=last].iter().enumerate() {
                let line = if offset == 0 {
                    let trimmed = line.trim_start();
                    trimmed.strip_prefix("- ").unwrap_or(trimmed)
                } else {
                    let cut = (item_indent + 2).min(line.len());
                    line.get(cut..).unwrap_or("")
                };
                text.push_str(line.trim_end());
                text.push('\n');
            }
            (text, first as i64 + 1, last as i64 + 1)
        })
        .collect()
}

fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(value) => Some(value.clone()),
        Value::Bool(value) => Some(value.to_string()),
        Value::Number(value) => Some(value.to_string()),
        _ => None,
    }
}

fn qualifiers(value: Option<&Value>) -> Result<BTreeMap<String, String>> {
    let Some(value) = value else {
        return Ok(BTreeMap::new());
    };
    let Value::Mapping(map) = value else {
        return Err(MemoryError::Invalid(
            "claim qualifiers must be a mapping of scalar values".into(),
        ));
    };
    let mut out = BTreeMap::new();
    for (key, value) in map {
        let Value::String(key) = key else {
            return Err(MemoryError::Invalid(
                "qualifier keys must be strings".into(),
            ));
        };
        let value = scalar(value).ok_or_else(|| {
            MemoryError::Invalid(format!("qualifier {key:?} must be a scalar value"))
        })?;
        out.insert(key.trim().to_string(), value.trim().to_string());
    }
    Ok(out)
}

fn polarity(value: Option<&Value>) -> Result<i64> {
    match value {
        None => Ok(1),
        Some(Value::Bool(true)) => Ok(1),
        Some(Value::Bool(false)) => Ok(-1),
        Some(Value::String(value)) => match value.trim().to_ascii_lowercase().as_str() {
            "positive" | "affirmative" | "true" | "yes" => Ok(1),
            "negative" | "negated" | "false" | "no" => Ok(-1),
            other => Err(MemoryError::Invalid(format!(
                "polarity must be positive or negative, got {other:?}"
            ))),
        },
        Some(_) => Err(MemoryError::Invalid(
            "polarity must be a boolean or positive/negative".into(),
        )),
    }
}

fn optional_string(value: Option<&Value>, field: &str) -> Result<Option<String>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(value) => scalar(value)
            .map(Some)
            .ok_or_else(|| MemoryError::Invalid(format!("{field} must be a string"))),
    }
}

fn default_authority(method: &str) -> i64 {
    match method {
        "corrected" => 100,
        "explicit" => 80,
        "extracted" => 50,
        _ => 30,
    }
}

fn claim_from_value(
    value: &Value,
    excerpt: &str,
    start_line: i64,
    end_line: i64,
    heading_path: &str,
) -> Result<ParsedClaim> {
    let Value::Mapping(map) = value else {
        return Err(MemoryError::Invalid(
            "each claim must be a mapping with subject, predicate and object".into(),
        ));
    };
    let get = |key: &str| map.get(key);
    let required = |key: &str| -> Result<String> {
        get(key)
            .and_then(scalar)
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .ok_or_else(|| MemoryError::Invalid(format!("claim is missing {key}")))
    };
    let subject = required("subject")?;
    let predicate = required("predicate")?;
    let object_value = match (get("object"), get("literal")) {
        (Some(_), Some(_)) => {
            return Err(MemoryError::Invalid(
                "a claim must use object or literal, not both".into(),
            ));
        }
        (Some(Value::String(value)), None) => ObjectValue::Entity(value.clone()),
        (Some(Value::Null), None) | (None, None) => {
            return Err(MemoryError::Invalid(
                "claim is missing object or literal".into(),
            ));
        }
        (Some(value), None) => ObjectValue::Literal(
            scalar(value).ok_or_else(|| MemoryError::Invalid("object must be a scalar".into()))?,
        ),
        (None, Some(value)) => ObjectValue::Literal(
            scalar(value).ok_or_else(|| MemoryError::Invalid("literal must be a scalar".into()))?,
        ),
    };
    let method = optional_string(get("method"), "method")?
        .unwrap_or_else(|| "explicit".to_string())
        .trim()
        .to_ascii_lowercase();
    if !matches!(
        method.as_str(),
        "explicit" | "extracted" | "corrected" | "inferred"
    ) {
        return Err(MemoryError::Invalid(format!(
            "method must be explicit, extracted, corrected or inferred, got {method:?}"
        )));
    }
    let authority = match get("authority") {
        None | Some(Value::Null) => default_authority(&method),
        Some(Value::Number(number)) => number
            .as_i64()
            .filter(|value| (0..=100).contains(value))
            .ok_or_else(|| MemoryError::Invalid("authority must be 0..=100".into()))?,
        Some(_) => return Err(MemoryError::Invalid("authority must be an integer".into())),
    };
    Ok(ParsedClaim {
        subject,
        predicate,
        object: object_value,
        polarity: polarity(get("polarity"))?,
        qualifiers: qualifiers(get("qualifiers"))?,
        valid_from: time::parse_from(optional_string(get("valid_from"), "valid_from")?.as_deref())?,
        valid_until: time::parse_until(
            optional_string(get("valid_until"), "valid_until")?.as_deref(),
        )?,
        observed_at: time::normalize_optional(
            optional_string(get("observed_at"), "observed_at")?.as_deref(),
        )?,
        authority,
        method,
        excerpt: truncate_chars(excerpt.trim(), 4000),
        start_line,
        end_line,
        heading_path: heading_path.to_string(),
    })
}

fn claims_from_yaml(
    value: &Value,
    excerpt: &str,
    start_line: i64,
    end_line: i64,
    heading_path: &str,
) -> Result<Vec<ParsedClaim>> {
    let items: &[Value] = match value {
        Value::Sequence(items) => items.as_slice(),
        Value::Mapping(map) if map.contains_key("subject") => std::slice::from_ref(value),
        Value::Mapping(map) => match map.get("claims") {
            Some(Value::Sequence(items)) => items.as_slice(),
            _ => {
                return Err(MemoryError::Invalid(
                    "vaultorium block must be a claim list or a mapping with claims".into(),
                ));
            }
        },
        _ => return Err(MemoryError::Invalid("vaultorium block must be YAML".into())),
    };
    items
        .iter()
        .map(|item| claim_from_value(item, excerpt, start_line, end_line, heading_path))
        .collect()
}

fn heading_path(stack: &[(usize, String)]) -> String {
    stack
        .iter()
        .map(|(_, title)| title.as_str())
        .collect::<Vec<_>>()
        .join(" > ")
}

fn parse_fences(lines: &[&str], body_start: usize, claims: &mut Vec<ParsedClaim>) -> Result<()> {
    let mut stack: Vec<(usize, String)> = Vec::new();
    let mut i = body_start;
    while i < lines.len() {
        let trimmed = lines[i].trim();
        let level = trimmed.chars().take_while(|c| *c == '#').count();
        if level > 0 && trimmed.chars().nth(level) == Some(' ') {
            let title = trimmed[level..].trim().to_string();
            while stack.last().is_some_and(|(existing, _)| *existing >= level) {
                stack.pop();
            }
            stack.push((level, title));
        }
        let info = trimmed.trim_start_matches('`');
        let opening = trimmed.starts_with("```")
            && matches!(
                info.split_whitespace().next(),
                Some("vaultorium" | "vaultorium-claims" | "memory")
            );
        if !opening {
            i += 1;
            continue;
        }
        let content_start = i + 1;
        let mut end = None;
        for (j, line) in lines.iter().enumerate().skip(content_start) {
            if line.trim().starts_with("```") {
                end = Some(j);
                break;
            }
        }
        let Some(end) = end else {
            return Err(MemoryError::Invalid(format!(
                "unclosed vaultorium fence starting at line {}",
                i + 1
            )));
        };
        let content = lines[content_start..end].join("\n");
        if yaml_has_anchor_or_alias(&content) {
            return Err(MemoryError::Invalid(format!(
                "vaultorium fence at line {} uses YAML anchors or aliases, which are not supported",
                i + 1
            )));
        }
        let value: Value = serde_yaml::from_str(&content).map_err(|error| {
            MemoryError::Invalid(format!(
                "invalid YAML in vaultorium fence at line {}: {error}",
                i + 1
            ))
        })?;
        let parsed = claims_from_yaml(
            &value,
            &content,
            content_start as i64 + 1,
            end as i64,
            &heading_path(&stack),
        )?;
        claims.extend(parsed);
        i = end + 1;
    }
    Ok(())
}

fn title_from_body(lines: &[&str], body_start: usize) -> Option<String> {
    lines.iter().skip(body_start).find_map(|line| {
        let trimmed = line.trim();
        trimmed
            .strip_prefix("# ")
            .map(|title| title.trim().to_string())
            .filter(|title| !title.is_empty())
    })
}

fn parse_aliases(value: Option<&Value>) -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    match value {
        None | Some(Value::Null) => {}
        Some(Value::Mapping(map)) => {
            for (alias, canonical) in map {
                let Some(alias) = alias.as_str() else {
                    return Err(MemoryError::Invalid("alias names must be strings".into()));
                };
                let Some(canonical) = scalar(canonical) else {
                    return Err(MemoryError::Invalid(
                        "alias targets must be scalar strings".into(),
                    ));
                };
                out.push((alias.trim().to_string(), canonical.trim().to_string()));
            }
        }
        Some(Value::Sequence(items)) => {
            for item in items {
                let Value::Mapping(map) = item else {
                    return Err(MemoryError::Invalid(
                        "alias entries must be mappings with alias and canonical".into(),
                    ));
                };
                let alias = map
                    .get("alias")
                    .and_then(scalar)
                    .ok_or_else(|| MemoryError::Invalid("alias entry is missing alias".into()))?;
                let canonical = map
                    .get("canonical")
                    .or_else(|| map.get("entity"))
                    .and_then(scalar)
                    .ok_or_else(|| {
                        MemoryError::Invalid("alias entry is missing canonical".into())
                    })?;
                out.push((alias.trim().to_string(), canonical.trim().to_string()));
            }
        }
        Some(_) => {
            return Err(MemoryError::Invalid(
                "vaultorium.aliases must be a mapping or a list".into(),
            ));
        }
    }
    Ok(out)
}

fn parse_predicates(value: Option<&Value>) -> Result<Vec<PredicateDecl>> {
    let mut out = Vec::new();
    let Some(Value::Mapping(map)) = value else {
        return Ok(out);
    };
    for (name, value) in map {
        let Some(name) = name.as_str() else {
            return Err(MemoryError::Invalid(
                "predicate names must be strings".into(),
            ));
        };
        let (functional, description) = match value {
            Value::Bool(functional) => (*functional, None),
            Value::Mapping(map) => (
                map.get("functional")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                map.get("description").and_then(scalar),
            ),
            _ => {
                return Err(MemoryError::Invalid(format!(
                    "predicate {name:?} must be a boolean or mapping"
                )));
            }
        };
        out.push(PredicateDecl {
            name: name.trim().to_string(),
            functional,
            description,
        });
    }
    Ok(out)
}

fn valid_document_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
}

pub fn parse_note(path: &str, text: &str) -> Result<ParsedNote> {
    let lines: Vec<&str> = text.lines().collect();
    let frontmatter = split_frontmatter(&lines);
    if let Some(error) = &frontmatter.yaml_error {
        return Err(MemoryError::Invalid(format!(
            "{path}: frontmatter is not valid YAML: {error}"
        )));
    }
    let vaultorium = frontmatter
        .yaml
        .as_ref()
        .and_then(|value| value.get("vaultorium"));
    let id = vaultorium
        .and_then(|value| value.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| {
            if valid_document_id(value) {
                Ok(value.to_string())
            } else {
                Err(MemoryError::Invalid(format!(
                    "{path}: vaultorium.id may only contain letters, digits, ':', '_', '-' and '.'"
                )))
            }
        })
        .transpose()?;
    let title = vaultorium
        .and_then(|value| value.get("title"))
        .and_then(scalar)
        .or_else(|| {
            frontmatter
                .yaml
                .as_ref()
                .and_then(|value| value.get("title"))
                .and_then(scalar)
        })
        .or_else(|| title_from_body(&lines, frontmatter.body_start))
        .unwrap_or_else(|| {
            std::path::Path::new(path)
                .file_stem()
                .and_then(|name| name.to_str())
                .unwrap_or(path)
                .to_string()
        });
    let aliases = parse_aliases(vaultorium.and_then(|value| value.get("aliases")))?;
    let predicates = parse_predicates(vaultorium.and_then(|value| value.get("predicates")))?;

    let mut claims = Vec::new();
    if frontmatter.yaml.is_some() {
        for (yaml, start, end) in claim_items(
            &lines,
            0,
            if frontmatter.end_line == 0 {
                lines.len()
            } else {
                frontmatter.end_line
            },
        ) {
            let value: Value = serde_yaml::from_str(&yaml).map_err(|error| {
                MemoryError::Invalid(format!(
                    "{path}: invalid claim YAML at line {start}: {error}"
                ))
            })?;
            let excerpt = lines[start as usize - 1..=end as usize - 1].join("\n");
            claims.push(claim_from_value(
                &value,
                &excerpt,
                start,
                end,
                "frontmatter",
            )?);
        }
    }
    parse_fences(&lines, frontmatter.body_start, &mut claims)?;

    Ok(ParsedNote {
        id,
        title: title.trim().to_string(),
        aliases,
        predicates,
        claims,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_frontmatter_claims_and_flags() {
        let note = parse_note(
            "Finance/Crypto.md",
            r#"---
title: Crypto strategy
vaultorium:
  id: crypto-strategy
  aliases:
    BTC: Bitcoin
  predicates:
    keeps:
      functional: true
  claims:
    - subject: user
      predicate: keeps
      object: Tangem
      valid_from: 2026-11-21
      qualifiers:
        purpose: custody
    - subject: user
      predicate: uses
      object: Binance
      valid_until: 2026-03-01
---

# Long term custody
"#,
        )
        .unwrap();
        assert_eq!(note.id.as_deref(), Some("crypto-strategy"));
        assert_eq!(note.title, "Crypto strategy");
        assert_eq!(note.claims.len(), 2);
        assert_eq!(
            note.claims[0].valid_from.as_deref(),
            Some("2026-11-21T00:00:00Z")
        );
        assert_eq!(
            note.claims[1].valid_until.as_deref(),
            Some("2026-03-02T00:00:00Z")
        );
        assert_eq!(note.claims[0].heading_path, "frontmatter");
        assert!(note.predicates[0].functional);
    }

    #[test]
    fn parses_fenced_claims_with_heading() {
        let note = parse_note(
            "Journal/2026-12-01.md",
            "# December\n\n## Decisions\n\n```vaultorium\n- subject: user\n  predicate: chose\n  object: SQLite\n```\n",
        )
        .unwrap();
        assert_eq!(note.claims.len(), 1);
        assert_eq!(note.claims[0].heading_path, "December > Decisions");
        assert!(note.claims[0].excerpt.contains("predicate: chose"));
    }

    #[test]
    fn malformed_frontmatter_is_rejected() {
        let error = parse_note("x.md", "---\nvaultorium: [\n---\n").unwrap_err();
        assert!(error.to_string().contains("frontmatter"));
    }
}
