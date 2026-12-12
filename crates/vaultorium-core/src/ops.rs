use std::fs;
use std::path::Path;

use base64::Engine;
use chrono::{Local, NaiveDate};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::error::{CoreError, Result};
use crate::graph;
use crate::markdown;
use crate::search;
use crate::tasks;
use crate::vault::{MAX_NOTE_BYTES, Vault, folder_matches, modified_secs, title_from_path};
use vaultorium_types::{
    AppendDailyNoteArgs, AppendNoteArgs, CORE_PROTOCOL_VERSION, CoreRequest, CreateFolderArgs,
    CreateNoteArgs, DailyNoteArgs, DeleteAttachmentArgs, DeleteNoteArgs, FrontmatterArgs,
    GetBacklinksArgs, GetGraphArgs, GetLinksArgs, ListAttachmentsArgs, ListFoldersArgs,
    ListNotesArgs, ListOrphanNotesArgs, ListPropertiesArgs, ListRecentNotesArgs, ListTagsArgs,
    ListTasksArgs, ListTrashArgs, ListUnresolvedLinksArgs, MoveNoteArgs, NotesByTagArgs,
    OpenNoteArgs, OutlineArgs, ReadAttachmentArgs, ReadNoteArgs, ReindexArgs, RestoreTrashArgs,
    SearchNotesArgs, SemanticSearchArgs, SetFrontmatterArgs, SetTaskStatusArgs, Settings,
    UpdateNoteArgs, VaultArgs, WriteAttachmentArgs, ops,
};

const MAX_ATTACHMENT_BYTES: usize = 8 * 1024 * 1024;
const MAX_WRITE_ATTACHMENT_BYTES: usize = 8 * 1024 * 1024;

pub fn dispatch(settings: &Settings, request: CoreRequest) -> Result<Value> {
    if request.version != CORE_PROTOCOL_VERSION {
        return Err(CoreError::unsupported(format!(
            "worker protocol version {} is not supported; this worker speaks {CORE_PROTOCOL_VERSION}",
            request.version
        )));
    }
    if request.op.starts_with("memory_") {
        return crate::memory::dispatch(settings, &request.op, request.args);
    }
    match request.op.as_str() {
        ops::LIST_VAULTS => list_vaults(settings),
        ops::GET_VAULT_INFO => {
            let args: VaultArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            get_vault_info(&vault)
        }
        ops::LIST_NOTES => {
            let args: ListNotesArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            search::list_notes(&vault, &args)
        }
        ops::LIST_FOLDERS => {
            let args: ListFoldersArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            search::list_folders(&vault, &args)
        }
        ops::CREATE_FOLDER => {
            let args: CreateFolderArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            vault.check_folder_path(&args.path)?;
            vault.create_folder(&args.path)?;
            Ok(json!({"vault": vault.alias(), "path": args.path, "created": true}))
        }
        ops::READ_NOTE => {
            let args: ReadNoteArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            read_note(&vault, &args)
        }
        ops::CREATE_NOTE => {
            let args: CreateNoteArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            create_note(&vault, &args)
        }
        ops::UPDATE_NOTE => {
            let args: UpdateNoteArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            update_note(&vault, &args)
        }
        ops::APPEND_NOTE => {
            let args: AppendNoteArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            append_note(&vault, &args)
        }
        ops::DELETE_NOTE => {
            let args: DeleteNoteArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            vault.check_note_path(&args.path)?;
            let trashed = vault.trash(&args.path)?;
            Ok(json!({"vault": vault.alias(), "path": args.path, "trashed": trashed}))
        }
        ops::MOVE_NOTE => {
            let args: MoveNoteArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            vault.check_note_path(&args.from)?;
            vault.check_note_path(&args.to)?;
            let moved = vault.move_note(&args.from, &args.to, args.overwrite.unwrap_or(false))?;
            Ok(json!({
                "vault": vault.alias(),
                "from": args.from,
                "to": moved,
                "moved": true,
                "links_updated": false,
                "warning": "link rewriting is not enabled in this build; use search_notes and edit links explicitly",
            }))
        }
        ops::SEARCH_NOTES => {
            let args: SearchNotesArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            search::search_notes(&vault, &args)
        }
        ops::SEMANTIC_SEARCH => {
            let args: SemanticSearchArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            semantic_search(&vault, settings, &args)
        }
        ops::GET_LINKS => {
            let args: GetLinksArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            graph::get_links(&vault, &args)
        }
        ops::GET_BACKLINKS => {
            let args: GetBacklinksArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            graph::get_backlinks(&vault, &args)
        }
        ops::GET_GRAPH => {
            let args: GetGraphArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            graph::get_graph(&vault, &args)
        }
        ops::LIST_TAGS => {
            let args: ListTagsArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            search::list_tags(&vault, &args)
        }
        ops::NOTES_BY_TAG => {
            let args: NotesByTagArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            search::notes_by_tag(&vault, &args)
        }
        ops::GET_FRONTMATTER => {
            let args: FrontmatterArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            get_frontmatter(&vault, &args)
        }
        ops::SET_FRONTMATTER => {
            let args: SetFrontmatterArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            set_frontmatter(&vault, &args)
        }
        ops::GET_DAILY_NOTE => {
            let args: DailyNoteArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            get_daily_note(&vault, &args)
        }
        ops::APPEND_DAILY_NOTE => {
            let args: AppendDailyNoteArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            append_daily_note(&vault, &args)
        }
        ops::LIST_ATTACHMENTS => {
            let args: ListAttachmentsArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            search::list_attachments(&vault, &args)
        }
        ops::READ_ATTACHMENT => {
            let args: ReadAttachmentArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            read_attachment(&vault, &args)
        }
        ops::OPEN_NOTE => {
            let args: OpenNoteArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            graph::open_note(&vault, &args)
        }
        ops::REINDEX => {
            let args: ReindexArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            reindex(&vault, settings, &args)
        }
        ops::LIST_RECENT_NOTES => {
            let args: ListRecentNotesArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            list_recent_notes(&vault, &args)
        }
        ops::GET_OUTLINE => {
            let args: OutlineArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            get_outline(&vault, &args)
        }
        ops::LIST_TASKS => {
            let args: ListTasksArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            tasks::list_tasks(&vault, &args)
        }
        ops::SET_TASK_STATUS => {
            let args: SetTaskStatusArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            tasks::set_task_status(&vault, &args)
        }
        ops::LIST_UNRESOLVED_LINKS => {
            let args: ListUnresolvedLinksArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            graph::list_unresolved_links(&vault, &args)
        }
        ops::LIST_TRASH => {
            let args: ListTrashArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            list_trash(&vault, &args)
        }
        ops::RESTORE_TRASH => {
            let args: RestoreTrashArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            let to = vault.restore_from_trash(
                &args.trash_path,
                args.to.as_deref(),
                args.overwrite.unwrap_or(false),
            )?;
            Ok(json!({"vault": vault.alias(), "from": args.trash_path, "to": to, "restored": true}))
        }
        ops::LIST_PROPERTIES => {
            let args: ListPropertiesArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            search::list_properties(&vault, &args)
        }
        ops::LIST_ORPHAN_NOTES => {
            let args: ListOrphanNotesArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            graph::list_orphan_notes(&vault, &args)
        }
        ops::WRITE_ATTACHMENT => {
            let args: WriteAttachmentArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            write_attachment(&vault, &args)
        }
        ops::DELETE_ATTACHMENT => {
            let args: DeleteAttachmentArgs = parse(request.args)?;
            let vault = open(settings, &args.vault)?;
            vault.check_attachment_path(&args.path)?;
            let trashed = vault.trash(&args.path)?;
            Ok(json!({"vault": vault.alias(), "path": args.path, "trashed": trashed}))
        }
        other => Err(CoreError::unsupported(format!(
            "unknown operation: {other}"
        ))),
    }
}

fn parse<T: DeserializeOwned>(value: Value) -> Result<T> {
    serde_json::from_value(value)
        .map_err(|error| CoreError::invalid(format!("invalid arguments: {error}")))
}

pub fn open(settings: &Settings, alias: &Option<String>) -> Result<Vault> {
    let vault = settings
        .vault(alias.as_deref())
        .map_err(CoreError::invalid)?;
    Vault::open(vault)
}

fn list_vaults(settings: &Settings) -> Result<Value> {
    Ok(json!({
        "vaults": settings.vaults.iter().map(|vault| json!({
            "alias": vault.alias,
            "name": vault.display_name(),
            "read_only": vault.read_only,
            "extensions": vault.extensions,
        })).collect::<Vec<_>>(),
    }))
}

fn get_vault_info(vault: &Vault) -> Result<Value> {
    let notes = vault.walk_notes()?;
    let folders = vault.folders()?;
    let total_bytes = notes.iter().map(|note| note.size).sum::<u64>();
    let last_modified = notes.iter().filter_map(|note| note.modified).max();
    Ok(json!({
        "vault": vault.alias(),
        "name": vault.display_name(),
        "read_only": vault.settings.read_only,
        "note_count": notes.len(),
        "folder_count": folders.len(),
        "total_bytes": total_bytes,
        "last_modified": last_modified,
        "extensions": vault.settings.extensions,
    }))
}

fn read_note(vault: &Vault, args: &ReadNoteArgs) -> Result<Value> {
    vault.check_note_path(&args.path)?;
    let max_bytes = args.max_bytes.unwrap_or(1_048_576).min(MAX_NOTE_BYTES);
    let (text, metadata) = vault.read_text(&args.path, max_bytes)?;
    let parsed = markdown::parse(&text);
    let title = markdown::title(&parsed, &title_from_path(&args.path));
    Ok(json!({
        "vault": vault.alias(),
        "path": args.path,
        "title": title,
        "content": text,
        "frontmatter": parsed.frontmatter,
        "frontmatter_error": parsed.frontmatter_error,
        "tags": parsed.tags,
        "aliases": parsed.aliases,
        "headings": parsed.headings,
        "links": parsed.links,
        "hash": hash(text.as_bytes()),
        "size": metadata.len(),
        "modified": modified_secs(&metadata),
        "word_count": parsed.body.split_whitespace().count(),
    }))
}

fn create_note(vault: &Vault, args: &CreateNoteArgs) -> Result<Value> {
    vault.check_note_path(&args.path)?;
    if args.frontmatter.is_some() && markdown::split_frontmatter(&args.content).0.is_some() {
        return Err(CoreError::invalid(
            "content already contains frontmatter; omit the frontmatter argument or remove the block",
        ));
    }
    let rendered = markdown::render(args.frontmatter.as_ref(), &args.content)?;
    vault.write_note(
        &args.path,
        rendered.as_bytes(),
        args.overwrite.unwrap_or(false),
        args.create_dirs.unwrap_or(true),
    )?;
    Ok(json!({
        "vault": vault.alias(),
        "path": args.path,
        "created": true,
        "bytes": rendered.len(),
        "hash": hash(rendered.as_bytes()),
    }))
}

fn update_note(vault: &Vault, args: &UpdateNoteArgs) -> Result<Value> {
    vault.check_note_path(&args.path)?;
    let existing = match vault.read_text(&args.path, MAX_NOTE_BYTES) {
        Ok(value) => Some(value),
        Err(error) if error.code == "not_found" && args.create_if_missing.unwrap_or(false) => None,
        Err(error) => return Err(error),
    };

    let (existing_text, existing_meta, existing_parsed) = match existing {
        Some((text, metadata)) => {
            let parsed = markdown::parse(&text);
            (Some(text), Some(metadata), Some(parsed))
        }
        None => (None, None, None),
    };

    if let (Some(expected), Some(text)) = (&args.expected_hash, &existing_text)
        && hash(text.as_bytes()) != *expected
    {
        return Err(CoreError::conflict(
            "note changed since it was read (expected_hash mismatch)",
        ));
    }

    if markdown::split_frontmatter(&args.content).0.is_some()
        && (args.frontmatter.is_some()
            || existing_parsed
                .as_ref()
                .is_some_and(|parsed| parsed.frontmatter.is_some()))
    {
        return Err(CoreError::invalid(
            "content already contains frontmatter; omit the frontmatter argument or remove the block",
        ));
    }
    let frontmatter = match &args.frontmatter {
        Some(frontmatter) => Some(frontmatter.clone()),
        None => existing_parsed
            .as_ref()
            .and_then(|parsed| parsed.frontmatter.clone()),
    };
    let rendered = markdown::render(frontmatter.as_ref(), &args.content)?;

    vault.write_note(
        &args.path,
        rendered.as_bytes(),
        true,
        existing_text.is_none() || existing_meta.is_none(),
    )?;

    Ok(json!({
        "vault": vault.alias(),
        "path": args.path,
        "updated": true,
        "created": existing_text.is_none(),
        "bytes": rendered.len(),
        "hash": hash(rendered.as_bytes()),
    }))
}

fn append_note(vault: &Vault, args: &AppendNoteArgs) -> Result<Value> {
    vault.check_note_path(&args.path)?;
    let existing = match vault.read_text(&args.path, MAX_NOTE_BYTES) {
        Ok(value) => Some(value),
        Err(error) if error.code == "not_found" => None,
        Err(error) => return Err(error),
    };
    let mut text = existing.map(|(text, _)| text).unwrap_or_default();
    if args.ensure_newline.unwrap_or(true) && !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&args.content);
    if !text.ends_with('\n') {
        text.push('\n');
    }
    vault.write_note(&args.path, text.as_bytes(), true, true)?;
    Ok(json!({
        "vault": vault.alias(),
        "path": args.path,
        "appended": true,
        "bytes": text.len(),
        "hash": hash(text.as_bytes()),
    }))
}

fn get_frontmatter(vault: &Vault, args: &FrontmatterArgs) -> Result<Value> {
    vault.check_note_path(&args.path)?;
    let (text, _) = vault.read_text(&args.path, MAX_NOTE_BYTES)?;
    let parsed = markdown::parse(&text);
    Ok(json!({
        "vault": vault.alias(),
        "path": args.path,
        "frontmatter": parsed.frontmatter,
        "error": parsed.frontmatter_error,
    }))
}

fn set_frontmatter(vault: &Vault, args: &SetFrontmatterArgs) -> Result<Value> {
    vault.check_note_path(&args.path)?;
    let (text, _) = vault.read_text(&args.path, MAX_NOTE_BYTES)?;
    let parsed = markdown::parse(&text);
    let merged = if args.merge.unwrap_or(true) {
        match (parsed.frontmatter.clone(), args.frontmatter.clone()) {
            (Some(Value::Object(mut left)), Value::Object(right)) => {
                for (key, value) in right {
                    left.insert(key, value);
                }
                Value::Object(left)
            }
            (_, right) => right,
        }
    } else {
        args.frontmatter.clone()
    };
    let rendered = markdown::render(Some(&merged), &parsed.body)?;
    vault.write_note(&args.path, rendered.as_bytes(), true, false)?;
    Ok(json!({
        "vault": vault.alias(),
        "path": args.path,
        "frontmatter": merged,
        "hash": hash(rendered.as_bytes()),
    }))
}

fn get_daily_note(vault: &Vault, args: &DailyNoteArgs) -> Result<Value> {
    let date = parse_date(args.date.as_deref())?;
    let path = daily_path(vault, date)?;
    vault.check_note_path(&path)?;
    match vault.read_text(&path, MAX_NOTE_BYTES) {
        Ok((text, metadata)) => {
            let parsed = markdown::parse(&text);
            Ok(json!({
                "vault": vault.alias(),
                "path": path,
                "date": date.to_string(),
                "created": false,
                "content": text,
                "frontmatter": parsed.frontmatter,
                "tags": parsed.tags,
                "hash": hash(text.as_bytes()),
                "modified": modified_secs(&metadata),
            }))
        }
        Err(error) if error.code == "not_found" && args.create.unwrap_or(false) => {
            let template = daily_template(vault, date, &path)?;
            vault.write_note(&path, template.as_bytes(), false, true)?;
            Ok(json!({
                "vault": vault.alias(),
                "path": path,
                "date": date.to_string(),
                "created": true,
                "content": template,
                "hash": hash(template.as_bytes()),
            }))
        }
        Err(error) => Err(error),
    }
}

fn append_daily_note(vault: &Vault, args: &AppendDailyNoteArgs) -> Result<Value> {
    let date = parse_date(args.date.as_deref())?;
    let path = daily_path(vault, date)?;
    vault.check_note_path(&path)?;
    let mut text = match vault.read_text(&path, MAX_NOTE_BYTES) {
        Ok((text, _)) => text,
        Err(error) if error.code == "not_found" => daily_template(vault, date, &path)?,
        Err(error) => return Err(error),
    };
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&args.content);
    if !text.ends_with('\n') {
        text.push('\n');
    }
    vault.write_note(&path, text.as_bytes(), true, true)?;
    Ok(json!({
        "vault": vault.alias(),
        "path": path,
        "date": date.to_string(),
        "appended": true,
        "bytes": text.len(),
        "hash": hash(text.as_bytes()),
    }))
}

fn write_attachment(vault: &Vault, args: &WriteAttachmentArgs) -> Result<Value> {
    vault.check_attachment_path(&args.path)?;
    if Path::new(&args.path)
        .components()
        .next()
        .is_some_and(|component| component.as_os_str() == ".trash")
    {
        return Err(CoreError::invalid("cannot write an attachment into .trash"));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(args.content_base64.as_bytes())
        .map_err(|error| CoreError::invalid(format!("invalid base64 attachment: {error}")))?;
    if bytes.len() > MAX_WRITE_ATTACHMENT_BYTES {
        return Err(CoreError::invalid(format!(
            "attachment is {} bytes; write limit is {MAX_WRITE_ATTACHMENT_BYTES}",
            bytes.len()
        )));
    }
    vault.write_note(
        &args.path,
        &bytes,
        args.overwrite.unwrap_or(false),
        args.create_dirs.unwrap_or(true),
    )?;
    Ok(json!({
        "vault": vault.alias(),
        "path": args.path,
        "written": true,
        "bytes": bytes.len(),
        "hash": hash(&bytes),
    }))
}

fn read_attachment(vault: &Vault, args: &ReadAttachmentArgs) -> Result<Value> {
    vault.check_attachment_path(&args.path)?;
    let max_bytes = args
        .max_bytes
        .unwrap_or(1_048_576)
        .min(MAX_ATTACHMENT_BYTES);
    let path = vault.safe_existing(&args.path)?;
    let metadata = fs::metadata(&path).map_err(|error| CoreError::io(&path, error))?;
    if metadata.len() > max_bytes as u64 {
        return Err(CoreError::invalid(format!(
            "attachment is {} bytes; limit is {max_bytes}",
            metadata.len()
        )));
    }
    let bytes = fs::read(&path).map_err(|error| CoreError::io(&path, error))?;
    let extension = path
        .extension()
        .map(|value| value.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let text_extensions = [
        "txt", "md", "markdown", "json", "yaml", "yml", "toml", "csv", "tsv", "html", "htm", "xml",
        "css", "js", "ts", "sh", "py", "rs", "log", "ini", "canvas",
    ];
    if text_extensions.contains(&extension.as_str())
        && let Ok(text) = String::from_utf8(bytes.clone())
    {
        return Ok(json!({
            "vault": vault.alias(),
            "path": args.path,
            "encoding": "utf8",
            "content": text,
            "size": bytes.len(),
        }));
    }
    Ok(json!({
        "vault": vault.alias(),
        "path": args.path,
        "encoding": "base64",
        "content": base64::engine::general_purpose::STANDARD.encode(&bytes),
        "size": bytes.len(),
    }))
}

fn list_recent_notes(vault: &Vault, args: &ListRecentNotesArgs) -> Result<Value> {
    let folder = args
        .folder
        .as_deref()
        .map(|folder| folder.trim_matches('/').trim().to_string())
        .filter(|folder| !folder.is_empty());
    let limit = args.limit.unwrap_or(20).clamp(1, 200);
    let mut notes = vault
        .walk_notes()?
        .into_iter()
        .filter(|note| folder_matches(&note.path, folder.as_deref()))
        .collect::<Vec<_>>();
    notes.sort_by(|left, right| {
        right
            .modified
            .cmp(&left.modified)
            .then_with(|| left.path.cmp(&right.path))
    });
    let total = notes.len();
    notes.truncate(limit);
    Ok(json!({
        "vault": vault.alias(),
        "notes": notes.into_iter().map(|note| json!({
            "path": note.path,
            "title": title_from_path(&note.path),
            "size": note.size,
            "modified": note.modified,
        })).collect::<Vec<_>>(),
        "total": total,
    }))
}

fn get_outline(vault: &Vault, args: &OutlineArgs) -> Result<Value> {
    vault.check_note_path(&args.path)?;
    let (text, _) = vault.read_text(&args.path, MAX_NOTE_BYTES)?;
    let parsed = markdown::parse(&text);
    Ok(json!({
        "vault": vault.alias(),
        "path": args.path,
        "title": markdown::title(&parsed, &title_from_path(&args.path)),
        "headings": parsed.headings,
        "tags": parsed.tags,
        "word_count": parsed.body.split_whitespace().count(),
        "hash": hash(text.as_bytes()),
    }))
}

fn list_trash(vault: &Vault, args: &ListTrashArgs) -> Result<Value> {
    let limit = args.limit.unwrap_or(200).clamp(1, 1_000);
    let dir = vault.root().join(".trash");
    let mut entries = Vec::new();
    if dir.is_dir() {
        let top = fs::read_dir(&dir).map_err(|error| CoreError::io(&dir, error))?;
        for entry in top {
            let entry = entry.map_err(|error| CoreError::io(&dir, error))?;
            let metadata = match fs::symlink_metadata(entry.path()) {
                Ok(metadata) => metadata,
                Err(_) => continue,
            };
            // Entries are single files (older layout or another editor) or one
            // folder per trashed file.
            let files = if metadata.is_dir() {
                match fs::read_dir(entry.path()) {
                    Ok(nested) => nested.filter_map(|item| item.ok()).collect::<Vec<_>>(),
                    Err(_) => continue,
                }
            } else if metadata.is_file() {
                vec![entry]
            } else {
                continue;
            };
            for file in files {
                let metadata = match fs::symlink_metadata(file.path()) {
                    Ok(metadata) if metadata.is_file() => metadata,
                    _ => continue,
                };
                let Ok(relative) = vault.relative_string(&file.path()) else {
                    continue;
                };
                if !relative.starts_with(".trash/") {
                    continue;
                }
                entries.push(json!({
                    "path": relative,
                    "name": file.file_name().to_string_lossy(),
                    "size": metadata.len(),
                    "modified": modified_secs(&metadata),
                }));
            }
        }
    }
    entries.sort_by(|left, right| {
        right["modified"]
            .as_u64()
            .cmp(&left["modified"].as_u64())
            .then_with(|| left["path"].as_str().cmp(&right["path"].as_str()))
    });
    let total = entries.len();
    entries.truncate(limit);
    Ok(json!({"vault": vault.alias(), "entries": entries, "total": total}))
}

fn reindex(vault: &Vault, settings: &Settings, args: &ReindexArgs) -> Result<Value> {
    let _ = args.force;
    #[cfg(feature = "semantic")]
    {
        crate::semantic::reindex(vault, &settings.semantic)
    }
    #[cfg(not(feature = "semantic"))]
    {
        let _ = (vault, settings);
        Err(CoreError::unsupported(
            "semantic search is not enabled; rebuild vaultorium-core with --features semantic",
        ))
    }
}

fn semantic_search(vault: &Vault, settings: &Settings, args: &SemanticSearchArgs) -> Result<Value> {
    #[cfg(feature = "semantic")]
    {
        crate::semantic::search(vault, &settings.semantic, &args.query, args.limit)
    }
    #[cfg(not(feature = "semantic"))]
    {
        let _ = (vault, settings, args);
        Err(CoreError::unsupported(
            "semantic search is not enabled; rebuild vaultorium-core with --features semantic",
        ))
    }
}

fn parse_date(value: Option<&str>) -> Result<NaiveDate> {
    match value {
        Some(value) => NaiveDate::parse_from_str(value, "%Y-%m-%d")
            .map_err(|error| CoreError::invalid(format!("date must be YYYY-MM-DD: {error}"))),
        None => Ok(Local::now().date_naive()),
    }
}

fn daily_settings(vault: &Vault) -> (String, String, Option<String>) {
    let path = vault.root().join(".obsidian/daily-notes.json");
    let Ok(text) = fs::read_to_string(path) else {
        return (String::new(), "YYYY-MM-DD".into(), None);
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return (String::new(), "YYYY-MM-DD".into(), None);
    };
    let folder = value
        .get("folder")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim_matches('/')
        .to_string();
    let format = value
        .get("format")
        .and_then(Value::as_str)
        .unwrap_or("YYYY-MM-DD")
        .to_string();
    let template = value
        .get("template")
        .and_then(Value::as_str)
        .map(str::to_string);
    (folder, format, template)
}

fn daily_path(vault: &Vault, date: NaiveDate) -> Result<String> {
    let (folder, format, _) = daily_settings(vault);
    let formatted = date
        .and_hms_opt(0, 0, 0)
        .map(|datetime| datetime.format(&chrono_format(&format)).to_string())
        .unwrap_or_else(|| date.to_string());
    let path = if folder.is_empty() {
        format!("{formatted}.md")
    } else {
        format!("{folder}/{formatted}.md")
    };
    vault.safe_rel(&path)?;
    Ok(path)
}

fn daily_template(vault: &Vault, date: NaiveDate, path: &str) -> Result<String> {
    let (_, _, template) = daily_settings(vault);
    let Some(template) = template else {
        return Ok(String::new());
    };
    let template_path = if template.ends_with(".md") {
        template
    } else {
        format!("{template}.md")
    };
    let Ok((text, _)) = vault.read_text(&template_path, MAX_NOTE_BYTES) else {
        return Ok(String::new());
    };
    let title = title_from_path(path);
    let now = Local::now();
    Ok(text
        .replace("{{date}}", &date.format("%Y-%m-%d").to_string())
        .replace("{{title}}", &title)
        .replace("{{time}}", &now.format("%H:%M").to_string()))
}

fn chrono_format(moment: &str) -> String {
    const TOKENS: &[(&str, &str)] = &[
        ("YYYY", "%Y"),
        ("MMMM", "%B"),
        ("dddd", "%A"),
        ("MMM", "%b"),
        ("ddd", "%a"),
        ("YY", "%y"),
        ("MM", "%m"),
        ("DD", "%d"),
        ("HH", "%H"),
        ("mm", "%M"),
        ("ss", "%S"),
        ("M", "%-m"),
        ("D", "%-d"),
        ("H", "%-H"),
    ];

    let mut out = String::new();
    let mut rest = moment;
    'outer: while let Some(ch) = rest.chars().next() {
        for (token, replacement) in TOKENS {
            if rest.starts_with(token) {
                out.push_str(replacement);
                rest = &rest[token.len()..];
                continue 'outer;
            }
        }
        // A literal percent must be escaped for chrono; an unescaped one makes
        // formatting return an error that panics on to_string().
        if ch == '%' {
            out.push_str("%%");
        } else {
            out.push(ch);
        }
        rest = &rest[ch.len_utf8()..];
    }
    out
}

fn hash(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::tempdir;
    use vaultorium_types::{SemanticSettings, ServerSettings, VaultSettings};

    use super::*;

    fn settings(dir: &Path) -> Settings {
        Settings {
            server: ServerSettings::default(),
            semantic: SemanticSettings::default(),
            memory: Default::default(),
            vaults: vec![VaultSettings {
                alias: "test".into(),
                path: dir.to_path_buf(),
                ..Default::default()
            }],
        }
    }

    #[test]
    fn creates_updates_appends_and_reads() {
        let dir = tempdir().unwrap();
        let settings = settings(dir.path());
        let vault = open(&settings, &None).unwrap();

        create_note(
            &vault,
            &CreateNoteArgs {
                path: "a.md".into(),
                content: "# A\n".into(),
                frontmatter: Some(json!({"tags": ["x"]})),
                overwrite: None,
                create_dirs: None,
                vault: None,
            },
        )
        .unwrap();
        let read = read_note(
            &vault,
            &ReadNoteArgs {
                path: "a.md".into(),
                max_bytes: None,
                vault: None,
            },
        )
        .unwrap();
        assert_eq!(read["frontmatter"]["tags"][0], "x");
        let old_hash = read["hash"].as_str().unwrap().to_string();

        update_note(
            &vault,
            &UpdateNoteArgs {
                path: "a.md".into(),
                content: "# A2\n".into(),
                frontmatter: None,
                expected_hash: Some(old_hash),
                create_if_missing: None,
                vault: None,
            },
        )
        .unwrap();
        append_note(
            &vault,
            &AppendNoteArgs {
                path: "a.md".into(),
                content: "more\n".into(),
                ensure_newline: None,
                vault: None,
            },
        )
        .unwrap();
        let read = read_note(
            &vault,
            &ReadNoteArgs {
                path: "a.md".into(),
                max_bytes: None,
                vault: None,
            },
        )
        .unwrap();
        assert!(read["content"].as_str().unwrap().contains("more"));
    }

    #[test]
    fn daily_notes_use_obsidian_config() {
        let dir = tempdir().unwrap();
        fs::create_dir_all(dir.path().join(".obsidian")).unwrap();
        fs::write(
            dir.path().join(".obsidian/daily-notes.json"),
            r#"{"folder":"Daily","format":"YYYY-MM-DD"}"#,
        )
        .unwrap();
        let settings = settings(dir.path());
        let vault = open(&settings, &None).unwrap();
        let result = get_daily_note(
            &vault,
            &DailyNoteArgs {
                date: Some("2026-12-10".into()),
                create: Some(true),
                vault: None,
            },
        )
        .unwrap();
        assert_eq!(result["path"], "Daily/2026-12-10.md");
        assert!(dir.path().join("Daily/2026-12-10.md").exists());
    }

    #[test]
    fn daily_format_percent_is_literal() {
        let dir = tempdir().unwrap();
        fs::create_dir_all(dir.path().join(".obsidian")).unwrap();
        fs::write(
            dir.path().join(".obsidian/daily-notes.json"),
            r#"{"folder":"Daily","format":"YYYY-MM-DD 100%"}"#,
        )
        .unwrap();
        let settings = settings(dir.path());
        let vault = open(&settings, &None).unwrap();
        let result = get_daily_note(
            &vault,
            &DailyNoteArgs {
                date: Some("2026-12-10".into()),
                create: Some(true),
                vault: None,
            },
        )
        .unwrap();
        assert_eq!(result["path"], "Daily/2026-12-10 100%.md");
    }

    #[test]
    fn update_note_rejects_a_second_frontmatter_block() {
        let dir = tempdir().unwrap();
        let settings = settings(dir.path());
        let vault = open(&settings, &None).unwrap();
        vault
            .write_note("note.md", b"---\ntags: [a]\n---\n\nbody\n", false, true)
            .unwrap();
        let error = update_note(
            &vault,
            &UpdateNoteArgs {
                path: "note.md".into(),
                content: "---\ntags: [a]\n---\n\nbody\n".into(),
                frontmatter: None,
                expected_hash: None,
                create_if_missing: None,
                vault: None,
            },
        )
        .unwrap_err();
        assert!(error.message.contains("frontmatter"));
    }

    #[test]
    fn attachment_binary_is_base64() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("blob.bin"), [0u8, 159, 146]).unwrap();
        let settings = settings(dir.path());
        let vault = open(&settings, &None).unwrap();
        let result = read_attachment(
            &vault,
            &ReadAttachmentArgs {
                path: "blob.bin".into(),
                max_bytes: None,
                vault: None,
            },
        )
        .unwrap();
        assert_eq!(result["encoding"], "base64");
    }

    #[test]
    fn multi_vault_resolution_is_isolated() {
        let first = tempdir().unwrap();
        let second = tempdir().unwrap();
        fs::write(first.path().join("a.md"), "# A\n").unwrap();
        fs::write(second.path().join("secret.md"), "# Secret\n").unwrap();

        let settings = Settings {
            server: ServerSettings::default(),
            semantic: SemanticSettings::default(),
            memory: Default::default(),
            vaults: vec![
                VaultSettings {
                    alias: "a".into(),
                    path: first.path().to_path_buf(),
                    ..Default::default()
                },
                VaultSettings {
                    alias: "b".into(),
                    path: second.path().to_path_buf(),
                    ..Default::default()
                },
            ],
        };

        assert!(open(&settings, &None).is_err());
        let vault_a = open(&settings, &Some("a".into())).unwrap();
        assert!(vault_a.read_text("a.md", 1024).is_ok());
        assert!(vault_a.read_text("../secret.md", 1024).is_err());

        let vault_b = open(&settings, &Some("b".into())).unwrap();
        assert!(vault_b.read_text("secret.md", 1024).is_ok());
    }
    #[test]
    fn direct_paths_reject_excluded_files() {
        let dir = tempdir().unwrap();
        fs::create_dir_all(dir.path().join(".git")).unwrap();
        fs::create_dir_all(dir.path().join(".obsidian/plugins/example")).unwrap();
        fs::write(dir.path().join(".git/config"), "[core]\n").unwrap();
        fs::write(dir.path().join(".obsidian/plugins/example/data.json"), "{}").unwrap();
        fs::write(dir.path().join("note.md"), "# Note\n").unwrap();
        let settings = settings(dir.path());
        let vault = open(&settings, &None).unwrap();

        assert!(
            read_note(
                &vault,
                &ReadNoteArgs {
                    path: ".git/config".into(),
                    max_bytes: None,
                    vault: None
                }
            )
            .is_err()
        );
        assert!(
            read_attachment(
                &vault,
                &ReadAttachmentArgs {
                    path: ".obsidian/plugins/example/data.json".into(),
                    max_bytes: None,
                    vault: None
                }
            )
            .is_err()
        );
        assert!(
            create_note(
                &vault,
                &CreateNoteArgs {
                    path: ".obsidian/evil.md".into(),
                    content: "x".into(),
                    frontmatter: None,
                    overwrite: None,
                    create_dirs: Some(true),
                    vault: None
                }
            )
            .is_err()
        );
        assert!(
            read_note(
                &vault,
                &ReadNoteArgs {
                    path: "note.md".into(),
                    max_bytes: None,
                    vault: None
                }
            )
            .is_ok()
        );
    }
    #[test]
    fn restores_trash_and_writes_attachments() {
        let dir = tempdir().unwrap();
        let settings = settings(dir.path());
        let vault = open(&settings, &None).unwrap();
        vault
            .write_note("note.md", b"# Note\n", false, true)
            .unwrap();
        let trashed = vault.trash("note.md").unwrap();
        let listed = list_trash(
            &vault,
            &ListTrashArgs {
                limit: None,
                vault: None,
            },
        )
        .unwrap();
        assert_eq!(listed["total"], 1);
        assert_eq!(listed["entries"][0]["path"], trashed);
        assert_eq!(listed["entries"][0]["name"], "note.md");
        assert!(vault.restore_from_trash(&trashed, None, false).is_ok());
        assert!(vault.read_text("note.md", 1024).is_ok());
        write_attachment(
            &vault,
            &WriteAttachmentArgs {
                path: "blob.bin".into(),
                content_base64: "AJ+S".into(),
                overwrite: None,
                create_dirs: None,
                vault: None,
            },
        )
        .unwrap();
        assert!(dir.path().join("blob.bin").is_file());
    }
    #[test]
    fn unknown_worker_protocol_versions_are_refused() {
        let settings = Settings::default();
        let request = CoreRequest {
            version: CORE_PROTOCOL_VERSION + 1,
            op: "list_vaults".into(),
            args: serde_json::json!({}),
        };
        let error = dispatch(&settings, request).unwrap_err();
        assert!(error.message.contains("protocol version"), "{error:?}");
    }

    #[test]
    fn requests_without_a_version_are_treated_as_version_one() {
        let request: CoreRequest =
            serde_json::from_str("{\"op\":\"list_vaults\",\"args\":{}}").unwrap();
        assert_eq!(request.version, CORE_PROTOCOL_VERSION);
    }
}
