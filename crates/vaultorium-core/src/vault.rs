#[cfg(unix)]
use std::fs::File;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use chrono::Utc;
use serde::Serialize;
use walkdir::WalkDir;

use crate::error::{CoreError, Result};
use vaultorium_types::VaultSettings;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
#[cfg(test)]
thread_local! {
    static FAIL_BEFORE_RENAME: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[derive(Debug, Clone, Serialize)]
pub struct FileInfo {
    pub path: String,
    pub size: u64,
    pub modified: Option<u64>,
    pub modified_nanos: Option<u64>,
}

pub struct Vault {
    pub settings: VaultSettings,
    root: PathBuf,
}

/// Vault-relative directory that holds engine state (index, snapshots, generated
/// memories). Mutating vault tools refuse every path inside it: the memory engine
/// writes there directly and owns the lifecycle of that state.
const RESERVED_DIR: &str = ".vaultorium";

/// Read cap for one note. Writes share it so a note can never be saved in a
/// state the readers refuse.
pub const MAX_NOTE_BYTES: usize = 8 * 1024 * 1024;

fn reserved_path(rel: &str) -> bool {
    Path::new(rel)
        .components()
        .find(|component| !matches!(component, Component::CurDir))
        .is_some_and(|component| component.as_os_str() == RESERVED_DIR)
}

fn reject_reserved(rel: &str) -> Result<()> {
    if reserved_path(rel) {
        return Err(CoreError::invalid(format!(
            "path is reserved for engine state: {RESERVED_DIR}"
        )));
    }
    Ok(())
}

impl Vault {
    pub fn open(settings: &VaultSettings) -> Result<Self> {
        let root = fs::canonicalize(&settings.path)
            .map_err(|error| CoreError::io(&settings.path, error))?;
        if !root.is_dir() {
            return Err(CoreError::invalid(format!(
                "vault path is not a directory: {}",
                settings.path.display()
            )));
        }
        Ok(Self {
            settings: settings.clone(),
            root,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn alias(&self) -> &str {
        &self.settings.alias
    }

    pub fn display_name(&self) -> &str {
        self.settings.display_name()
    }

    pub fn ensure_writable(&self) -> Result<()> {
        if self.settings.read_only {
            return Err(CoreError::read_only(format!(
                "vault '{}' is configured read-only",
                self.settings.alias
            )));
        }
        Ok(())
    }

    pub fn check_note_path(&self, rel: &str) -> Result<()> {
        reject_reserved(rel)?;
        let path = Path::new(rel);
        if self.settings.is_excluded(path) {
            return Err(CoreError::invalid("path is excluded by the vault policy"));
        }
        if !self.settings.allows_extension(path) {
            return Err(CoreError::invalid(
                "path is not a configured note extension",
            ));
        }
        Ok(())
    }

    pub fn check_attachment_path(&self, rel: &str) -> Result<()> {
        reject_reserved(rel)?;
        if self.settings.is_excluded(Path::new(rel)) {
            return Err(CoreError::invalid("path is excluded by the vault policy"));
        }
        Ok(())
    }

    pub fn check_folder_path(&self, rel: &str) -> Result<()> {
        reject_reserved(rel)?;
        if self.settings.is_excluded(Path::new(rel)) {
            return Err(CoreError::invalid("path is excluded by the vault policy"));
        }
        Ok(())
    }

    pub fn relative_string(&self, path: &Path) -> Result<String> {
        let rel = path.strip_prefix(&self.root).map_err(|_| {
            CoreError::invalid(format!("path is outside the vault: {}", path.display()))
        })?;
        let mut parts = Vec::new();
        for component in rel.components() {
            match component {
                Component::Normal(part) => parts.push(part.to_string_lossy().to_string()),
                Component::CurDir => {}
                _ => {
                    return Err(CoreError::invalid(format!(
                        "invalid vault-relative path: {}",
                        path.display()
                    )));
                }
            }
        }
        if parts.is_empty() {
            return Err(CoreError::invalid("path must not be the vault root"));
        }
        Ok(parts.join("/"))
    }

    /// Lexically confine a vault-relative path. This rejects absolute paths,
    /// `..`, and null bytes before any filesystem call.
    pub fn safe_rel(&self, rel: &str) -> Result<PathBuf> {
        if rel.is_empty() {
            return Err(CoreError::invalid("path must not be empty"));
        }
        if rel.contains('\0') {
            return Err(CoreError::invalid("path contains a null byte"));
        }
        let path = Path::new(rel);
        if path.is_absolute() {
            return Err(CoreError::invalid("path must be vault-relative"));
        }
        let mut out = self.root.clone();
        for component in path.components() {
            match component {
                Component::Normal(part) => out.push(part),
                Component::CurDir => {}
                _ => {
                    return Err(CoreError::invalid(
                        "path must not contain '..' or a filesystem prefix",
                    ));
                }
            }
        }
        if out == self.root {
            return Err(CoreError::invalid("path must not be the vault root"));
        }
        if !out.starts_with(&self.root) {
            return Err(CoreError::invalid("path escapes the vault"));
        }
        Ok(out)
    }

    /// Resolve an existing file, following symlinks only when the resolved
    /// target stays inside the vault. Used for reads.
    pub fn safe_existing(&self, rel: &str) -> Result<PathBuf> {
        let lexical = self.safe_rel(rel)?;
        let canonical = fs::canonicalize(&lexical).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => CoreError::not_found(format!("not found: {rel}")),
            _ => CoreError::io(&lexical, error),
        })?;
        if !canonical.starts_with(&self.root) {
            return Err(CoreError::invalid(
                "path escapes the vault through a symlink",
            ));
        }
        let metadata =
            fs::metadata(&canonical).map_err(|error| CoreError::io(&canonical, error))?;
        if !metadata.is_file() {
            return Err(CoreError::invalid(format!("not a file: {rel}")));
        }
        Ok(canonical)
    }

    /// Resolve an existing file for a write/delete/move. The final component
    /// must not be a symlink; this avoids mutating a file outside the vault.
    fn safe_existing_nofollow(&self, rel: &str) -> Result<(PathBuf, fs::Metadata)> {
        let lexical = self.safe_rel(rel)?;
        let metadata = fs::symlink_metadata(&lexical).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => CoreError::not_found(format!("not found: {rel}")),
            _ => CoreError::io(&lexical, error),
        })?;
        if metadata.file_type().is_symlink() {
            return Err(CoreError::invalid(
                "refusing to modify a symlink; use the real vault path",
            ));
        }
        if !metadata.is_file() {
            return Err(CoreError::invalid(format!("not a file: {rel}")));
        }
        let canonical =
            fs::canonicalize(&lexical).map_err(|error| CoreError::io(&lexical, error))?;
        if !canonical.starts_with(&self.root) {
            return Err(CoreError::invalid("path escapes the vault"));
        }
        Ok((lexical, metadata))
    }

    fn safe_parent(&self, rel: &str, create_dirs: bool) -> Result<(PathBuf, PathBuf)> {
        let lexical = self.safe_rel(rel)?;
        let parent = lexical
            .parent()
            .ok_or_else(|| CoreError::invalid("path has no parent"))?;
        if create_dirs {
            self.ensure_dir_path(parent)?;
        }
        let parent = fs::canonicalize(parent).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => {
                CoreError::not_found(format!("parent folder does not exist for {rel}"))
            }
            _ => CoreError::io(parent, error),
        })?;
        if !parent.starts_with(&self.root) {
            return Err(CoreError::invalid("parent escapes the vault"));
        }
        let name = lexical
            .file_name()
            .ok_or_else(|| CoreError::invalid("path has no file name"))?;
        let target = parent.join(name);
        if let Ok(metadata) = fs::symlink_metadata(&target) {
            if metadata.file_type().is_symlink() {
                return Err(CoreError::invalid(
                    "refusing to write through a symlink; use the real vault path",
                ));
            }
            if metadata.is_dir() {
                return Err(CoreError::conflict(format!("target is a directory: {rel}")));
            }
        }
        Ok((parent, target))
    }

    fn ensure_dir_path(&self, path: &Path) -> Result<()> {
        if path == self.root {
            return Ok(());
        }
        let rel = path
            .strip_prefix(&self.root)
            .map_err(|_| CoreError::invalid("folder is outside the vault"))?;
        let mut current = self.root.clone();
        for component in rel.components() {
            let Component::Normal(name) = component else {
                return Err(CoreError::invalid("invalid folder path"));
            };
            let next = current.join(name);
            match fs::symlink_metadata(&next) {
                Ok(metadata) if metadata.file_type().is_symlink() => {
                    let canonical =
                        fs::canonicalize(&next).map_err(|error| CoreError::io(&next, error))?;
                    if !canonical.starts_with(&self.root) {
                        return Err(CoreError::invalid(
                            "folder escapes the vault through a symlink",
                        ));
                    }
                    if !canonical.is_dir() {
                        return Err(CoreError::conflict(format!(
                            "{} is not a directory",
                            next.display()
                        )));
                    }
                    current = canonical;
                }
                Ok(metadata) if metadata.is_dir() => {
                    current = next;
                }
                Ok(_) => {
                    return Err(CoreError::conflict(format!(
                        "{} exists and is not a directory",
                        next.display()
                    )));
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    fs::create_dir(&next).map_err(|error| CoreError::io(&next, error))?;
                    current = next;
                }
                Err(error) => return Err(CoreError::io(&next, error)),
            }
        }
        Ok(())
    }

    pub fn create_folder(&self, rel: &str) -> Result<()> {
        self.ensure_writable()?;
        let path = self.safe_rel(rel)?;
        self.ensure_dir_path(&path)
    }

    pub fn read_text(&self, rel: &str, max_bytes: usize) -> Result<(String, fs::Metadata)> {
        let path = self.safe_existing(rel)?;
        let metadata = fs::metadata(&path).map_err(|error| CoreError::io(&path, error))?;
        if metadata.len() > max_bytes as u64 {
            return Err(CoreError::invalid(format!(
                "file is {} bytes; limit is {max_bytes}: {rel}",
                metadata.len()
            )));
        }
        let bytes = fs::read(&path).map_err(|error| CoreError::io(&path, error))?;
        let text = String::from_utf8(bytes)
            .map_err(|error| CoreError::invalid(format!("note is not UTF-8: {rel}: {error}")))?;
        Ok((text, metadata))
    }

    pub fn write_note(
        &self,
        rel: &str,
        content: &[u8],
        overwrite: bool,
        create_dirs: bool,
    ) -> Result<()> {
        self.ensure_writable()?;
        reject_reserved(rel)?;
        if content.len() > MAX_NOTE_BYTES {
            return Err(CoreError::invalid(format!(
                "note is {} bytes; the limit is {MAX_NOTE_BYTES}: {rel}",
                content.len()
            )));
        }
        let target = self.safe_rel(rel)?;
        if !overwrite {
            match fs::symlink_metadata(&target) {
                Ok(_) => {
                    return Err(CoreError::conflict(format!("note already exists: {rel}")));
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(CoreError::io(&target, error)),
            }
        }
        self.atomic_write(rel, content, create_dirs)
    }

    fn atomic_write(&self, rel: &str, content: &[u8], create_dirs: bool) -> Result<()> {
        let (parent, target) = self.safe_parent(rel, create_dirs)?;
        let temp = parent.join(format!(
            ".vaultorium-tmp-{}-{}",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));

        let result = (|| -> Result<()> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp)
                .map_err(|error| CoreError::io(&temp, error))?;
            file.write_all(content)
                .map_err(|error| CoreError::io(&temp, error))?;
            file.sync_all()
                .map_err(|error| CoreError::io(&temp, error))?;
            drop(file);
            #[cfg(test)]
            if FAIL_BEFORE_RENAME.with(|flag| flag.replace(false)) {
                return Err(CoreError::io(
                    &target,
                    std::io::Error::other("injected atomic write failure"),
                ));
            }
            fs::rename(&temp, &target).map_err(|error| CoreError::io(&target, error))?;
            #[cfg(unix)]
            {
                if let Ok(dir) = File::open(&parent) {
                    let _ = dir.sync_all();
                }
            }
            Ok(())
        })();

        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result
    }

    pub fn trash(&self, rel: &str) -> Result<String> {
        self.ensure_writable()?;
        reject_reserved(rel)?;
        let (source, _) = self.safe_existing_nofollow(rel)?;
        let file_name = source
            .file_name()
            .ok_or_else(|| CoreError::invalid("path has no file name"))?
            .to_string_lossy()
            .to_string();
        let trash_dir = self.root.join(".trash");
        self.ensure_dir_path(&trash_dir)?;
        let stamp = Utc::now().format("%Y%m%d-%H%M%S").to_string();

        // Each entry gets its own folder, so the original file name stays
        // verbatim and two files with the same name never collide.
        for index in 0..10_000 {
            let folder = if index == 0 {
                stamp.clone()
            } else {
                format!("{stamp}-{index}")
            };
            let entry = trash_dir.join(&folder);
            if entry.exists() {
                continue;
            }
            fs::create_dir(&entry).map_err(|error| CoreError::io(&entry, error))?;
            let target = entry.join(&file_name);
            if let Err(error) = fs::rename(&source, &target) {
                let _ = fs::remove_dir(&entry);
                return Err(CoreError::io(&target, error));
            }
            return Ok(format!(".trash/{folder}/{file_name}"));
        }

        Err(CoreError::conflict("could not find a free trash name"))
    }

    pub fn move_note(&self, from: &str, to: &str, overwrite: bool) -> Result<String> {
        self.ensure_writable()?;
        reject_reserved(from)?;
        reject_reserved(to)?;
        let (source, _) = self.safe_existing_nofollow(from)?;
        let (_, target) = self.safe_parent(to, true)?;
        if target.exists() && !overwrite {
            return Err(CoreError::conflict(format!("target already exists: {to}")));
        }
        fs::rename(&source, &target).map_err(|error| CoreError::io(&target, error))?;
        Ok(to.to_string())
    }

    pub fn restore_from_trash(
        &self,
        trash_path: &str,
        to: Option<&str>,
        overwrite: bool,
    ) -> Result<String> {
        self.ensure_writable()?;
        let (source, _) = self.safe_existing_nofollow(trash_path)?;
        let relative = self.relative_string(&source)?;
        if !relative.starts_with(".trash/") {
            return Err(CoreError::invalid(
                "restore source must be a file inside .trash",
            ));
        }
        let fallback = source
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| CoreError::invalid("trash file has no usable name"))?;
        let destination = to.unwrap_or(fallback);
        reject_reserved(destination)?;
        self.check_attachment_path(destination)?;
        let is_trash = Path::new(destination)
            .components()
            .next()
            .is_some_and(|component| component.as_os_str() == ".trash");
        if is_trash {
            return Err(CoreError::invalid("cannot restore a file into .trash"));
        }
        let (_, target) = self.safe_parent(destination, true)?;
        if target.exists() && !overwrite {
            return Err(CoreError::conflict(format!(
                "target already exists: {destination}"
            )));
        }
        fs::rename(&source, &target).map_err(|error| CoreError::io(&target, error))?;
        Ok(destination.to_string())
    }

    pub fn walk_notes(&self) -> Result<Vec<FileInfo>> {
        self.walk(true)
    }

    pub fn walk_all(&self) -> Result<Vec<FileInfo>> {
        self.walk(false)
    }

    fn walk(&self, notes_only: bool) -> Result<Vec<FileInfo>> {
        let root = self.root.clone();
        let settings = self.settings.clone();
        let walker = WalkDir::new(&root)
            .follow_links(false)
            .into_iter()
            .filter_entry(|entry| {
                if entry.depth() == 0 {
                    return true;
                }
                let Ok(rel) = entry.path().strip_prefix(&root) else {
                    return false;
                };
                !(entry.file_type().is_dir() && settings.is_excluded(rel))
            });

        let mut out = Vec::new();
        for entry in walker {
            let entry = entry.map_err(|error| {
                CoreError::internal(format!(
                    "walk {}: {error}",
                    error
                        .path()
                        .map(|path| path.display().to_string())
                        .unwrap_or_else(|| root.display().to_string())
                ))
            })?;
            if entry.depth() == 0 || entry.file_type().is_symlink() {
                continue;
            }
            if !entry.file_type().is_file() {
                continue;
            }
            if notes_only && !settings.allows_extension(entry.path()) {
                continue;
            }
            let rel = match entry.path().strip_prefix(&root) {
                Ok(rel) => rel,
                Err(_) => continue,
            };
            if settings.is_excluded(rel) {
                continue;
            }
            let metadata = match entry.metadata() {
                Ok(metadata) => metadata,
                Err(error) => {
                    return Err(CoreError::internal(format!(
                        "metadata {}: {error}",
                        entry.path().display()
                    )));
                }
            };
            out.push(FileInfo {
                path: rel
                    .components()
                    .map(|component| component.as_os_str().to_string_lossy().to_string())
                    .collect::<Vec<_>>()
                    .join("/"),
                size: metadata.len(),
                modified: modified_secs(&metadata),
                modified_nanos: modified_nanos(&metadata),
            });
        }

        out.sort_by(|left, right| left.path.cmp(&right.path));
        Ok(out)
    }

    pub fn folders(&self) -> Result<Vec<String>> {
        let root = self.root.clone();
        let settings = self.settings.clone();
        let walker = WalkDir::new(&root)
            .follow_links(false)
            .min_depth(1)
            .into_iter()
            .filter_entry(|entry| {
                let Ok(rel) = entry.path().strip_prefix(&root) else {
                    return false;
                };
                !(entry.file_type().is_dir() && settings.is_excluded(rel))
            });

        let mut out = Vec::new();
        for entry in walker {
            let entry = entry.map_err(|error| {
                CoreError::internal(format!(
                    "walk {}: {error}",
                    error
                        .path()
                        .map(|path| path.display().to_string())
                        .unwrap_or_else(|| root.display().to_string())
                ))
            })?;
            if entry.file_type().is_symlink() || !entry.file_type().is_dir() {
                continue;
            }
            if let Ok(rel) = entry.path().strip_prefix(&root)
                && !settings.is_excluded(rel)
            {
                out.push(
                    rel.components()
                        .map(|component| component.as_os_str().to_string_lossy().to_string())
                        .collect::<Vec<_>>()
                        .join("/"),
                );
            }
        }
        out.sort();
        Ok(out)
    }
}

pub(crate) fn modified_nanos(metadata: &fs::Metadata) -> Option<u64> {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| {
            duration
                .as_secs()
                .saturating_mul(1_000_000_000)
                .saturating_add(duration.subsec_nanos() as u64)
        })
}

pub(crate) fn modified_secs(metadata: &fs::Metadata) -> Option<u64> {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs())
}

pub(crate) fn title_from_path(path: &str) -> String {
    Path::new(path)
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string())
}

pub(crate) fn folder_matches(path: &str, folder: Option<&str>) -> bool {
    folder.is_none_or(|folder| path == folder || path.starts_with(&format!("{folder}/")))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::tempdir;

    use super::*;

    fn vault() -> (tempfile::TempDir, Vault) {
        let dir = tempdir().unwrap();
        let settings = VaultSettings {
            alias: "test".into(),
            path: dir.path().to_path_buf(),
            ..Default::default()
        };
        let vault = Vault::open(&settings).unwrap();
        (dir, vault)
    }

    #[test]
    fn refuses_writes_into_the_reserved_engine_directory() {
        let (dir, vault) = vault();
        let reserved = ".vaultorium/memory.sqlite3";

        assert!(vault.write_note(reserved, b"x", true, true).is_err());
        assert!(vault.check_note_path(".vaultorium/memories/a.md").is_err());
        assert!(
            vault
                .check_attachment_path(".vaultorium/snapshots/a.json")
                .is_err()
        );
        assert!(vault.check_folder_path(".vaultorium/memories").is_err());

        // A file must exist inside the reserved directory before it can be
        // moved or trashed, so create one behind the guard first.
        std::fs::create_dir_all(dir.path().join(".vaultorium/memories")).unwrap();
        std::fs::write(dir.path().join(".vaultorium/memories/a.md"), "body").unwrap();
        assert!(vault.trash(".vaultorium/memories/a.md").is_err());
        assert!(vault.move_note("note.md", reserved, true).is_err());
        assert!(
            vault
                .restore_from_trash(".trash/20260101-000000-a.md", Some(reserved), true)
                .is_err()
        );

        // Only the first component is reserved; a normal folder of that name is
        // still an ordinary path.
        assert!(vault.check_note_path("notes/.vaultorium/a.md").is_ok());
    }

    #[test]
    fn rejects_traversal_and_absolute_paths() {
        let (_dir, vault) = vault();
        assert!(vault.safe_rel("../outside").is_err());
        assert!(vault.safe_rel("/etc/passwd").is_err());
        assert!(vault.safe_rel("a/../../outside").is_err());
        assert!(vault.safe_rel("a\0b").is_err());
    }

    #[test]
    fn writes_reads_and_trashes_notes() {
        let (_dir, vault) = vault();
        vault
            .write_note("a/b.md", b"# Hello\n", false, true)
            .unwrap();
        let (text, _) = vault.read_text("a/b.md", 1024).unwrap();
        assert_eq!(text, "# Hello\n");
        assert_eq!(vault.walk_notes().unwrap()[0].path, "a/b.md");
        let trashed = vault.trash("a/b.md").unwrap();
        assert!(trashed.starts_with(".trash/"));
        assert!(vault.read_text("a/b.md", 1024).is_err());
        assert!(vault.read_text(&trashed, 1024).is_ok());
    }

    #[test]
    fn reserved_dir_is_rejected_with_a_leading_dot_slash() {
        let (_dir, vault) = vault();
        assert!(
            vault
                .check_attachment_path("./.vaultorium/memory.sqlite3")
                .is_err()
        );
        assert!(
            vault
                .check_note_path("./.vaultorium/memories/a.md")
                .is_err()
        );
        assert!(
            vault
                .write_note("./.vaultorium/x.md", b"x", true, true)
                .is_err()
        );
    }

    #[test]
    fn note_writes_are_capped_at_the_read_limit() {
        let (_dir, vault) = vault();
        let oversized = vec![b'a'; MAX_NOTE_BYTES + 1];
        let error = vault
            .write_note("big.md", &oversized, true, true)
            .unwrap_err();
        assert!(error.message.contains("limit"));
        assert!(!vault.root().join("big.md").exists());
    }

    #[test]
    fn trash_keeps_a_leading_number_in_the_name() {
        let (_dir, vault) = vault();
        vault
            .write_note("3-intro.md", b"# Intro\n", false, true)
            .unwrap();
        let trashed = vault.trash("3-intro.md").unwrap();
        assert_eq!(
            vault.restore_from_trash(&trashed, None, false).unwrap(),
            "3-intro.md"
        );
        assert!(vault.read_text("3-intro.md", 1024).is_ok());
    }

    #[test]
    fn refuses_symlink_escape() {
        let dir = tempdir().unwrap();
        let outside = tempdir().unwrap();
        let secret = outside.path().join("secret.md");
        fs::write(&secret, "secret").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&secret, dir.path().join("link.md")).unwrap();
        let settings = VaultSettings {
            alias: "test".into(),
            path: dir.path().to_path_buf(),
            ..Default::default()
        };
        let vault = Vault::open(&settings).unwrap();
        assert!(vault.read_text("link.md", 1024).is_err());
        assert!(vault.write_note("link.md", b"x", true, false).is_err());
    }

    #[test]
    fn excludes_dotfolders() {
        let (dir, vault) = vault();
        fs::create_dir_all(dir.path().join(".obsidian")).unwrap();
        fs::write(dir.path().join(".obsidian/app.json"), "{}").unwrap();
        fs::write(dir.path().join("note.md"), "# Note\n").unwrap();
        let notes = vault.walk_notes().unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].path, "note.md");
    }

    #[test]
    fn read_only_vault_rejects_writes() {
        let dir = tempdir().unwrap();
        let settings = VaultSettings {
            alias: "test".into(),
            path: dir.path().to_path_buf(),
            read_only: true,
            ..Default::default()
        };
        let vault = Vault::open(&settings).unwrap();
        assert!(vault.write_note("x.md", b"x", false, true).is_err());
    }

    #[test]
    fn failed_atomic_write_preserves_existing_content() {
        let (_dir, vault) = vault();
        vault
            .write_note("a.md", b"old content\n", false, true)
            .unwrap();
        FAIL_BEFORE_RENAME.with(|flag| flag.set(true));
        assert!(
            vault
                .write_note("a.md", b"new content\n", true, false)
                .is_err()
        );
        assert_eq!(vault.read_text("a.md", 1024).unwrap().0, "old content\n");
    }

    #[test]
    fn refuses_symlinked_directory_escape() {
        let dir = tempdir().unwrap();
        let outside = tempdir().unwrap();
        fs::write(outside.path().join("secret.md"), "secret").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), dir.path().join("linked")).unwrap();
        let settings = VaultSettings {
            alias: "test".into(),
            path: dir.path().to_path_buf(),
            ..Default::default()
        };
        let vault = Vault::open(&settings).unwrap();
        assert!(
            vault
                .write_note("linked/note.md", b"x", false, true)
                .is_err()
        );
        assert!(vault.read_text("linked/secret.md", 1024).is_err());
    }
}
