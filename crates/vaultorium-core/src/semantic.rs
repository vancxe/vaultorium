use std::cmp::Ordering;
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use chrono::Utc;
use model2vec_rs::model::StaticModel;
use serde_json::{Value, json};

use crate::error::{CoreError, Result};
use crate::markdown;
use crate::vault::{FileInfo, Vault, title_from_path};
use vaultorium_types::{
    CORE_PROTOCOL_VERSION, CoreRequest, CoreResponse, SemanticSearchArgs, SemanticSettings,
    Settings, ops,
};

const INDEX_MAGIC: &[u8; 8] = b"VLTIDX01";
const INDEX_VERSION: u32 = 2;
const MAX_NOTE_BYTES: usize = 8 * 1024 * 1024;
const MAX_CHUNKS: u32 = 1_000_000;

struct IndexEntry {
    path: String,
    chunk: u32,
    start_line: u32,
    snippet: String,
    vector: Vec<f32>,
}

struct Index {
    dim: usize,
    note_count: u32,
    built_at: u64,
    model_stamp: u64,
    fingerprint: [u8; 32],
    entries: Vec<IndexEntry>,
}

struct Chunk {
    index: u32,
    start_line: u32,
    text: String,
    snippet: String,
}

struct Pending {
    path: String,
    chunk: Chunk,
    embed_text: String,
}

pub fn reindex(vault: &Vault, settings: &SemanticSettings) -> Result<Value> {
    if !settings.enabled {
        return Err(CoreError::unsupported(
            "semantic search is disabled in config",
        ));
    }
    let model = load_model(settings)?;
    let index = build_index(vault, settings, &model)?;
    let path = index_path(settings, vault);
    index.save(&path)?;
    Ok(json!({
        "vault": vault.alias(),
        "dim": index.dim,
        "notes": index.note_count,
        "chunks": index.entries.len(),
        "model": model_name(settings),
        "index_file": path.file_name().map(|name| name.to_string_lossy().to_string()),
        "built_at": index.built_at,
    }))
}

pub fn search(
    vault: &Vault,
    settings: &SemanticSettings,
    query: &str,
    limit: Option<usize>,
) -> Result<Value> {
    if !settings.enabled {
        return Err(CoreError::unsupported(
            "semantic search is disabled in config",
        ));
    }
    let query = query.trim();
    if query.is_empty() {
        return Err(CoreError::invalid("query must not be empty"));
    }

    let model = load_model(settings)?;
    search_with_model(vault, settings, &model, query, limit)
}

/// Run a semantic query using an already-loaded model. The cache worker uses
/// this to avoid paying the model load on every tool call.
pub fn search_with_model(
    vault: &Vault,
    settings: &SemanticSettings,
    model: &StaticModel,
    query: &str,
    limit: Option<usize>,
) -> Result<Value> {
    let query = query.trim();
    if query.is_empty() {
        return Err(CoreError::invalid("query must not be empty"));
    }

    let files = vault.walk_notes()?;
    let note_count = files.len();
    let fingerprint = vault_fingerprint(&files);
    let stamp = model_stamp(settings)?;
    let path = index_path(settings, vault);
    let mut auto_reindexed = false;

    let index = match Index::load(&path) {
        Ok(index)
            if index.model_stamp == stamp
                && index.dim == model.dim()
                && index.fingerprint == fingerprint =>
        {
            index
        }
        _ => {
            if note_count <= settings.auto_reindex_max_notes {
                let index = build_index(vault, settings, model)?;
                index.save(&path)?;
                auto_reindexed = true;
                index
            } else {
                return Err(CoreError::stale_index(
                    "semantic index is missing or stale; call reindex",
                ));
            }
        }
    };

    let query_vector = model.encode_single(query);
    let mut scored = index
        .entries
        .iter()
        .enumerate()
        .map(|(position, entry)| (cosine(&query_vector, &entry.vector), position))
        .collect::<Vec<_>>();
    scored.sort_by(|left, right| right.0.partial_cmp(&left.0).unwrap_or(Ordering::Equal));

    let limit = limit.unwrap_or(settings.top_k).clamp(1, 50);
    let mut seen = HashMap::new();
    let mut results = Vec::new();
    for (score, position) in scored {
        if score <= 0.0 {
            continue;
        }
        let entry = &index.entries[position];
        if seen.insert(entry.path.clone(), ()).is_some() {
            continue;
        }
        results.push(json!({
            "path": entry.path,
            "score": score,
            "snippet": entry.snippet,
            "start_line": entry.start_line,
            "chunk": entry.chunk,
        }));
        if results.len() >= limit {
            break;
        }
    }

    Ok(json!({
        "vault": vault.alias(),
        "query": query,
        "results": results,
        "total": results.len(),
        "dim": index.dim,
        "model": model_name(settings),
        "index_file": path.file_name().map(|name| name.to_string_lossy().to_string()),
        "index_built_at": index.built_at,
        "note_count": index.note_count,
        "chunk_count": index.entries.len(),
        "auto_reindexed": auto_reindexed,
    }))
}

/// Long-lived semantic worker used by the router.
///
/// The router keeps this process warm only while semantic search is active.
/// It reads one JSON `CoreRequest` per line and writes one `CoreResponse` per
/// line. The model is loaded once; the router kills the process after its idle
/// timeout so total idle RAM returns to the router footprint.
/// Upper bound for one cache request line.
const MAX_CACHE_LINE_BYTES: usize = 16 * 1024 * 1024;

pub fn run_stdin_cache(settings: &Settings) -> Result<()> {
    if !settings.semantic.enabled {
        return Err(CoreError::unsupported(
            "semantic search is disabled in config",
        ));
    }
    let model = load_model(&settings.semantic)?;
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();

    // Bounded line reader: a caller cannot make the cache buffer an unbounded
    // line before validating anything.
    let mut reader = std::io::BufReader::new(stdin.lock());
    let mut buffer: Vec<u8> = Vec::new();
    loop {
        buffer.clear();
        let mut overflow = false;
        let mut eof = false;
        loop {
            let mut byte = [0u8; 1];
            let read = reader.read(&mut byte).map_err(|error| {
                CoreError::internal(format!("read semantic cache request: {error}"))
            })?;
            if read == 0 {
                eof = true;
                break;
            }
            if byte[0] == b'\n' {
                break;
            }
            if buffer.len() >= MAX_CACHE_LINE_BYTES {
                overflow = true;
                break;
            }
            buffer.push(byte[0]);
        }
        if overflow {
            // Drain to the end of the oversized line so framing recovers.
            loop {
                let mut byte = [0u8; 1];
                let read = reader.read(&mut byte).map_err(|error| {
                    CoreError::internal(format!("read semantic cache request: {error}"))
                })?;
                if read == 0 || byte[0] == b'\n' {
                    break;
                }
            }
            let response = CoreResponse::err(
                "invalid_params",
                format!("semantic cache request exceeds {MAX_CACHE_LINE_BYTES} bytes"),
            );
            let text = serde_json::to_string(&response).map_err(|error| {
                CoreError::internal(format!("write semantic cache response: {error}"))
            })?;
            stdout
                .write_all(text.as_bytes())
                .and_then(|()| stdout.write_all(b"\n"))
                .map_err(|error| CoreError::io("<stdout>", error))?;
            stdout
                .flush()
                .map_err(|error| CoreError::io("<stdout>", error))?;
            if eof {
                break;
            }
            continue;
        }
        if buffer.is_empty() && eof {
            break;
        }
        let line = String::from_utf8_lossy(&buffer).into_owned();
        if line.trim().is_empty() {
            if eof {
                break;
            }
            continue;
        }
        let response = match serde_json::from_str::<CoreRequest>(&line) {
            Ok(request) if request.version != CORE_PROTOCOL_VERSION => CoreResponse::err(
                "unsupported_protocol",
                format!(
                    "worker protocol version {} is not supported; this worker speaks {CORE_PROTOCOL_VERSION}",
                    request.version
                ),
            ),
            Ok(request) if request.op == ops::SEMANTIC_SEARCH => {
                match semantic_request(settings, &model, request.args) {
                    Ok(data) => CoreResponse::ok(data),
                    Err(error) => CoreResponse::err(error.code, error.message),
                }
            }
            Ok(request) => CoreResponse::err(
                "unsupported",
                format!("unsupported semantic cache op: {}", request.op),
            ),
            Err(error) => CoreResponse::err(
                "invalid_params",
                format!("invalid semantic cache request: {error}"),
            ),
        };
        serde_json::to_writer(&mut stdout, &response).map_err(|error| {
            CoreError::internal(format!("write semantic cache response: {error}"))
        })?;
        stdout
            .write_all(b"\n")
            .map_err(|error| CoreError::io("<stdout>", error))?;
        stdout
            .flush()
            .map_err(|error| CoreError::io("<stdout>", error))?;
    }
    Ok(())
}

fn semantic_request(settings: &Settings, model: &StaticModel, args: Value) -> Result<Value> {
    let args: SemanticSearchArgs = serde_json::from_value(args)
        .map_err(|error| CoreError::invalid(format!("invalid semantic arguments: {error}")))?;
    let vault = settings
        .vault(args.vault.as_deref())
        .map_err(CoreError::invalid)?;
    let vault = Vault::open(vault)?;
    search_with_model(&vault, &settings.semantic, model, &args.query, args.limit)
}

fn load_model(settings: &SemanticSettings) -> Result<StaticModel> {
    for file in ["config.json", "tokenizer.json", "model.safetensors"] {
        let path = settings.model_dir.join(file);
        if !path.is_file() {
            return Err(CoreError::model_missing(format!(
                "Model file missing: {}. Run scripts/download-model.sh.",
                path.display()
            )));
        }
    }
    StaticModel::from_pretrained(&settings.model_dir, None, None, None).map_err(|error| {
        CoreError::model_missing(format!("Could not load Model2Vec model: {error}"))
    })
}

fn build_index(vault: &Vault, settings: &SemanticSettings, model: &StaticModel) -> Result<Index> {
    let files = vault.walk_notes()?;
    let note_count = files.len();
    let mut pending = Vec::new();

    for file in &files {
        let Ok((text, _)) = vault.read_text(&file.path, MAX_NOTE_BYTES) else {
            continue;
        };
        let parsed = markdown::parse(&text);
        let offset = markdown::body_line_offset(&text);
        let title = markdown::title(&parsed, &title_from_path(&file.path));
        for chunk in chunk_body(&parsed.body, settings.max_chars, offset) {
            let embed_text = format!("{title}\n{}", chunk.text);
            pending.push(Pending {
                path: file.path.clone(),
                chunk,
                embed_text,
            });
        }
    }

    let dim = model.dim();
    if dim == 0 {
        return Err(CoreError::internal("embedding model returned dimension 0"));
    }
    let mut entries = Vec::with_capacity(pending.len());
    for batch in pending.chunks(128) {
        let texts = batch
            .iter()
            .map(|pending| pending.embed_text.clone())
            .collect::<Vec<_>>();
        let vectors = model.encode(&texts);
        if vectors.len() != batch.len() {
            return Err(CoreError::internal(
                "embedding model returned the wrong number of vectors",
            ));
        }
        for (pending, vector) in batch.iter().zip(vectors) {
            if vector.len() != dim {
                return Err(CoreError::internal(
                    "embedding model returned a vector with the wrong dimension",
                ));
            }
            entries.push(IndexEntry {
                path: pending.path.clone(),
                chunk: pending.chunk.index,
                start_line: pending.chunk.start_line,
                snippet: pending.chunk.snippet.clone(),
                vector,
            });
        }
    }

    Ok(Index {
        dim,
        note_count: note_count as u32,
        built_at: Utc::now().timestamp().max(0) as u64,
        model_stamp: model_stamp(settings)?,
        fingerprint: vault_fingerprint(&files),
        entries,
    })
}

/// Byte-exact identity of the note set: path, size and nanosecond mtime for
/// every note. Deletions, additions, renames and same-second edits all change
/// it, which the previous "newest mtime" rule missed.
fn vault_fingerprint(files: &[FileInfo]) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    for file in files {
        hasher.update(file.path.as_bytes());
        hasher.update(&[0]);
        hasher.update(&file.size.to_le_bytes());
        hasher.update(&file.modified_nanos.unwrap_or(0).to_le_bytes());
    }
    *hasher.finalize().as_bytes()
}

fn chunk_body(body: &str, max_chars: usize, offset: usize) -> Vec<Chunk> {
    let max_chars = max_chars.clamp(200, 4000);
    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut start_line = 0usize;
    let mut index = 0u32;

    for (line_number, line) in body.lines().enumerate() {
        if line.trim().is_empty() {
            flush_chunk(&mut chunks, &mut current, start_line, &mut index);
            continue;
        }
        if current.is_empty() {
            start_line = line_number + 1 + offset;
        }

        if line.len() > max_chars {
            flush_chunk(&mut chunks, &mut current, start_line, &mut index);
            let mut start = 0usize;
            while start < line.len() {
                let end = char_boundary(line, start, max_chars);
                current.push_str(&line[start..end]);
                flush_chunk(
                    &mut chunks,
                    &mut current,
                    line_number + 1 + offset,
                    &mut index,
                );
                start = end;
            }
            continue;
        }

        if !current.is_empty() && current.len() + 1 + line.len() > max_chars {
            flush_chunk(&mut chunks, &mut current, start_line, &mut index);
            start_line = line_number + 1;
        }
        current.push_str(line);
        current.push('\n');
    }

    flush_chunk(&mut chunks, &mut current, start_line, &mut index);
    chunks
}

fn flush_chunk(chunks: &mut Vec<Chunk>, current: &mut String, start_line: usize, index: &mut u32) {
    let text = current.trim().to_string();
    current.clear();
    if text.is_empty() {
        return;
    }
    let snippet = text
        .chars()
        .take(200)
        .collect::<String>()
        .replace('\n', " ");
    chunks.push(Chunk {
        index: *index,
        start_line: start_line as u32,
        text,
        snippet,
    });
    *index += 1;
}

fn char_boundary(value: &str, start: usize, max_chars: usize) -> usize {
    let mut end = (start + max_chars).min(value.len());
    while end > start && !value.is_char_boundary(end) {
        end -= 1;
    }
    if end == start {
        end = value[start..]
            .char_indices()
            .nth(1)
            .map(|(offset, _)| start + offset)
            .unwrap_or(value.len());
    }
    end
}

fn index_path(settings: &SemanticSettings, vault: &Vault) -> PathBuf {
    settings.index_dir.join(format!("{}.idx", vault.alias()))
}

fn model_name(settings: &SemanticSettings) -> String {
    settings
        .model_dir
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "model2vec".into())
}

fn model_stamp(settings: &SemanticSettings) -> Result<u64> {
    let path = settings.model_dir.join("model.safetensors");
    let metadata = fs::metadata(&path)
        .map_err(|error| CoreError::model_missing(format!("{}: {error}", path.display())))?;
    let mtime = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    Ok(metadata.len() ^ mtime.rotate_left(17))
}

fn cosine(left: &[f32], right: &[f32]) -> f32 {
    if left.len() != right.len() {
        return 0.0;
    }
    let mut dot = 0.0f32;
    let mut left_norm = 0.0f32;
    let mut right_norm = 0.0f32;
    for (left, right) in left.iter().zip(right) {
        dot += left * right;
        left_norm += left * left;
        right_norm += right * right;
    }
    if left_norm == 0.0 || right_norm == 0.0 {
        return 0.0;
    }
    dot / (left_norm.sqrt() * right_norm.sqrt())
}

impl Index {
    fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| CoreError::io(parent, error))?;
        }
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "index".into());
        let nanos = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let temp = path.with_file_name(format!(".{name}.tmp-{}-{nanos}", std::process::id()));

        let result = (|| -> Result<()> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp)
                .map_err(|error| CoreError::io(&temp, error))?;
            file.write_all(INDEX_MAGIC)
                .map_err(|error| CoreError::io(&temp, error))?;
            file.write_all(&INDEX_VERSION.to_le_bytes())
                .map_err(|error| CoreError::io(&temp, error))?;
            file.write_all(&(self.dim as u32).to_le_bytes())
                .map_err(|error| CoreError::io(&temp, error))?;
            file.write_all(&(self.entries.len() as u32).to_le_bytes())
                .map_err(|error| CoreError::io(&temp, error))?;
            file.write_all(&self.note_count.to_le_bytes())
                .map_err(|error| CoreError::io(&temp, error))?;
            file.write_all(&self.built_at.to_le_bytes())
                .map_err(|error| CoreError::io(&temp, error))?;
            file.write_all(&self.model_stamp.to_le_bytes())
                .map_err(|error| CoreError::io(&temp, error))?;
            file.write_all(&self.fingerprint)
                .map_err(|error| CoreError::io(&temp, error))?;

            for entry in &self.entries {
                if entry.path.len() > u16::MAX as usize || entry.snippet.len() > u16::MAX as usize {
                    return Err(CoreError::internal("semantic index entry is too large"));
                }
                file.write_all(&(entry.path.len() as u16).to_le_bytes())
                    .map_err(|error| CoreError::io(&temp, error))?;
                file.write_all(entry.path.as_bytes())
                    .map_err(|error| CoreError::io(&temp, error))?;
                file.write_all(&entry.chunk.to_le_bytes())
                    .map_err(|error| CoreError::io(&temp, error))?;
                file.write_all(&entry.start_line.to_le_bytes())
                    .map_err(|error| CoreError::io(&temp, error))?;
                file.write_all(&(entry.snippet.len() as u16).to_le_bytes())
                    .map_err(|error| CoreError::io(&temp, error))?;
                file.write_all(entry.snippet.as_bytes())
                    .map_err(|error| CoreError::io(&temp, error))?;
                let mut buffer = Vec::with_capacity(self.dim * 4);
                for value in &entry.vector {
                    buffer.extend_from_slice(&value.to_le_bytes());
                }
                file.write_all(&buffer)
                    .map_err(|error| CoreError::io(&temp, error))?;
            }
            file.sync_all()
                .map_err(|error| CoreError::io(&temp, error))?;
            drop(file);
            fs::rename(&temp, path).map_err(|error| CoreError::io(path, error))?;
            #[cfg(unix)]
            {
                if let Some(parent) = path.parent()
                    && let Ok(dir) = File::open(parent)
                {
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

    fn load(path: &Path) -> Result<Self> {
        let file = File::open(path).map_err(|error| {
            CoreError::stale_index(format!(
                "semantic index not found at {}: {error}",
                path.display()
            ))
        })?;
        let mut reader = BufReader::new(file);
        let mut magic = [0u8; 8];
        read_exact(&mut reader, &mut magic)?;
        if &magic != INDEX_MAGIC {
            return Err(CoreError::stale_index(
                "semantic index has an invalid header",
            ));
        }
        let version = read_u32(&mut reader)?;
        if version != INDEX_VERSION {
            return Err(CoreError::stale_index(
                "semantic index version is not supported",
            ));
        }
        let dim = read_u32(&mut reader)? as usize;
        let count = read_u32(&mut reader)?;
        let note_count = read_u32(&mut reader)?;
        let built_at = read_u64(&mut reader)?;
        let model_stamp = read_u64(&mut reader)?;
        let mut fingerprint = [0u8; 32];
        read_exact(&mut reader, &mut fingerprint)?;

        if dim == 0 || dim > 4096 || count > MAX_CHUNKS {
            return Err(CoreError::stale_index(
                "semantic index header is out of range",
            ));
        }

        let mut entries = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let path_len = read_u16(&mut reader)? as usize;
            let mut path = vec![0u8; path_len];
            read_exact(&mut reader, &mut path)?;
            let path = String::from_utf8(path)
                .map_err(|_| CoreError::stale_index("semantic index has a non-UTF-8 path"))?;
            let chunk = read_u32(&mut reader)?;
            let start_line = read_u32(&mut reader)?;
            let snippet_len = read_u16(&mut reader)? as usize;
            let mut snippet = vec![0u8; snippet_len];
            read_exact(&mut reader, &mut snippet)?;
            let snippet = String::from_utf8(snippet)
                .map_err(|_| CoreError::stale_index("semantic index has a non-UTF-8 snippet"))?;
            let mut raw = vec![0u8; dim * 4];
            read_exact(&mut reader, &mut raw)?;
            let vector = raw
                .as_chunks::<4>()
                .0
                .iter()
                .map(|bytes| f32::from_le_bytes(*bytes))
                .collect();
            entries.push(IndexEntry {
                path,
                chunk,
                start_line,
                snippet,
                vector,
            });
        }

        Ok(Self {
            dim,
            note_count,
            built_at,
            model_stamp,
            fingerprint,
            entries,
        })
    }
}

fn read_u16(reader: &mut impl Read) -> Result<u16> {
    let mut bytes = [0u8; 2];
    read_exact(reader, &mut bytes)?;
    Ok(u16::from_le_bytes(bytes))
}

fn read_u32(reader: &mut impl Read) -> Result<u32> {
    let mut bytes = [0u8; 4];
    read_exact(reader, &mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}

fn read_u64(reader: &mut impl Read) -> Result<u64> {
    let mut bytes = [0u8; 8];
    read_exact(reader, &mut bytes)?;
    Ok(u64::from_le_bytes(bytes))
}

fn read_exact(reader: &mut impl Read, bytes: &mut [u8]) -> Result<()> {
    reader
        .read_exact(bytes)
        .map_err(|error| CoreError::stale_index(format!("corrupt semantic index: {error}")))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::tempdir;
    use vaultorium_types::VaultSettings;

    use super::*;

    #[test]
    fn chunks_long_lines_and_paragraphs() {
        let body = format!("# Heading\n\n{}\n\nshort", "word ".repeat(200));
        let chunks = chunk_body(&body, 200, 0);
        assert!(chunks.len() > 1);
        assert!(chunks.iter().all(|chunk| !chunk.text.is_empty()));
    }

    fn info(path: &str, size: u64, nanos: u64) -> FileInfo {
        FileInfo {
            path: path.into(),
            size,
            modified: Some(nanos / 1_000_000_000),
            modified_nanos: Some(nanos),
        }
    }

    #[test]
    fn fingerprint_tracks_edits_and_deletions() {
        let base = vec![info("a.md", 10, 1_000), info("b.md", 20, 2_000)];
        let fingerprint = vault_fingerprint(&base);
        assert_eq!(fingerprint, vault_fingerprint(&base.clone()));
        let mut edited = base.clone();
        edited[0].modified_nanos = Some(1_001);
        assert_ne!(fingerprint, vault_fingerprint(&edited));
        let mut shorter = base.clone();
        shorter.pop();
        assert_ne!(fingerprint, vault_fingerprint(&shorter));
    }

    #[test]
    fn semantic_roundtrip_if_model_present() {
        let model_dir = std::env::var_os("VAULTORIUM_MODEL_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/models/potion-base-8M")
            });
        if !model_dir.join("model.safetensors").is_file() {
            return;
        }
        let dir = tempdir().unwrap();
        let index_dir = dir.path().join("index");
        fs::write(
            dir.path().join("physics.md"),
            "# Physics\n\nQuantum entanglement links particles across distance.\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("cooking.md"),
            "# Cooking\n\nA sourdough starter needs flour and water.\n",
        )
        .unwrap();
        let settings = VaultSettings {
            alias: "test".into(),
            path: dir.path().to_path_buf(),
            ..Default::default()
        };
        let vault = Vault::open(&settings).unwrap();
        let semantic = SemanticSettings {
            model_dir,
            index_dir,
            ..Default::default()
        };
        let index = reindex(&vault, &semantic).unwrap();
        assert!(index["chunks"].as_u64().unwrap() >= 2);
        let result = search(&vault, &semantic, "entangled particles", Some(5)).unwrap();
        let results = result["results"].as_array().unwrap();
        assert!(results.iter().any(|result| result["path"] == "physics.md"));
        // Deleting a note must invalidate the index even though no surviving
        // note changed.
        fs::remove_file(dir.path().join("physics.md")).unwrap();
        let result = search(&vault, &semantic, "entangled particles", Some(5)).unwrap();
        let results = result["results"].as_array().unwrap();
        assert!(results.iter().all(|result| result["path"] != "physics.md"));
    }
}
