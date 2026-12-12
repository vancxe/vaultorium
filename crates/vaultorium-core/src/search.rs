use std::collections::HashMap;
use std::path::Path;

use regex::Regex;
use serde_json::{Value, json};

use crate::error::{CoreError, Result};
use crate::markdown;
use crate::vault::{Vault, folder_matches, title_from_path};
use vaultorium_types::{
    ListAttachmentsArgs, ListFoldersArgs, ListNotesArgs, ListPropertiesArgs, ListTagsArgs,
    NotesByTagArgs, SearchNotesArgs,
};

const MAX_SCAN_BYTES: usize = crate::vault::MAX_NOTE_BYTES;

#[derive(Debug, Default)]
struct Query {
    terms: Vec<String>,
    phrases: Vec<String>,
    tags: Vec<String>,
    paths: Vec<String>,
    files: Vec<String>,
    negatives: Vec<String>,
}

pub fn list_notes(vault: &Vault, args: &ListNotesArgs) -> Result<Value> {
    let folder = normalized_folder(args.folder.as_deref());
    let glob = args.glob.as_deref().map(compile_glob).transpose()?;
    let limit = clamp_limit(args.limit, 100, 500);

    let mut filtered = Vec::new();
    for file in vault.walk_notes()? {
        if !folder_matches(&file.path, folder.as_deref()) {
            continue;
        }
        if let Some(glob) = &glob
            && !glob.is_match(&file.path)
        {
            continue;
        }
        if let Some(cursor) = &args.cursor
            && file.path.as_str() <= cursor.as_str()
        {
            continue;
        }
        filtered.push(file);
    }

    let total = filtered.len();
    let more = total > limit;
    filtered.truncate(limit);
    let next_cursor = more
        .then(|| filtered.last().map(|file| file.path.clone()))
        .flatten();

    let notes = filtered
        .iter()
        .map(|file| {
            json!({
                "path": file.path,
                "title": title_from_path(&file.path),
                "size": file.size,
                "modified": file.modified,
            })
        })
        .collect::<Vec<_>>();

    Ok(json!({
        "vault": vault.alias(),
        "notes": notes,
        "total": total,
        "next_cursor": next_cursor,
    }))
}

pub fn list_folders(vault: &Vault, args: &ListFoldersArgs) -> Result<Value> {
    let folder = normalized_folder(args.folder.as_deref());
    let limit = clamp_limit(args.limit, 500, 2000);
    let mut folders = vault
        .folders()?
        .into_iter()
        .filter(|path| folder_matches(path, folder.as_deref()))
        .collect::<Vec<_>>();
    let total = folders.len();
    folders.truncate(limit);
    Ok(json!({
        "vault": vault.alias(),
        "folders": folders,
        "total": total,
    }))
}

pub fn list_attachments(vault: &Vault, args: &ListAttachmentsArgs) -> Result<Value> {
    let folder = normalized_folder(args.folder.as_deref());
    let limit = clamp_limit(args.limit, 200, 1000);
    let mut attachments = Vec::new();
    for file in vault.walk_all()? {
        if vault.settings.allows_extension(Path::new(&file.path)) {
            continue;
        }
        if !folder_matches(&file.path, folder.as_deref()) {
            continue;
        }
        attachments.push(file);
    }
    let total = attachments.len();
    attachments.truncate(limit);
    let attachments = attachments
        .into_iter()
        .map(|file| {
            json!({
                "path": file.path,
                "name": Path::new(&file.path).file_name().map(|name| name.to_string_lossy().to_string()).unwrap_or_default(),
                "extension": Path::new(&file.path).extension().map(|value| value.to_string_lossy().to_string()).unwrap_or_default(),
                "size": file.size,
                "modified": file.modified,
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({
        "vault": vault.alias(),
        "attachments": attachments,
        "total": total,
    }))
}

pub fn list_properties(vault: &Vault, args: &ListPropertiesArgs) -> Result<Value> {
    let folder = normalized_folder(args.folder.as_deref());
    let limit = clamp_limit(args.limit, 200, 1_000);
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut scanned = 0usize;
    let mut errors = 0usize;
    for file in vault.walk_notes()? {
        if !folder_matches(&file.path, folder.as_deref()) {
            continue;
        }
        let Ok((text, _)) = vault.read_text(&file.path, MAX_SCAN_BYTES) else {
            errors += 1;
            continue;
        };
        scanned += 1;
        let parsed = markdown::parse(&text);
        let Some(Value::Object(frontmatter)) = parsed.frontmatter else {
            continue;
        };
        for key in frontmatter.keys() {
            *counts.entry(key.clone()).or_default() += 1;
        }
    }
    let mut keys = counts.into_iter().collect::<Vec<_>>();
    keys.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
    let total = keys.len();
    keys.truncate(limit);
    Ok(json!({
        "vault": vault.alias(),
        "properties": keys.into_iter().map(|(key, count)| json!({"key": key, "count": count})).collect::<Vec<_>>(),
        "total": total,
        "scanned": scanned,
        "errors": errors,
    }))
}

pub fn list_tags(vault: &Vault, args: &ListTagsArgs) -> Result<Value> {
    let min_count = args.min_count.unwrap_or(1).max(1);
    let limit = clamp_limit(args.limit, 200, 1000);
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut note_count = 0usize;

    for file in vault.walk_notes()? {
        let Ok((text, _)) = vault.read_text(&file.path, MAX_SCAN_BYTES) else {
            continue;
        };
        let parsed = markdown::parse(&text);
        note_count += 1;
        for tag in parsed.tags {
            *counts.entry(tag).or_default() += 1;
        }
    }

    let mut counts = counts
        .into_iter()
        .filter(|(_, count)| *count >= min_count)
        .collect::<Vec<_>>();
    counts.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
    let total = counts.len();
    counts.truncate(limit);
    Ok(json!({
        "vault": vault.alias(),
        "tags": counts.into_iter().map(|(tag, count)| json!({"tag": tag, "count": count})).collect::<Vec<_>>(),
        "total": total,
        "note_count": note_count,
    }))
}

pub fn notes_by_tag(vault: &Vault, args: &NotesByTagArgs) -> Result<Value> {
    let wanted = args.tag.trim().trim_start_matches('#').to_lowercase();
    if wanted.is_empty() {
        return Err(CoreError::invalid("tag must not be empty"));
    }
    let limit = clamp_limit(args.limit, 100, 500);
    let mut notes = Vec::new();
    let mut total = 0usize;

    for file in vault.walk_notes()? {
        let Ok((text, _)) = vault.read_text(&file.path, MAX_SCAN_BYTES) else {
            continue;
        };
        let parsed = markdown::parse(&text);
        if parsed
            .tags
            .iter()
            .any(|tag| tag.eq_ignore_ascii_case(&wanted))
        {
            total += 1;
            if notes.len() < limit {
                notes.push(json!({
                    "path": file.path,
                    "title": markdown::title(&parsed, &title_from_path(&file.path)),
                    "modified": file.modified,
                }));
            }
        }
    }

    Ok(json!({
        "vault": vault.alias(),
        "tag": wanted,
        "notes": notes,
        "total": total,
    }))
}

pub fn search_notes(vault: &Vault, args: &SearchNotesArgs) -> Result<Value> {
    let query = parse_query(&args.query, args.case_sensitive.unwrap_or(false))?;
    let folder = normalized_folder(args.folder.as_deref());
    let limit = clamp_limit(args.limit, 20, 100);
    let mut results: Vec<(f64, Value)> = Vec::new();
    let mut scanned = 0usize;
    let mut errors = 0usize;

    for file in vault.walk_notes()? {
        if !folder_matches(&file.path, folder.as_deref()) {
            continue;
        }
        scanned += 1;
        let Ok((text, _)) = vault.read_text(&file.path, MAX_SCAN_BYTES) else {
            errors += 1;
            continue;
        };
        let parsed = markdown::parse(&text);
        let title = markdown::title(&parsed, &title_from_path(&file.path));
        let body = if args.case_sensitive.unwrap_or(false) {
            parsed.body.clone()
        } else {
            parsed.body.to_lowercase()
        };
        let title_cmp = if args.case_sensitive.unwrap_or(false) {
            title.clone()
        } else {
            title.to_lowercase()
        };
        let tags_cmp = parsed
            .tags
            .iter()
            .map(|tag| {
                if args.case_sensitive.unwrap_or(false) {
                    tag.clone()
                } else {
                    tag.to_lowercase()
                }
            })
            .collect::<Vec<_>>();
        let path_cmp = if args.case_sensitive.unwrap_or(false) {
            file.path.clone()
        } else {
            file.path.to_lowercase()
        };

        if query
            .negatives
            .iter()
            .any(|negative| body.contains(negative) || title_cmp.contains(negative))
        {
            continue;
        }

        if !query
            .tags
            .iter()
            .all(|tag| tags_cmp.iter().any(|candidate| candidate == tag))
        {
            continue;
        }
        if !query.paths.iter().all(|path| path_cmp.contains(path)) {
            continue;
        }
        if !query
            .files
            .iter()
            .all(|file_name| title_from_path(&path_cmp).contains(file_name))
        {
            continue;
        }

        let mut score = 0.0f64;
        let mut matched = true;
        for term in &query.terms {
            let title_hit = title_cmp.contains(term);
            let count = body.matches(term).count();
            if !title_hit && count == 0 {
                matched = false;
                break;
            }
            if title_hit {
                score += 10.0;
            }
            score += 2.0 + count.min(5) as f64;
        }
        if !matched {
            continue;
        }
        for phrase in &query.phrases {
            if !body.contains(phrase) {
                matched = false;
                break;
            }
            score += 5.0;
        }
        if !matched {
            continue;
        }

        score += query.tags.len() as f64 * 8.0;
        score += query.paths.len() as f64 * 4.0;
        score += query.files.len() as f64 * 4.0;

        let needle = query
            .terms
            .first()
            .or_else(|| query.phrases.first())
            .map(|value| value.as_str())
            .unwrap_or("");
        let snippet = make_snippet(&parsed.body, needle, 180);
        results.push((
            score,
            json!({
                "path": file.path,
                "title": title,
                "score": score,
                "snippet": snippet,
                "tags": parsed.tags,
                "modified": file.modified,
            }),
        ));
    }

    results.sort_by(|left, right| {
        right
            .0
            .partial_cmp(&left.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| left.1["path"].as_str().cmp(&right.1["path"].as_str()))
    });
    let total = results.len();
    results.truncate(limit);

    Ok(json!({
        "vault": vault.alias(),
        "query": args.query,
        "results": results.into_iter().map(|(_, value)| value).collect::<Vec<_>>(),
        "total": total,
        "scanned": scanned,
        "errors": errors,
    }))
}

fn parse_query(raw: &str, case_sensitive: bool) -> Result<Query> {
    let mut tokens: Vec<(String, bool)> = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut had_quote = false;

    for ch in raw.chars() {
        if ch == '"' {
            quoted = !quoted;
            had_quote = true;
            continue;
        }
        if ch.is_whitespace() && !quoted {
            if !current.is_empty() || had_quote {
                tokens.push((std::mem::take(&mut current), had_quote));
                had_quote = false;
            }
        } else {
            current.push(ch);
        }
    }
    if quoted {
        return Err(CoreError::invalid("unterminated quote in query"));
    }
    if !current.is_empty() || had_quote {
        tokens.push((current, had_quote));
    }

    let mut query = Query::default();
    for (token, was_quoted) in tokens {
        let (negative, token) = match token.strip_prefix('-') {
            Some(rest) if !rest.is_empty() => (true, rest.to_string()),
            _ => (false, token),
        };
        let token = if case_sensitive {
            token
        } else {
            token.to_lowercase()
        };
        if negative {
            query.negatives.push(token);
            continue;
        }
        if let Some(value) = token.strip_prefix("tag:") {
            let value = value.trim_start_matches('#');
            if !value.is_empty() {
                query.tags.push(value.to_string());
            }
        } else if let Some(value) = token.strip_prefix("path:") {
            if !value.is_empty() {
                query.paths.push(value.to_string());
            }
        } else if let Some(value) = token.strip_prefix("file:") {
            if !value.is_empty() {
                query.files.push(value.to_string());
            }
        } else if was_quoted || token.contains(' ') {
            query.phrases.push(token);
        } else if !token.is_empty() {
            query.terms.push(token);
        }
    }

    if query.terms.is_empty()
        && query.phrases.is_empty()
        && query.tags.is_empty()
        && query.paths.is_empty()
        && query.files.is_empty()
    {
        return Err(CoreError::invalid(
            "query must contain at least one positive term",
        ));
    }

    Ok(query)
}

fn compile_glob(pattern: &str) -> Result<Regex> {
    let mut out = String::from("^");
    let chars = pattern.chars().collect::<Vec<_>>();
    let mut index = 0;
    while index < chars.len() {
        match chars[index] {
            '*' if index + 1 < chars.len() && chars[index + 1] == '*' => {
                if index + 2 < chars.len() && chars[index + 2] == '/' {
                    out.push_str("(?:.*/)?");
                    index += 3;
                } else {
                    out.push_str(".*");
                    index += 2;
                }
            }
            '*' => {
                out.push_str("[^/]*");
                index += 1;
            }
            '?' => {
                out.push_str("[^/]");
                index += 1;
            }
            char => {
                out.push_str(&regex::escape(&char.to_string()));
                index += 1;
            }
        }
    }
    out.push('$');
    Regex::new(&out).map_err(|error| CoreError::invalid(format!("invalid glob: {error}")))
}

fn normalized_folder(folder: Option<&str>) -> Option<String> {
    folder
        .map(|folder| folder.trim_matches('/').trim().to_string())
        .filter(|folder| !folder.is_empty())
}

fn make_snippet(body: &str, needle: &str, max_chars: usize) -> String {
    if needle.is_empty() {
        return body
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .take(max_chars)
            .collect();
    }
    let lower = body.to_lowercase();
    let Some(position) = lower.find(needle) else {
        return body
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .take(max_chars)
            .collect();
    };
    let chars_before = lower[..position].chars().count();
    let needle_chars = needle.chars().count();
    let start = chars_before.saturating_sub(max_chars / 3);
    let take = max_chars + needle_chars;
    body.chars()
        .skip(start)
        .take(take)
        .collect::<String>()
        .replace('\n', " ")
        .trim()
        .to_string()
}

fn clamp_limit(limit: Option<usize>, default: usize, max: usize) -> usize {
    limit.unwrap_or(default).clamp(1, max)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::tempdir;
    use vaultorium_types::VaultSettings;

    use super::*;

    fn make_vault() -> (tempfile::TempDir, Vault) {
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join("Alpha.md"),
            "# Alpha\n\nProject notes.\n\n#project\n",
        )
        .unwrap();
        fs::create_dir_all(dir.path().join("Projects/Sub")).unwrap();
        fs::write(
            dir.path().join("Projects/Sub/Beta.md"),
            "# Beta\n\nAnother project note with semantic text.\n",
        )
        .unwrap();
        let settings = VaultSettings {
            alias: "test".into(),
            path: dir.path().to_path_buf(),
            ..Default::default()
        };
        let vault = Vault::open(&settings).unwrap();
        (dir, vault)
    }

    #[test]
    fn lists_and_filters_notes() {
        let (_dir, vault) = make_vault();
        let result = list_notes(
            &vault,
            &ListNotesArgs {
                folder: None,
                glob: Some("Projects/**/*.md".into()),
                limit: None,
                cursor: None,
                vault: None,
            },
        )
        .unwrap();
        let notes = result["notes"].as_array().unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0]["path"], "Projects/Sub/Beta.md");
    }

    #[test]
    fn searches_tags_terms_and_negatives() {
        let (_dir, vault) = make_vault();
        let result = search_notes(
            &vault,
            &SearchNotesArgs {
                query: "tag:project project".into(),
                limit: None,
                folder: None,
                case_sensitive: None,
                vault: None,
            },
        )
        .unwrap();
        assert_eq!(result["total"], 1);

        let result = search_notes(
            &vault,
            &SearchNotesArgs {
                query: "project -semantic".into(),
                limit: None,
                folder: None,
                case_sensitive: None,
                vault: None,
            },
        )
        .unwrap();
        assert_eq!(result["total"], 1);
        assert_eq!(result["results"][0]["path"], "Alpha.md");
    }

    #[test]
    fn lists_tags_and_notes_by_tag() {
        let (_dir, vault) = make_vault();
        let tags = list_tags(
            &vault,
            &ListTagsArgs {
                min_count: None,
                limit: None,
                vault: None,
            },
        )
        .unwrap();
        assert_eq!(tags["tags"][0]["tag"], "project");
        let notes = notes_by_tag(
            &vault,
            &NotesByTagArgs {
                tag: "#project".into(),
                limit: None,
                vault: None,
            },
        )
        .unwrap();
        assert_eq!(notes["total"], 1);
    }
}
