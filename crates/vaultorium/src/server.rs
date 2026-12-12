use std::sync::Arc;

use rmcp::{
    ErrorData as McpError, ServerHandler,
    handler::server::wrapper::Parameters,
    model::{Implementation, ServerCapabilities, ServerConfig as McpServerConfig},
    tool, tool_handler, tool_router,
};
use serde::Serialize;
use serde_json::json;
use vaultorium_types::{
    AppendDailyNoteArgs, AppendNoteArgs, CreateFolderArgs, CreateNoteArgs, DailyNoteArgs,
    DeleteAttachmentArgs, DeleteNoteArgs, EmptyArgs, FrontmatterArgs, GetBacklinksArgs,
    GetGraphArgs, GetLinksArgs, ListAttachmentsArgs, ListFoldersArgs, ListNotesArgs,
    ListOrphanNotesArgs, ListPropertiesArgs, ListRecentNotesArgs, ListTagsArgs, ListTasksArgs,
    ListTrashArgs, ListUnresolvedLinksArgs, MemoryBatchRetainArgs, MemoryCheckpointArgs,
    MemoryCompareArgs, MemoryConsolidateArgs, MemoryContextArgs, MemoryContextCompareArgs,
    MemoryContextContinueArgs, MemoryContextExpandArgs, MemoryContextPlanArgs,
    MemoryContradictionsArgs, MemoryCorrectArgs, MemoryDiagnosticsArgs, MemoryEntityArgs,
    MemoryEvidenceArgs, MemoryEvolutionArgs, MemoryExplainArgs, MemoryForgetArgs,
    MemoryGraphExploreArgs, MemoryGraphNeighborsArgs, MemoryGraphPathArgs, MemoryImpactArgs,
    MemoryInspectArgs, MemoryIntegrityCheckArgs, MemoryMaintenanceArgs, MemoryRebuildArgs,
    MemoryRecallArgs, MemoryRelationsArgs, MemoryRetainArgs, MemoryRetentionArgs, MemoryScopesArgs,
    MemorySearchArgs, MemorySessionCloseArgs, MemorySessionOpenArgs, MemorySessionResumeArgs,
    MemorySnapshotExportArgs, MemorySnapshotImportArgs, MemorySourceIngestArgs,
    MemorySourceInspectArgs, MemoryStatusArgs, MemoryTimelineArgs, MemoryTraceArgs,
    MemoryValidateArgs, MemoryVerifyEvidenceArgs, MoveNoteArgs, NotesByTagArgs, OpenNoteArgs,
    OutlineArgs, ReadAttachmentArgs, ReadNoteArgs, ReindexArgs, RestoreTrashArgs, SearchNotesArgs,
    SemanticSearchArgs, SetFrontmatterArgs, SetTaskStatusArgs, UpdateNoteArgs, VaultArgs,
    WriteAttachmentArgs, ops,
};

use crate::state::AppState;

#[derive(Clone)]
pub struct VaultoriumServer {
    state: Arc<AppState>,
}

impl VaultoriumServer {
    pub fn new(state: Arc<AppState>) -> Self {
        Self { state }
    }

    async fn call<T: Serialize>(&self, op: &str, args: T) -> Result<String, McpError> {
        let value = serde_json::to_value(args).map_err(|error| {
            McpError::internal_error(
                "Could not serialize tool arguments",
                Some(json!({ "error": error.to_string() })),
            )
        })?;
        self.state.dispatch(op, value).await
    }
}

#[tool_router]
impl VaultoriumServer {
    #[tool(
        name = "list_vaults",
        description = "List the configured Obsidian vaults. Every other tool accepts an optional vault alias; omit it when only one vault is configured."
    )]
    async fn list_vaults(&self, Parameters(_): Parameters<EmptyArgs>) -> Result<String, McpError> {
        let vaults = self
            .state
            .settings
            .vaults
            .iter()
            .map(|vault| {
                json!({
                    "alias": vault.alias,
                    "name": vault.display_name(),
                    "read_only": vault.read_only,
                    "extensions": vault.extensions,
                })
            })
            .collect::<Vec<_>>();
        serde_json::to_string(&json!({ "vaults": vaults })).map_err(|error| {
            McpError::internal_error(
                "Could not serialize vault list",
                Some(json!({ "error": error.to_string() })),
            )
        })
    }

    #[tool(
        name = "get_vault_info",
        description = "Return metadata for one vault: alias, display name, read-only flag, note/folder counts, and total bytes."
    )]
    async fn get_vault_info(
        &self,
        Parameters(args): Parameters<VaultArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::GET_VAULT_INFO, args).await
    }

    #[tool(
        name = "list_notes",
        description = "List notes in a vault with optional folder/glob filters. Returns a cursor for pagination."
    )]
    async fn list_notes(
        &self,
        Parameters(args): Parameters<ListNotesArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::LIST_NOTES, args).await
    }

    #[tool(
        name = "list_folders",
        description = "List folders inside a vault, optionally under a vault-relative folder."
    )]
    async fn list_folders(
        &self,
        Parameters(args): Parameters<ListFoldersArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::LIST_FOLDERS, args).await
    }

    #[tool(
        name = "create_folder",
        description = "Create a folder inside a vault. Parent folders are created as needed."
    )]
    async fn create_folder(
        &self,
        Parameters(args): Parameters<CreateFolderArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::CREATE_FOLDER, args).await
    }

    #[tool(
        name = "read_note",
        description = "Read one Obsidian note, including parsed YAML frontmatter, tags, headings, links, and metadata. Content is bounded by max_bytes."
    )]
    async fn read_note(
        &self,
        Parameters(args): Parameters<ReadNoteArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::READ_NOTE, args).await
    }

    #[tool(
        name = "create_note",
        description = "Create a note atomically. Optional frontmatter (JSON object) is rendered as YAML. Refuses to overwrite unless overwrite=true."
    )]
    async fn create_note(
        &self,
        Parameters(args): Parameters<CreateNoteArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::CREATE_NOTE, args).await
    }

    #[tool(
        name = "update_note",
        description = "Replace a note's content atomically. Optional frontmatter is merged. expected_hash enables optimistic concurrency."
    )]
    async fn update_note(
        &self,
        Parameters(args): Parameters<UpdateNoteArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::UPDATE_NOTE, args).await
    }

    #[tool(
        name = "append_note",
        description = "Append text to a note atomically, optionally ensuring a separating newline."
    )]
    async fn append_note(
        &self,
        Parameters(args): Parameters<AppendNoteArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::APPEND_NOTE, args).await
    }

    #[tool(
        name = "delete_note",
        description = "Move a note to the vault's .trash folder with a timestamp. No permanent delete is exposed."
    )]
    async fn delete_note(
        &self,
        Parameters(args): Parameters<DeleteNoteArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::DELETE_NOTE, args).await
    }

    #[tool(
        name = "move_note",
        description = "Move or rename a note. Optionally rewrite wikilinks that resolve to the old path."
    )]
    async fn move_note(
        &self,
        Parameters(args): Parameters<MoveNoteArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MOVE_NOTE, args).await
    }

    #[tool(
        name = "search_notes",
        description = "Fast lexical search with Obsidian-style filters: plain terms, quoted phrases, tag:foo, path:foo, file:foo, and -exclusions."
    )]
    async fn search_notes(
        &self,
        Parameters(args): Parameters<SearchNotesArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::SEARCH_NOTES, args).await
    }

    #[tool(
        name = "semantic_search",
        description = "Semantic search over a vault using Model2Vec embeddings and a disk index. The model runs only inside the short-lived worker."
    )]
    async fn semantic_search(
        &self,
        Parameters(args): Parameters<SemanticSearchArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::SEMANTIC_SEARCH, args).await
    }

    #[tool(
        name = "get_links",
        description = "List outgoing wikilinks and Markdown links from a note, optionally including unresolved targets."
    )]
    async fn get_links(
        &self,
        Parameters(args): Parameters<GetLinksArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::GET_LINKS, args).await
    }

    #[tool(
        name = "get_backlinks",
        description = "List notes that link to the given note."
    )]
    async fn get_backlinks(
        &self,
        Parameters(args): Parameters<GetBacklinksArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::GET_BACKLINKS, args).await
    }

    #[tool(
        name = "get_graph",
        description = "Return the vault link graph, or a note's neighborhood up to a given depth."
    )]
    async fn get_graph(
        &self,
        Parameters(args): Parameters<GetGraphArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::GET_GRAPH, args).await
    }

    #[tool(
        name = "list_tags",
        description = "List tags in a vault with note counts, optionally filtered by minimum count."
    )]
    async fn list_tags(
        &self,
        Parameters(args): Parameters<ListTagsArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::LIST_TAGS, args).await
    }

    #[tool(
        name = "notes_by_tag",
        description = "List notes carrying a specific tag."
    )]
    async fn notes_by_tag(
        &self,
        Parameters(args): Parameters<NotesByTagArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::NOTES_BY_TAG, args).await
    }

    #[tool(
        name = "get_frontmatter",
        description = "Read a note's YAML frontmatter as JSON."
    )]
    async fn get_frontmatter(
        &self,
        Parameters(args): Parameters<FrontmatterArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::GET_FRONTMATTER, args).await
    }

    #[tool(
        name = "set_frontmatter",
        description = "Merge or replace a note's YAML frontmatter. Content outside the frontmatter block is preserved."
    )]
    async fn set_frontmatter(
        &self,
        Parameters(args): Parameters<SetFrontmatterArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::SET_FRONTMATTER, args).await
    }

    #[tool(
        name = "get_daily_note",
        description = "Read the daily note for a date, using the vault's .obsidian/daily-notes.json settings. Can create it if missing."
    )]
    async fn get_daily_note(
        &self,
        Parameters(args): Parameters<DailyNoteArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::GET_DAILY_NOTE, args).await
    }

    #[tool(
        name = "append_daily_note",
        description = "Append text to the daily note for a date, creating the note if needed."
    )]
    async fn append_daily_note(
        &self,
        Parameters(args): Parameters<AppendDailyNoteArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::APPEND_DAILY_NOTE, args).await
    }

    #[tool(
        name = "list_attachments",
        description = "List non-note files in a vault with sizes and vault-relative paths."
    )]
    async fn list_attachments(
        &self,
        Parameters(args): Parameters<ListAttachmentsArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::LIST_ATTACHMENTS, args).await
    }

    #[tool(
        name = "read_attachment",
        description = "Read a small attachment as UTF-8 text, or as base64 for binary files. max_bytes defaults to 1 MiB."
    )]
    async fn read_attachment(
        &self,
        Parameters(args): Parameters<ReadAttachmentArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::READ_ATTACHMENT, args).await
    }

    #[tool(
        name = "open_note",
        description = "Return an obsidian://open URI for a note so a human can open it in the Obsidian app."
    )]
    async fn open_note(
        &self,
        Parameters(args): Parameters<OpenNoteArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::OPEN_NOTE, args).await
    }

    #[tool(
        name = "reindex",
        description = "Build or rebuild the semantic index for a vault. May take longer than a normal tool call."
    )]
    async fn reindex(&self, Parameters(args): Parameters<ReindexArgs>) -> Result<String, McpError> {
        self.call(ops::REINDEX, args).await
    }

    #[tool(
        name = "list_recent_notes",
        description = "List recently modified notes, newest first. Supports a folder filter and a bounded limit."
    )]
    async fn list_recent_notes(
        &self,
        Parameters(args): Parameters<ListRecentNotesArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::LIST_RECENT_NOTES, args).await
    }

    #[tool(
        name = "get_outline",
        description = "Return a note's headings, tags, word count, and hash without returning the full body."
    )]
    async fn get_outline(
        &self,
        Parameters(args): Parameters<OutlineArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::GET_OUTLINE, args).await
    }

    #[tool(
        name = "list_tasks",
        description = "List Markdown task checkboxes across a vault. Filter by open, done, or all."
    )]
    async fn list_tasks(
        &self,
        Parameters(args): Parameters<ListTasksArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::LIST_TASKS, args).await
    }

    #[tool(
        name = "set_task_status",
        description = "Set a Markdown task checkbox at a one-based line number. Use expected_hash to detect concurrent edits."
    )]
    async fn set_task_status(
        &self,
        Parameters(args): Parameters<SetTaskStatusArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::SET_TASK_STATUS, args).await
    }

    #[tool(
        name = "list_unresolved_links",
        description = "List wikilinks and Markdown links whose target does not resolve to a note."
    )]
    async fn list_unresolved_links(
        &self,
        Parameters(args): Parameters<ListUnresolvedLinksArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::LIST_UNRESOLVED_LINKS, args).await
    }

    #[tool(
        name = "list_trash",
        description = "List files currently held in the vault's .trash folder."
    )]
    async fn list_trash(
        &self,
        Parameters(args): Parameters<ListTrashArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::LIST_TRASH, args).await
    }

    #[tool(
        name = "restore_trash",
        description = "Restore a file from .trash to a vault-relative path. Refuses to overwrite unless overwrite=true."
    )]
    async fn restore_trash(
        &self,
        Parameters(args): Parameters<RestoreTrashArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::RESTORE_TRASH, args).await
    }

    #[tool(
        name = "list_properties",
        description = "List frontmatter property keys and how many notes use each key."
    )]
    async fn list_properties(
        &self,
        Parameters(args): Parameters<ListPropertiesArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::LIST_PROPERTIES, args).await
    }

    #[tool(
        name = "list_orphan_notes",
        description = "List notes with no resolved incoming or outgoing links."
    )]
    async fn list_orphan_notes(
        &self,
        Parameters(args): Parameters<ListOrphanNotesArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::LIST_ORPHAN_NOTES, args).await
    }

    #[tool(
        name = "write_attachment",
        description = "Write a base64-encoded attachment into a vault path. Maximum decoded size is 8 MiB; images, audio and video are stored byte-for-byte."
    )]
    async fn write_attachment(
        &self,
        Parameters(args): Parameters<WriteAttachmentArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::WRITE_ATTACHMENT, args).await
    }

    #[tool(
        name = "delete_attachment",
        description = "Move a non-note vault file into .trash with a timestamp."
    )]
    async fn delete_attachment(
        &self,
        Parameters(args): Parameters<DeleteAttachmentArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::DELETE_ATTACHMENT, args).await
    }

    #[tool(
        name = "memory_search",
        description = "Search evidence-grounded claims. Supports valid-time (as_of) and knowledge-time (as_of_knowledge) filters, status active/history/all, entity and predicate filters, and explain traces."
    )]
    async fn memory_search(
        &self,
        Parameters(args): Parameters<MemorySearchArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_SEARCH, args).await
    }

    #[tool(
        name = "memory_recall",
        description = "Return a compact, citation-bearing set of claims for a query. Use before answering from memory."
    )]
    async fn memory_recall(
        &self,
        Parameters(args): Parameters<MemoryRecallArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_RECALL, args).await
    }

    #[tool(
        name = "memory_retain",
        description = "Store an explicit claim as a Markdown memory note and index it. Use for facts, decisions, preferences, or agent observations that should persist."
    )]
    async fn memory_retain(
        &self,
        Parameters(args): Parameters<MemoryRetainArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_RETAIN, args).await
    }

    #[tool(
        name = "memory_correct",
        description = "Correct a claim with a newer, higher-authority assertion. The old assertion is superseded, never deleted."
    )]
    async fn memory_correct(
        &self,
        Parameters(args): Parameters<MemoryCorrectArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_CORRECT, args).await
    }

    #[tool(
        name = "memory_forget",
        description = "Retract a claim, assertion, or document. History remains queryable; active retrieval stops returning it."
    )]
    async fn memory_forget(
        &self,
        Parameters(args): Parameters<MemoryForgetArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_FORGET, args).await
    }

    #[tool(
        name = "memory_evolution",
        description = "Show how knowledge about a topic or entity changed over time, with evidence and supersession state."
    )]
    async fn memory_evolution(
        &self,
        Parameters(args): Parameters<MemoryEvolutionArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_EVOLUTION, args).await
    }

    #[tool(
        name = "memory_timeline",
        description = "List assertions in a time window, ordered by valid time with knowledge-time and evidence."
    )]
    async fn memory_timeline(
        &self,
        Parameters(args): Parameters<MemoryTimelineArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_TIMELINE, args).await
    }

    #[tool(
        name = "memory_entity",
        description = "Resolve an entity by name or alias and return its claims and aliases."
    )]
    async fn memory_entity(
        &self,
        Parameters(args): Parameters<MemoryEntityArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_ENTITY, args).await
    }

    #[tool(
        name = "memory_relations",
        description = "Traverse entity relationships derived from active claims, bounded by depth and edge count."
    )]
    async fn memory_relations(
        &self,
        Parameters(args): Parameters<MemoryRelationsArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_RELATIONS, args).await
    }

    #[tool(
        name = "memory_evidence",
        description = "Return every assertion and source citation for a claim, including superseded history."
    )]
    async fn memory_evidence(
        &self,
        Parameters(args): Parameters<MemoryEvidenceArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_EVIDENCE, args).await
    }

    #[tool(
        name = "memory_contradictions",
        description = "List contradictions with scoped predicate semantics and resolution state. Use status open, uncertain, resolved, or all."
    )]
    async fn memory_contradictions(
        &self,
        Parameters(args): Parameters<MemoryContradictionsArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_CONTRADICTIONS, args).await
    }

    #[tool(
        name = "memory_consolidate",
        description = "Recompute contradictions and the summary hierarchy. Set dry_run to inspect counts without changing anything."
    )]
    async fn memory_consolidate(
        &self,
        Parameters(args): Parameters<MemoryConsolidateArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_CONSOLIDATE, args).await
    }

    #[tool(
        name = "memory_context",
        description = "Assemble a citation-bearing context within a token budget. Never exceeds the budget under the documented estimator; reports omissions."
    )]
    async fn memory_context(
        &self,
        Parameters(args): Parameters<MemoryContextArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_CONTEXT, args).await
    }

    #[tool(
        name = "memory_status",
        description = "Report index health: counts, stale evidence and summaries, contradictions, database size, and the logical state hash. Revalidates source hashes."
    )]
    async fn memory_status(
        &self,
        Parameters(args): Parameters<MemoryStatusArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_STATUS, args).await
    }

    #[tool(
        name = "memory_rebuild",
        description = "Rescan the vault. Use force for a full rebuild from Markdown; prune removes sources that no longer exist."
    )]
    async fn memory_rebuild(
        &self,
        Parameters(args): Parameters<MemoryRebuildArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_REBUILD, args).await
    }

    #[tool(
        name = "memory_explain",
        description = "Explain retrieval: intent, strategy, candidates, ranking signals, temporal and status exclusions, and the final selection."
    )]
    async fn memory_explain(
        &self,
        params: Parameters<MemoryExplainArgs>,
    ) -> Result<String, McpError> {
        let Parameters(args) = params;
        self.call(ops::MEMORY_EXPLAIN, args).await
    }

    #[tool(
        name = "memory_inspect",
        description = "Return one claim's full dossier: assertions, contradictions, revisions, dependent summaries, and recent events."
    )]
    async fn memory_inspect(
        &self,
        Parameters(args): Parameters<MemoryInspectArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_INSPECT, args).await
    }

    #[tool(
        name = "memory_compare",
        description = "Compare two claims on identity, temporal overlap, functional-predicate conflict, and recorded contradiction state."
    )]
    async fn memory_compare(
        &self,
        Parameters(args): Parameters<MemoryCompareArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_COMPARE, args).await
    }

    #[tool(
        name = "memory_validate",
        description = "Check whether claims still have active assertions, valid evidence, fresh summaries, and no open contradictions."
    )]
    async fn memory_validate(
        &self,
        Parameters(args): Parameters<MemoryValidateArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_VALIDATE, args).await
    }

    #[tool(
        name = "memory_batch_retain",
        description = "Store up to 100 claims in one validated, single-ingest batch. Nothing is written when any item is invalid."
    )]
    async fn memory_batch_retain(
        &self,
        Parameters(args): Parameters<MemoryBatchRetainArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_BATCH_RETAIN, args).await
    }

    #[tool(
        name = "memory_graph_neighbors",
        description = "List the direct relationships of an entity in either direction, with the claim and evidence behind each edge."
    )]
    async fn memory_graph_neighbors(
        &self,
        Parameters(args): Parameters<MemoryGraphNeighborsArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_GRAPH_NEIGHBORS, args).await
    }

    #[tool(
        name = "memory_graph_path",
        description = "Find a bounded shortest path between two entities through active, evidence-backed relationships."
    )]
    async fn memory_graph_path(
        &self,
        Parameters(args): Parameters<MemoryGraphPathArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_GRAPH_PATH, args).await
    }

    #[tool(
        name = "memory_graph_explore",
        description = "Explore a bounded subgraph around an entity, returning nodes by distance and the edges between them."
    )]
    async fn memory_graph_explore(
        &self,
        Parameters(args): Parameters<MemoryGraphExploreArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_GRAPH_EXPLORE, args).await
    }

    #[tool(
        name = "memory_impact",
        description = "List the knowledge that depends on a claim, entity, or document: contradictions, revisions, summaries, and related claims."
    )]
    async fn memory_impact(
        &self,
        Parameters(args): Parameters<MemoryImpactArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_IMPACT, args).await
    }

    #[tool(
        name = "memory_verify_evidence",
        description = "Revalidate source hashes, then report per evidence record whether the excerpt is still present, the citation lines still match, and the source hash is unchanged."
    )]
    async fn memory_verify_evidence(
        &self,
        Parameters(args): Parameters<MemoryVerifyEvidenceArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_VERIFY_EVIDENCE, args).await
    }

    #[tool(
        name = "memory_trace",
        description = "Trace knowledge: from a summary down through its children and claims to the evidence, or from a claim out to its evidence and the summaries that depend on it."
    )]
    async fn memory_trace(
        &self,
        Parameters(args): Parameters<MemoryTraceArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_TRACE, args).await
    }

    #[tool(
        name = "memory_source_inspect",
        description = "Inspect one indexed source document: identity, hash, revision history, path history, assertion and evidence counts, and recent events."
    )]
    async fn memory_source_inspect(
        &self,
        Parameters(args): Parameters<MemorySourceInspectArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_SOURCE_INSPECT, args).await
    }

    #[tool(
        name = "memory_source_ingest",
        description = "Index or re-index one vault file by path and report what changed. Rejects absolute paths, parent traversal, and paths that escape the vault root."
    )]
    async fn memory_source_ingest(
        &self,
        Parameters(args): Parameters<MemorySourceIngestArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_SOURCE_INGEST, args).await
    }

    #[tool(
        name = "memory_context_plan",
        description = "Plan context for a query under a token budget: selected items with token costs, omissions with reasons, expansion suggestions, and a continuation cursor."
    )]
    async fn memory_context_plan(
        &self,
        Parameters(args): Parameters<MemoryContextPlanArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_CONTEXT_PLAN, args).await
    }

    #[tool(
        name = "memory_context_expand",
        description = "Expand a summary node into its children, claims, and evidence, or a claim into its evidence, within a token budget."
    )]
    async fn memory_context_expand(
        &self,
        Parameters(args): Parameters<MemoryContextExpandArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_CONTEXT_EXPAND, args).await
    }

    #[tool(
        name = "memory_context_continue",
        description = "Continue a context plan from its cursor. Reports whether the cursor is stale relative to the current index."
    )]
    async fn memory_context_continue(
        &self,
        Parameters(args): Parameters<MemoryContextContinueArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_CONTEXT_CONTINUE, args).await
    }

    #[tool(
        name = "memory_context_compare",
        description = "Compare two context plans by shared and unique items, token use, and evidence coverage."
    )]
    async fn memory_context_compare(
        &self,
        Parameters(args): Parameters<MemoryContextCompareArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_CONTEXT_COMPARE, args).await
    }

    #[tool(
        name = "memory_session_open",
        description = "Open a work session and optionally get initial context. Nothing is retained automatically."
    )]
    async fn memory_session_open(
        &self,
        Parameters(args): Parameters<MemorySessionOpenArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_SESSION_OPEN, args).await
    }

    #[tool(
        name = "memory_checkpoint",
        description = "Write a Markdown checkpoint note for a session, optionally with new claims, and link existing claim ids to it."
    )]
    async fn memory_checkpoint(
        &self,
        Parameters(args): Parameters<MemoryCheckpointArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_CHECKPOINT, args).await
    }

    #[tool(
        name = "memory_session_resume",
        description = "Resume a session: its checkpoints, the claims they link, optional fresh context, and staleness warnings. Updates last-seen time."
    )]
    async fn memory_session_resume(
        &self,
        Parameters(args): Parameters<MemorySessionResumeArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_SESSION_RESUME, args).await
    }

    #[tool(
        name = "memory_session_close",
        description = "Close a session and propose candidate knowledge recorded during it. Retains nothing; candidates must be retained explicitly."
    )]
    async fn memory_session_close(
        &self,
        Parameters(args): Parameters<MemorySessionCloseArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_SESSION_CLOSE, args).await
    }

    #[tool(
        name = "memory_integrity_check",
        description = "Run SQLite integrity and foreign-key checks plus logical consistency checks over claims, evidence, full-text rows, summaries, sessions, and source files."
    )]
    async fn memory_integrity_check(
        &self,
        Parameters(args): Parameters<MemoryIntegrityCheckArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_INTEGRITY_CHECK, args).await
    }

    #[tool(
        name = "memory_diagnostics",
        description = "Report engine diagnostics: database and WAL size, page counts, journal mode, versions, table row counts, sessions, stale state, and the logical hash."
    )]
    async fn memory_diagnostics(
        &self,
        Parameters(args): Parameters<MemoryDiagnosticsArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_DIAGNOSTICS, args).await
    }

    #[tool(
        name = "memory_maintenance",
        description = "Run bounded maintenance: revalidate sources, prune old events, rebuild the full-text index, ANALYZE, VACUUM, and checkpoint the WAL. Supports dry runs."
    )]
    async fn memory_maintenance(
        &self,
        Parameters(args): Parameters<MemoryMaintenanceArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_MAINTENANCE, args).await
    }

    #[tool(
        name = "memory_snapshot_export",
        description = "Write a portable JSON snapshot of active claims with their provenance, under the memory store directory by default, with a payload hash."
    )]
    async fn memory_snapshot_export(
        &self,
        Parameters(args): Parameters<MemorySnapshotExportArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_SNAPSHOT_EXPORT, args).await
    }

    #[tool(
        name = "memory_snapshot_import",
        description = "Validate a snapshot (format, version, payload hash) and materialize its claims as Markdown notes so the vault stays authoritative. Supports dry runs."
    )]
    async fn memory_snapshot_import(
        &self,
        Parameters(args): Parameters<MemorySnapshotImportArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_SNAPSHOT_IMPORT, args).await
    }

    #[tool(
        name = "memory_scopes",
        description = "List the scope qualifiers carried by indexed claims, with per-scope claim counts and the unscoped total. Scopes are an advisory partition used by memory_search's scope filter."
    )]
    async fn memory_scopes(
        &self,
        Parameters(args): Parameters<MemoryScopesArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_SCOPES, args).await
    }

    #[tool(
        name = "memory_retention",
        description = "Report memory policy state: active claims whose expires_at qualifier has passed, claims expiring within a window, and superseded assertions awaiting pruning. Read-only; nothing is deleted."
    )]
    async fn memory_retention(
        &self,
        Parameters(args): Parameters<MemoryRetentionArgs>,
    ) -> Result<String, McpError> {
        self.call(ops::MEMORY_RETENTION, args).await
    }
}

#[tool_handler]
impl ServerHandler for VaultoriumServer {
    fn get_info(&self) -> McpServerConfig {
        let mut info = Implementation::new("vaultorium", env!("CARGO_PKG_VERSION"));
        info.title = Some("Vaultorium".into());
        info.description = Some("Durable AI memory in Obsidian vaults, over MCP.".into());
        info.website_url = Some("https://github.com/vancxe/vaultorium".into());

        McpServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(info)
            .with_instructions(
                "Vaultorium gives you durable memory in one or more Obsidian vaults. \
                 Start with list_vaults. Every tool accepts an optional `vault` alias; \
                 in a single-vault setup you can omit it. Writes are atomic and confined \
                 to the vault root; delete_note moves files to .trash. Use search_notes for \
                 fast lexical search and semantic_search for meaning-based retrieval. \
                 If semantic_search reports a missing or stale index, call reindex.                  Use list_recent_notes, get_outline, list_tasks, list_unresolved_links,                  list_orphan_notes, list_properties, list_trash, and restore_trash for                  higher-level vault workflows.",
            )
    }
}
