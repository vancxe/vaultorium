use std::collections::{HashMap, HashSet, VecDeque};

use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use serde_json::{Value, json};

use crate::error::{CoreError, Result};
use crate::markdown;
use crate::vault::{Vault, title_from_path};
use vaultorium_types::{
    GetBacklinksArgs, GetGraphArgs, GetLinksArgs, ListOrphanNotesArgs, ListUnresolvedLinksArgs,
    OpenNoteArgs,
};

use crate::vault::MAX_NOTE_BYTES;

const PATH_SET: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'?')
    .add(b'&')
    .add(b'=')
    .add(b'+');

struct NoteEntry {
    path: String,
    title: String,
    aliases: Vec<String>,
    parsed: markdown::ParsedNote,
}

struct NoteIndex {
    entries: Vec<NoteEntry>,
    by_path: HashMap<String, usize>,
    lookup: HashMap<String, usize>,
}

impl NoteIndex {
    fn build(vault: &Vault) -> Result<Self> {
        let mut entries = Vec::new();
        for file in vault.walk_notes()? {
            let Ok((text, _)) = vault.read_text(&file.path, MAX_NOTE_BYTES) else {
                continue;
            };
            let parsed = markdown::parse(&text);
            let title = markdown::title(&parsed, &title_from_path(&file.path));
            entries.push(NoteEntry {
                path: file.path,
                title,
                aliases: parsed.aliases.clone(),
                parsed,
            });
        }

        let mut by_path = HashMap::new();
        let mut lookup = HashMap::new();
        for (index, entry) in entries.iter().enumerate() {
            by_path.entry(entry.path.clone()).or_insert(index);
            insert_lookup(&mut lookup, &entry.path, index);
            insert_lookup(&mut lookup, &title_from_path(&entry.path), index);
            insert_lookup(&mut lookup, &entry.title, index);
            for alias in &entry.aliases {
                insert_lookup(&mut lookup, alias, index);
            }
        }

        Ok(Self {
            entries,
            by_path,
            lookup,
        })
    }

    fn resolve(&self, target: &str, current: &str) -> Option<usize> {
        let target = target.trim();
        if target.is_empty() {
            return self.by_path.get(current).copied();
        }
        let target = target.trim_start_matches('/');
        let target = strip_note_extension(target);
        let key = target.to_lowercase();
        self.lookup.get(&key).copied()
    }

    fn entry_for(&self, path: &str) -> Option<usize> {
        let path = strip_note_extension(path.trim_start_matches('/'));
        self.by_path
            .get(&path)
            .copied()
            .or_else(|| self.lookup.get(&path.to_lowercase()).copied())
    }

    fn edges(&self) -> Vec<(usize, usize, &markdown::Link)> {
        let mut edges = Vec::new();
        for (source, entry) in self.entries.iter().enumerate() {
            for link in &entry.parsed.links {
                if link.external {
                    continue;
                }
                if let Some(target) = self.resolve(&link.target, &entry.path)
                    && target != source
                {
                    edges.push((source, target, link));
                }
            }
        }
        edges
    }
}

pub fn get_links(vault: &Vault, args: &GetLinksArgs) -> Result<Value> {
    let index = NoteIndex::build(vault)?;
    let Some(source) = index.entry_for(&args.path) else {
        return Err(CoreError::not_found(format!(
            "note not found: {}",
            args.path
        )));
    };
    let entry = &index.entries[source];
    let include_unresolved = args.include_unresolved.unwrap_or(true);

    let mut links = Vec::new();
    let mut unresolved = 0usize;
    for link in &entry.parsed.links {
        let resolved = if link.external {
            None
        } else {
            index.resolve(&link.target, &entry.path)
        };
        if resolved.is_none() && !link.external {
            unresolved += 1;
        }
        if resolved.is_none() && !include_unresolved {
            continue;
        }
        links.push(json!({
            "target": link.target,
            "resolved": resolved.map(|resolved_index| index.entries[resolved_index].path.clone()),
            "heading": link.heading,
            "alias": link.alias,
            "embed": link.embed,
            "kind": link.kind,
            "external": link.external,
            "line": link.line,
        }));
    }

    Ok(json!({
        "vault": vault.alias(),
        "path": entry.path,
        "links": links,
        "unresolved": unresolved,
    }))
}

pub fn get_backlinks(vault: &Vault, args: &GetBacklinksArgs) -> Result<Value> {
    let index = NoteIndex::build(vault)?;
    let Some(target) = index.entry_for(&args.path) else {
        return Err(CoreError::not_found(format!(
            "note not found: {}",
            args.path
        )));
    };
    let target_path = &index.entries[target].path;
    let mut backlinks = Vec::new();

    for (source, entry) in index.entries.iter().enumerate() {
        if source == target {
            continue;
        }
        for link in &entry.parsed.links {
            if link.external {
                continue;
            }
            if index.resolve(&link.target, &entry.path) == Some(target) {
                backlinks.push(json!({
                    "source": entry.path,
                    "title": entry.title,
                    "heading": link.heading,
                    "alias": link.alias,
                    "embed": link.embed,
                    "kind": link.kind,
                    "line": link.line,
                }));
            }
        }
    }

    Ok(json!({
        "vault": vault.alias(),
        "path": target_path,
        "backlinks": backlinks,
        "total": backlinks.len(),
    }))
}

pub fn get_graph(vault: &Vault, args: &GetGraphArgs) -> Result<Value> {
    let index = NoteIndex::build(vault)?;
    let edges = index.edges();
    let limit = args.limit.unwrap_or(500).clamp(1, 5000);

    let selected: HashSet<usize> = match &args.note {
        Some(note) => {
            let Some(start) = index.entry_for(note) else {
                return Err(CoreError::not_found(format!("note not found: {note}")));
            };
            let depth = args.depth.unwrap_or(1).clamp(0, 5) as usize;
            let mut adjacency: HashMap<usize, Vec<usize>> = HashMap::new();
            for (source, target, _) in &edges {
                adjacency.entry(*source).or_default().push(*target);
                adjacency.entry(*target).or_default().push(*source);
            }
            let mut visited = HashSet::new();
            let mut queue = VecDeque::new();
            visited.insert(start);
            queue.push_back((start, 0usize));
            while let Some((node, level)) = queue.pop_front() {
                if level >= depth {
                    continue;
                }
                for next in adjacency.get(&node).into_iter().flatten() {
                    if visited.insert(*next) {
                        queue.push_back((*next, level + 1));
                    }
                }
            }
            visited
        }
        None => index.entries.iter().enumerate().map(|(i, _)| i).collect(),
    };

    let mut selected_vec = selected.iter().copied().collect::<Vec<_>>();
    selected_vec.sort_by(|left, right| index.entries[*left].path.cmp(&index.entries[*right].path));
    let nodes = selected_vec
        .iter()
        .take(limit)
        .map(|node_index| {
            let entry = &index.entries[*node_index];
            json!({
                "id": entry.path,
                "title": entry.title,
                "tags": entry.parsed.tags,
            })
        })
        .collect::<Vec<_>>();
    let node_ids = nodes
        .iter()
        .map(|node| node["id"].as_str().unwrap_or("").to_string())
        .collect::<HashSet<_>>();

    let mut seen = HashSet::new();
    let mut graph_edges = Vec::new();
    for (source, target, link) in edges {
        if !selected.contains(&source) || !selected.contains(&target) {
            continue;
        }
        let source_path = &index.entries[source].path;
        let target_path = &index.entries[target].path;
        if !node_ids.contains(source_path) || !node_ids.contains(target_path) {
            continue;
        }
        let (first, second) = if source_path <= target_path {
            (source_path, target_path)
        } else {
            (target_path, source_path)
        };
        let key = format!("{first}\0{second}\0{}\0{}", link.kind, link.embed);
        if seen.insert(key) {
            graph_edges.push(json!({
                "source": source_path,
                "target": target_path,
                "kind": link.kind,
                "embed": link.embed,
            }));
        }
    }

    Ok(json!({
        "vault": vault.alias(),
        "note": args.note,
        "nodes": nodes,
        "edges": graph_edges,
        "node_count": nodes.len(),
        "edge_count": graph_edges.len(),
    }))
}

pub fn list_orphan_notes(vault: &Vault, args: &ListOrphanNotesArgs) -> Result<Value> {
    let index = NoteIndex::build(vault)?;
    let folder = args
        .folder
        .as_deref()
        .map(|folder| folder.trim_matches('/').trim().to_string())
        .filter(|folder| !folder.is_empty());
    let limit = args.limit.unwrap_or(100).clamp(1, 500);
    let mut linked = vec![false; index.entries.len()];
    for (source, target, _) in index.edges() {
        linked[source] = true;
        linked[target] = true;
    }
    let mut notes = Vec::new();
    let mut total = 0usize;
    for (position, entry) in index.entries.iter().enumerate() {
        if linked[position]
            || folder.as_deref().is_some_and(|folder| {
                entry.path != folder && !entry.path.starts_with(&format!("{folder}/"))
            })
        {
            continue;
        }
        total += 1;
        if notes.len() < limit {
            notes
                .push(json!({"path": entry.path, "title": entry.title, "tags": entry.parsed.tags}));
        }
    }
    Ok(json!({
        "vault": vault.alias(),
        "notes": notes,
        "total": total,
    }))
}

pub fn list_unresolved_links(vault: &Vault, args: &ListUnresolvedLinksArgs) -> Result<Value> {
    let index = NoteIndex::build(vault)?;
    let folder = args
        .folder
        .as_deref()
        .map(|folder| folder.trim_matches('/').trim().to_string())
        .filter(|folder| !folder.is_empty());
    let limit = args.limit.unwrap_or(100).clamp(1, 500);
    let mut links = Vec::new();
    let mut total = 0usize;
    for entry in &index.entries {
        if let Some(folder) = folder.as_deref()
            && entry.path != folder
            && !entry.path.starts_with(&format!("{folder}/"))
        {
            continue;
        }
        for link in &entry.parsed.links {
            if link.external || index.resolve(&link.target, &entry.path).is_some() {
                continue;
            }
            total += 1;
            if links.len() < limit {
                links.push(json!({
                    "path": entry.path,
                    "line": link.line,
                    "target": link.target,
                    "heading": link.heading,
                    "alias": link.alias,
                    "kind": link.kind,
                }));
            }
        }
    }
    Ok(json!({
        "vault": vault.alias(),
        "links": links,
        "total": total,
    }))
}

pub fn open_note(vault: &Vault, args: &OpenNoteArgs) -> Result<Value> {
    vault.check_note_path(&args.path)?;
    let path = vault.safe_existing(&args.path)?;
    let relative = vault.relative_string(&path)?;
    let note_path = strip_note_extension(&relative);
    let vault_name = vault.display_name();
    let encoded_vault = utf8_percent_encode(vault_name, PATH_SET);
    let encoded_file = utf8_percent_encode(&note_path, PATH_SET);
    let uri = format!("obsidian://open?vault={encoded_vault}&file={encoded_file}");
    Ok(json!({
        "vault": vault.alias(),
        "vault_name": vault_name,
        "path": relative,
        "uri": uri,
    }))
}

fn insert_lookup(lookup: &mut HashMap<String, usize>, key: &str, index: usize) {
    let key = strip_note_extension(key.trim().trim_start_matches('/')).to_lowercase();
    if !key.is_empty() {
        lookup.entry(key).or_insert(index);
    }
}

fn strip_note_extension(value: &str) -> String {
    value
        .trim_end_matches(".markdown")
        .trim_end_matches(".md")
        .to_string()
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
            dir.path().join("A.md"),
            "# Alpha\n\nSee [[B|bee]] and [[Missing]].\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("B.md"),
            "---\naliases: [Beta, Bee]\n---\n# Bravo\n\nBack to [[A]].\n",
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
    fn resolves_links_and_backlinks() {
        let (dir, vault) = vault();
        let links = get_links(
            &vault,
            &GetLinksArgs {
                path: "A.md".into(),
                include_unresolved: Some(true),
                vault: None,
            },
        )
        .unwrap();
        assert_eq!(links["links"][0]["resolved"], "B.md");
        assert!(links["links"][1]["resolved"].is_null());

        let backlinks = get_backlinks(
            &vault,
            &GetBacklinksArgs {
                path: "B".into(),
                vault: None,
            },
        )
        .unwrap();
        assert_eq!(backlinks["backlinks"][0]["source"], "A.md");

        let unresolved = list_unresolved_links(
            &vault,
            &ListUnresolvedLinksArgs {
                folder: None,
                limit: None,
                vault: None,
            },
        )
        .unwrap();
        assert_eq!(unresolved["links"][0]["target"], "Missing");

        fs::write(dir.path().join("C.md"), "# Orphan\n").unwrap();
        let vault = Vault::open(&VaultSettings {
            alias: "test".into(),
            path: dir.path().to_path_buf(),
            ..Default::default()
        })
        .unwrap();
        let orphans = list_orphan_notes(
            &vault,
            &ListOrphanNotesArgs {
                folder: None,
                limit: None,
                vault: None,
            },
        )
        .unwrap();
        assert!(
            orphans["notes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|note| note["path"] == "C.md")
        );
    }

    #[test]
    fn builds_graph_and_open_uri() {
        let (_dir, vault) = vault();
        let graph = get_graph(
            &vault,
            &GetGraphArgs {
                note: Some("A.md".into()),
                depth: Some(1),
                limit: None,
                vault: None,
            },
        )
        .unwrap();
        assert_eq!(graph["node_count"], 2);
        assert_eq!(graph["edge_count"], 1);

        let open = open_note(
            &vault,
            &OpenNoteArgs {
                path: "A.md".into(),
                vault: None,
            },
        )
        .unwrap();
        assert!(
            open["uri"]
                .as_str()
                .unwrap()
                .starts_with("obsidian://open?vault=test&file=A")
        );
    }
}
