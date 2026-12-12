use serde_json::{Value, json};

use crate::error::{CoreError, Result};
use crate::vault::{Vault, folder_matches};
use vaultorium_types::{ListTasksArgs, SetTaskStatusArgs};

const MAX_NOTE_BYTES: usize = 8 * 1024 * 1024;

struct TaskLine {
    line: usize,
    done: bool,
    text: String,
    section: Option<String>,
}

fn task_at(line: &str) -> Option<(usize, bool)> {
    let leading = line.len() - line.trim_start().len();
    let trimmed = &line[leading..];
    let rest = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("+ "))?;
    let marker = rest.as_bytes().get(0..3)?;
    if marker[0] != b'[' || marker[2] != b']' {
        return None;
    }
    let done = match marker[1] {
        b' ' => false,
        b'x' | b'X' => true,
        _ => return None,
    };
    Some((leading + 2, done))
}

fn scan_tasks(text: &str, wanted_done: Option<bool>) -> Vec<TaskLine> {
    let mut tasks = Vec::new();
    let mut section = None;
    let mut fence: Option<&str> = None;
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            if fence.is_none() {
                fence = Some(if trimmed.starts_with("```") {
                    "```"
                } else {
                    "~~~"
                });
            } else if trimmed.starts_with(fence.unwrap_or("")) {
                fence = None;
            }
            continue;
        }
        if fence.is_some() {
            continue;
        }
        if trimmed.starts_with('#') {
            section = Some(trimmed.trim_start_matches('#').trim().to_string());
            continue;
        }
        let Some((marker_start, done)) = task_at(line) else {
            continue;
        };
        if wanted_done.is_some_and(|wanted| wanted != done) {
            continue;
        }
        let text = line[marker_start + 3..].trim().to_string();
        tasks.push(TaskLine {
            line: index + 1,
            done,
            text,
            section: section.clone(),
        });
    }
    tasks
}

pub fn list_tasks(vault: &Vault, args: &ListTasksArgs) -> Result<Value> {
    let status = args
        .status
        .as_deref()
        .unwrap_or("open")
        .to_ascii_lowercase();
    let wanted = match status.as_str() {
        "open" => Some(false),
        "done" => Some(true),
        "all" => None,
        _ => return Err(CoreError::invalid("status must be open, done, or all")),
    };
    let folder = args
        .folder
        .as_deref()
        .map(|folder| folder.trim_matches('/').trim().to_string())
        .filter(|folder| !folder.is_empty());
    let limit = args.limit.unwrap_or(200).clamp(1, 1_000);
    let mut tasks = Vec::new();
    let mut total = 0usize;
    let mut errors = 0usize;
    for file in vault.walk_notes()? {
        if !folder_matches(&file.path, folder.as_deref()) {
            continue;
        }
        let Ok((text, _)) = vault.read_text(&file.path, MAX_NOTE_BYTES) else {
            errors += 1;
            continue;
        };
        for task in scan_tasks(&text, wanted) {
            total += 1;
            if tasks.len() < limit {
                tasks.push(json!({
                    "path": file.path,
                    "line": task.line,
                    "done": task.done,
                    "text": task.text,
                    "section": task.section,
                }));
            }
        }
    }
    Ok(json!({
        "vault": vault.alias(),
        "status": status,
        "tasks": tasks,
        "total": total,
        "errors": errors,
    }))
}

pub fn set_task_status(vault: &Vault, args: &SetTaskStatusArgs) -> Result<Value> {
    vault.check_note_path(&args.path)?;
    if args.line == 0 {
        return Err(CoreError::invalid("line must be one-based"));
    }
    let (text, _) = vault.read_text(&args.path, MAX_NOTE_BYTES)?;
    if let Some(expected) = &args.expected_hash
        && blake3::hash(text.as_bytes()).to_hex().as_str() != expected
    {
        return Err(CoreError::conflict(
            "note changed since it was read (expected_hash mismatch)",
        ));
    }

    let mut lines = text
        .split_inclusive('\n')
        .map(str::to_string)
        .collect::<Vec<_>>();
    let index = args.line - 1;
    let Some(line) = lines.get_mut(index) else {
        return Err(CoreError::invalid(format!(
            "line {} is outside {}",
            args.line, args.path
        )));
    };
    let Some((marker_start, _)) = task_at(line) else {
        return Err(CoreError::invalid(format!(
            "line {} does not contain a Markdown task checkbox",
            args.line
        )));
    };
    let marker = marker_start + 1;
    let replacement = if args.done { b'x' } else { b' ' };
    let bytes = unsafe { line.as_bytes_mut() };
    bytes[marker] = replacement;
    let updated = lines.concat();
    vault.write_note(&args.path, updated.as_bytes(), true, false)?;
    Ok(json!({
        "vault": vault.alias(),
        "path": args.path,
        "line": args.line,
        "done": args.done,
        "hash": blake3::hash(updated.as_bytes()).to_hex().to_string(),
    }))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::tempdir;
    use vaultorium_types::VaultSettings;

    use super::*;

    fn vault() -> (tempfile::TempDir, Vault) {
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join("a.md"),
            "# Work\n\n- [ ] first\n- [x] second\n\n```\n- [ ] code\n```\n",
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
    fn lists_open_and_done_tasks() {
        let (_dir, vault) = vault();
        let open = list_tasks(
            &vault,
            &ListTasksArgs {
                status: Some("open".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(open["tasks"][0]["line"], 3);
        assert_eq!(open["tasks"][0]["text"], "first");
        let all = list_tasks(
            &vault,
            &ListTasksArgs {
                status: Some("all".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(all["tasks"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn toggles_a_task_with_hash_protection() {
        let (_dir, vault) = vault();
        let text = vault.read_text("a.md", 1024).unwrap().0;
        let hash = blake3::hash(text.as_bytes()).to_hex().to_string();
        let result = set_task_status(
            &vault,
            &SetTaskStatusArgs {
                path: "a.md".into(),
                line: 3,
                done: true,
                expected_hash: Some(hash.clone()),
                vault: None,
            },
        )
        .unwrap();
        assert_eq!(result["done"], true);
        assert!(
            vault
                .read_text("a.md", 1024)
                .unwrap()
                .0
                .contains("- [x] first")
        );
        assert!(
            set_task_status(
                &vault,
                &SetTaskStatusArgs {
                    path: "a.md".into(),
                    line: 3,
                    done: false,
                    expected_hash: Some(hash),
                    vault: None,
                },
            )
            .is_err()
        );
    }
}
