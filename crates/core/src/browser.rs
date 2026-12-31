//! List/search/semantic controller (upstream `tui/app.rs`,
//! `tui/app/{list_state,search_state,types}.rs`, the rename logic of
//! `tui/app/dialog_state.rs`, and the loader/refresh/delete semantics of
//! `tui/runtime.rs`), without any terminal dependency.
//!
//! A [`Browser`] owns the loaded conversations, the query, the filtered and
//! ranked row list, the selection, and two background workers:
//!
//! * a lexical search worker thread ("search-worker") that coalesces queued
//!   queries and answers with generation-tagged results, over the loaded
//!   corpus or a store generation's index (top page first);
//! * a lazily spawned semantic worker ([`crate::semantic_worker`]), with
//!   corpus/scope versioning, prewarming and a lexical fallback while the
//!   semantic answer is pending.
//!
//! Workers post their answers to channels; the GUI calls [`Browser::poll`]
//! to apply them. [`BrowserOptions::waker`] is called from the worker
//! threads after each answer, so a GUI can schedule that poll instead of
//! using a timer. [`HistoryLoader`] fills a browser: from the store's
//! generations (generation mode, the GUI's main list), or else with the
//! streaming history loader (initial load and buffered refresh).
//!
//! # Corpus storage (in memory)
//!
//! Without a store (no cache directory, a tool, a test) the browser holds
//! the loaded history. Every conversation exists once, as an `Arc<Conversation>` in a
//! [`CorpusSnapshot`] shared by the browser, the lexical worker and the
//! semantic worker (its search data likewise, one `Arc` per conversation).
//! The lexical worker gets the snapshots with each query and releases them
//! before it answers, so while it is idle a rename, a remove or an append
//! edits the browser's vectors in place; otherwise an edit copies at most
//! the vectors of pointers (O(n) pointer copies). Positions by path and by
//! session id, the source mix and the rows in scope (exclusions and
//! workspace) are indexed and kept in step with the corpus, so a rename, a
//! delete, a UUID jump or a path lookup never scans
//! the corpus. The expensive part of a load or refresh (sort, dedupe by
//! canonical path, search data, that index and, for a refresh, where each
//! current row moves) runs in [`Browser::prepare_corpus`], off the UI thread
//! ([`HistoryLoader`] uses a `corpus-prepare` thread), and
//! [`Browser::install_prepared`] only swaps the prepared corpus in. Queries
//! never run synchronously on the caller's thread: a lexical query that has
//! to be re-applied (end of a load, a rename, a scope change) is sent to the
//! lexical worker while the current rows stay visible.
//!
//! # Generation mode
//!
//! With a store the rows are the cards of the store's current generation
//! (upstream 358becb): [`Browser::show_snapshot`] lists the newest
//! [`SNAPSHOT_ROWS`] cards for the first frame, a [`HistoryLoader`] then
//! installs every card with the generation's search index (opened off the
//! UI thread) and swaps in each newer generation a reconcile pass publishes,
//! keeping the query, the scope and the selected session. Cards carry no
//! text: lexical queries run on the index, and semantic search ranks the
//! cards with their semantic data, read from the generation on first use
//! and again after each swap. Deletes and renames are overlays until
//! a generation holds them (see `cards`).
//!
//! # Differences from upstream
//!
//! Behavior is kept identical to the TUI except for these documented fixes
//! (`inventory-list-mode.md` section 12 and the addendum):
//!
//! * **Workspace (D2).** The workspace scope comes from
//!   [`BrowserOptions::workspace`] (a [`WorkspaceScope`]), never from the
//!   process working directory; membership is upstream's
//!   [`crate::history::Workspace::contains`] (82b355a: the project, or a
//!   recorded cwd at or below the workspace), which compares canonical paths
//!   after Windows path normalization (W1).
//! * **Quirk 6.** A UUID query that matches nothing reports
//!   [`UuidLookup::NotFound`] through [`Browser::uuid_lookup`]. The previous
//!   rows stay visible, as upstream.
//! * **Quirk 9 / addendum C1.** Sessions re-parsed after a rename and
//!   sessions loaded from disk by a UUID jump honor
//!   [`BrowserOptions::show_last`] for their preview (upstream always used
//!   the first messages).
//! * **Quirk 14.** While loading in memory, toggling the workspace scope or
//!   the search mode (and changing the workspace or exclusions) only
//!   re-applies the scope and exclusions to the loaded rows; the query is
//!   applied when loading finishes. Upstream filtered against the
//!   not-yet-built search index and showed an empty list until loading
//!   finished.
//! * **Quirk 16.** A refresh with a non-empty query keeps the previous rows
//!   (re-mapped to the refreshed corpus by path) until the new results
//!   arrive. Upstream cleared the list until the worker answered.
//! * **Quirk 7.** Delete failures are returned as [`DeleteError`] so the
//!   GUI can show them (upstream only wrote the debug-log line, which is
//!   still written).
//! * **Quirk 8.** The semantic error text is available from
//!   [`Browser::semantic_error`].
//! * **Addendum A1/A2.** Rename and delete can target a captured path
//!   ([`Browser::rename_conversation`], [`Browser::delete_conversation`]);
//!   the delete implementation is chosen from that conversation's own
//!   source, never from the live selection.
//! * **Addendum D1.** A single opened file that cannot be read, or that the
//!   viewer would render empty, keeps the reason in
//!   [`Browser::single_file_error`]. A readable file that is only left out
//!   of the list (for example a Warmup-only session) has no row but no
//!   error: it still opens in the viewer, as upstream.
//! * **Semantic availability.** With [`BrowserOptions::semantic_available`]
//!   off the browser is always lexical and never starts the semantic worker
//!   (upstream turned semantic search off only in single-file mode, which
//!   also forced lexical mode).
//! * **Background indexing.** [`BackgroundIndexing::Always`] embeds every
//!   conversation whatever the search mode, once the list is complete (the
//!   store's reconcile pass has ended), and gives the worker and its copy of
//!   the corpus up when nothing is missing. A failure (the model could not
//!   be downloaded) is no search error: it is handed out by
//!   [`Browser::take_background_failure`], and nothing is tried again before
//!   [`Browser::retry_background_indexing`].
//! * **Failed initial load.** [`LoadEvent::LoadFailed`] leaves the browser
//!   ready, so [`HistoryLoader::start_refresh`] can retry (upstream exited).
//! * **All kinds (upstream cb990e6).** [`Browser::set_all_kinds`] also
//!   applies while loading (to the loaded rows, or the first cards of a
//!   generation); upstream's Ctrl+G was ignored until the rows were listed.
//! * **Family (upstream 3c2ffeb).** [`Browser::family_of`] gives the
//!   parent and the subagents and forks of a conversation as conversations,
//!   not rows (see `family`).
//! * **User only (upstream ae7ae39).** [`Browser::set_user_only`] also
//!   applies while loading (the query runs with it once it can run);
//!   upstream's Ctrl+V was ignored until the rows were listed. It is a no-op
//!   in single-file mode, which has no list.
//! * **Generation mode.** The cards' workspace test
//!   ([`crate::store::Snapshot::scope`]) uses the [`WorkspaceScope`] (D2,
//!   W1), not the process cwd. Every card is materialized and the index
//!   opened off the UI thread, and a swap keeps a query's rows until it
//!   answers (see `cards`). The store is used only when
//!   [`LoaderOptions::snapshot`] is on (the GUI's main list; upstream used it
//!   whenever there was a cache directory). Without it the history loads in
//!   memory, streamed in the background ([`HistoryLoader`]; upstream loaded
//!   it synchronously before the first frame).
//! * **In-memory install (upstream 358becb `show_conversations`: not
//!   adopted).** Upstream's `show_conversations`, the in-memory install of
//!   the no-cache-directory initial load and refresh, deduplicates the
//!   initial load by canonical path. The fork keeps `finish_loading` and
//!   `replace_conversations` with addendum C2 (the initial load does not
//!   deduplicate), and `load_all_conversations_streaming` and
//!   `LoaderMessage`, which upstream removed.
//!
//! The other section-12 quirks are presentation or key handling and belong
//! to the GUI (1-5, 10-12, 15); 13 (Windows worktree names) is fixed in
//! [`crate::history::path`]; 17 (every new result set selects the first row)
//! is intended and kept.
//!
//! Single-file mode (upstream: a `FILE` argument) has no list, no semantic
//! search, and no delete.

use crate::display_format::{HighlightQuery, RowHeaderInput, RowPreviewInput};
use crate::env::{HistoryEnv, WorkspaceScope};
use crate::history::{Conversation, format_short_name_from_path, process_conversation_file_in};
use crate::search::{self, LexicalEvidence, SearchableConversation};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc;

mod cards;
mod corpus;
mod family;
mod index;
mod list_preview;
mod list_state;
mod loader;
mod mutations;
mod search_state;
mod types;

pub use crate::semantic_worker::{IndexingHold, SemanticEmbedderFactory, SemanticIndexing, Waker};
pub use corpus::{CorpusSnapshot, PreparedCorpus, PreparedSession};
pub use family::{
    NO_CHILDREN_STATUS, NO_PARENT_STATUS, PARENT_GONE_STATUS, PARENT_NOT_FOUND_STATUS, ViewFamily,
};
pub use list_preview::ListHit;
pub use loader::{
    DEFAULT_DRAIN_BUDGET, HistoryLoader, LoadEvent, LoaderOptions, LoaderPoll, REFRESHING_STATUS,
    RefreshPolicy,
};
pub use search_state::SemanticWorkerExit;
pub use types::{
    BackgroundIndexing, DeleteError, DeletedSession, EscapeOutcome, IndexNotice, ListSearchMode,
    ListSortOrder, RENAMED_STATUS, Readiness, ReconcileState, RenameError, SemanticProgress,
    SemanticResultMetadata, UuidLookup, query_has_literals,
};

use corpus::{CorpusEdits, SearchSnapshot};
use index::{CorpusIndex, ScopeSettings};
use search_state::{
    IndexScope, SearchCommand, SearchResponse, SemanticCorpus, SemanticSearchState,
    spawn_search_worker,
};

/// Cards materialized for the first frame. Bounded so the first frame costs
/// the same whatever the corpus size; the full list follows once the
/// generation is open.
pub const SNAPSHOT_ROWS: usize = 500;

/// Construction options of a [`Browser`].
#[derive(Clone)]
pub struct BrowserOptions {
    /// Environment: Claude projects root (UUID lookup, delete), semantic
    /// cache and model directories, debug log.
    pub env: Arc<HistoryEnv>,
    /// Row preview from the last messages (`true`, upstream default) or the
    /// first ones. Must match the loader's setting; used when core itself
    /// re-parses a session (rename, UUID jump).
    pub show_last: bool,
    /// Initial search mode (`[search].mode` / `[tui].semantic_search`).
    pub default_mode: ListSearchMode,
    /// Initial order of the rows ([`Browser::set_sort_order`]).
    pub sort_order: ListSortOrder,
    /// Project names hidden from the list (`[tui].exclude_projects`).
    pub exclude_projects: Vec<String>,
    /// Working-directory prefixes hidden from the list (`[tui].exclude_paths`,
    /// upstream 982aea9): literal prefixes (case-insensitive on
    /// Windows, upstream 59417d1) of a conversation's recorded cwd; empty entries are ignored.
    pub exclude_paths: Vec<String>,
    /// The workspace for the "project" scope. [`BrowserOptions::new`] takes
    /// it from [`HistoryEnv::workspace`] (a workspace that is not an
    /// absolute path is left out there; validate it with
    /// [`WorkspaceScope::new`] to report the error).
    pub workspace: Option<WorkspaceScope>,
    /// Start with the workspace scope on (upstream `--local`).
    pub workspace_filter: bool,
    /// Start listing automated (Codex exec) and child (subagent)
    /// conversations, which are hidden by default (upstream `--all-kinds`,
    /// `TuiSearchOptions::all_kinds`). Ignored in single-file mode.
    pub all_kinds: bool,
    /// Whether semantic search can be used (forced off in single-file mode).
    /// When false the browser starts in lexical mode whatever
    /// [`BrowserOptions::default_mode`] says, and never starts the semantic
    /// worker (so fastembed is never loaded or downloaded).
    pub semantic_available: bool,
    /// Called from worker threads after they post a result.
    pub waker: Option<Waker>,
    /// Embedder for the semantic worker; `None` loads fastembed from
    /// [`HistoryEnv::semantic_model_dir`].
    pub embedder_factory: Option<SemanticEmbedderFactory>,
    /// Embedding ahead of searches ([`Browser::set_background_indexing`]).
    pub background_indexing: BackgroundIndexing,
    /// While it returns true, background indexing leaves the model to
    /// others ([`crate::semantic_worker::SemanticWorkerConfig::hold_indexing`]).
    pub hold_indexing: Option<IndexingHold>,
}

impl BrowserOptions {
    /// Defaults: last-message previews, lexical mode, no exclusions, the
    /// env's workspace (scope off), semantic search available.
    pub fn new(env: Arc<HistoryEnv>) -> Self {
        let workspace = env.workspace().ok().flatten();
        Self {
            env,
            show_last: true,
            default_mode: ListSearchMode::Lexical,
            sort_order: ListSortOrder::Relevance,
            exclude_projects: Vec::new(),
            exclude_paths: Vec::new(),
            workspace,
            workspace_filter: false,
            all_kinds: false,
            semantic_available: true,
            waker: None,
            embedder_factory: None,
            background_indexing: BackgroundIndexing::default(),
            hold_indexing: None,
        }
    }

    pub fn with_show_last(mut self, show_last: bool) -> Self {
        self.show_last = show_last;
        self
    }

    pub fn with_default_mode(mut self, mode: ListSearchMode) -> Self {
        self.default_mode = mode;
        self
    }

    pub fn with_sort_order(mut self, order: ListSortOrder) -> Self {
        self.sort_order = order;
        self
    }

    pub fn with_exclude_projects(mut self, projects: Vec<String>) -> Self {
        self.exclude_projects = projects;
        self
    }

    pub fn with_exclude_paths(mut self, prefixes: Vec<String>) -> Self {
        self.exclude_paths = prefixes;
        self
    }

    pub fn with_workspace(mut self, workspace: Option<WorkspaceScope>) -> Self {
        self.workspace = workspace;
        self
    }

    pub fn with_workspace_filter(mut self, enabled: bool) -> Self {
        self.workspace_filter = enabled;
        self
    }

    pub fn with_all_kinds(mut self, all_kinds: bool) -> Self {
        self.all_kinds = all_kinds;
        self
    }

    pub fn with_semantic_available(mut self, available: bool) -> Self {
        self.semantic_available = available;
        self
    }

    pub fn with_waker(mut self, waker: Waker) -> Self {
        self.waker = Some(waker);
        self
    }

    pub fn with_embedder_factory(mut self, factory: SemanticEmbedderFactory) -> Self {
        self.embedder_factory = Some(factory);
        self
    }

    pub fn with_background_indexing(mut self, indexing: BackgroundIndexing) -> Self {
        self.background_indexing = indexing;
        self
    }

    pub fn with_indexing_hold(mut self, hold: IndexingHold) -> Self {
        self.hold_indexing = Some(hold);
        self
    }
}

impl std::fmt::Debug for BrowserOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserOptions")
            .field("env", &self.env)
            .field("show_last", &self.show_last)
            .field("default_mode", &self.default_mode)
            .field("sort_order", &self.sort_order)
            .field("exclude_projects", &self.exclude_projects)
            .field("exclude_paths", &self.exclude_paths)
            .field("workspace", &self.workspace)
            .field("workspace_filter", &self.workspace_filter)
            .field("all_kinds", &self.all_kinds)
            .field("semantic_available", &self.semantic_available)
            .field("waker", &self.waker.is_some())
            .field("embedder_factory", &self.embedder_factory.is_some())
            .field("background_indexing", &self.background_indexing)
            .field("hold_indexing", &self.hold_indexing.is_some())
            .finish()
    }
}

/// The conversation list controller. See the module documentation.
pub struct Browser {
    env: Arc<HistoryEnv>,
    show_last: bool,
    waker: Option<Waker>,
    embedder_factory: Option<SemanticEmbedderFactory>,
    hold_indexing: Option<IndexingHold>,
    /// Rows of the list. In generation mode (`snapshot` set) the cards
    /// materialized so far, without text; otherwise every loaded
    /// conversation, shared with the lexical and semantic workers
    conversations: CorpusSnapshot,
    /// Precomputed search data, parallel to `conversations` once built
    /// (empty while loading and in single-file mode); shared with the
    /// lexical worker
    searchable: SearchSnapshot,
    /// Positions by path and session id, source counts and the rows in
    /// scope, kept in step with `conversations` (CCR-1, CCR-2)
    index: CorpusIndex,
    /// Version of the corpus as seen by the semantic worker
    semantic_corpus_version: u64,
    /// Version of the semantic scope snapshot
    semantic_scope_version: u64,
    /// Last corpus version sent to the semantic worker
    semantic_sent_corpus_version: u64,
    /// Last scope signature sent to the semantic worker
    semantic_sent_scope_signature: Option<(u64, Arc<Vec<usize>>)>,
    /// Indices into conversations, sorted by current score
    filtered: Vec<usize>,
    /// Currently selected index into filtered (None if no results)
    selected: Option<usize>,
    /// Session path to restore after replacing and re-filtering the corpus
    selection_anchor: Option<PathBuf>,
    /// Current search query
    query: String,
    /// Which parts of the list are usable
    readiness: Readiness,
    /// Progress of the reconcile pass shown as indexing (upstream 04c714b)
    indexing: Option<crate::store::progress::Indexing>,
    /// What the last pass shown as indexing, or a failed one, left for the
    /// status line, until the GUI takes it (upstream: the status message)
    index_notice: Option<IndexNotice>,
    /// Generation whose cards are the rows, in generation mode
    snapshot: Option<crate::store::Snapshot>,
    /// Generation index lexical queries run against, when there is one
    search_index: Option<Arc<crate::store::SearchIndex>>,
    /// The index and the docs a query may return, sent with each lexical
    /// query while `search_index` is set
    index_scope: Option<IndexScope>,
    /// Row of each card of the snapshot, once materialized, while only the
    /// first cards are shown
    doc_rows: Vec<Option<usize>>,
    /// Generation mode's cards, overlays and reconcile request
    cards: cards::CardRows,
    /// Cards with their semantic data for semantic search in generation
    /// mode, read on first use
    semantic_corpus: SemanticCorpus,
    /// Batches of the in-memory loader are being appended
    streaming: bool,
    /// Whether the browser shows a single opened file (no list)
    single_file_mode: bool,
    /// Why the single opened file could not be parsed, if it could not
    single_file_error: Option<String>,
    /// Whether the workspace scope is active
    workspace_filter: bool,
    /// Whether automated and child conversations are listed
    all_kinds: bool,
    /// Whether lexical search matches only the text the person typed
    user_only: bool,
    /// The workspace for the scope filter (upstream: the process cwd)
    workspace: Option<WorkspaceScope>,
    /// Exact project names hidden from list-mode display
    excluded_projects: HashSet<String>,
    /// Working-directory prefixes hidden from list-mode display
    excluded_paths: Vec<String>,
    /// Channel to send commands to the background search worker
    search_tx: mpsc::Sender<SearchCommand>,
    /// Channel to receive results from the background search worker
    search_rx: mpsc::Receiver<SearchResponse>,
    /// Monotonic generation counter for search requests
    search_generation: u64,
    /// Whether a search is currently in-flight on the worker thread
    search_in_flight: bool,
    /// Whether `filtered` is the first page of an index search still being
    /// completed
    search_page_shown: bool,
    /// The lexical search in flight re-ranks the rows after a sort change
    /// back to Relevance: its answer keeps the session selected then, also
    /// one the user moved to meanwhile
    rerank_pending: bool,
    /// Current list search mode
    list_search_mode: ListSearchMode,
    /// Order of the rows chosen by the user (applied in lexical mode)
    sort_order: ListSortOrder,
    /// Semantic search state
    semantic_search: SemanticSearchState,
    /// Cached lexical evidence produced outside the render path
    lexical_evidence: HashMap<usize, LexicalEvidence>,
    /// Outcome of the last UUID query
    uuid_lookup: Option<UuidLookup>,
    /// Rows deleted or renamed while a [`HistoryLoader`] loads; replayed on
    /// the corpus it installs
    corpus_edits: CorpusEdits,
    /// Helper threads joined when the browser is dropped
    helpers: HelperThreads,
}

/// Helper threads of a browser that may outlive the call that started them
/// (`row-evidence`, a `semantic-corpus` job given up): they read the store's
/// mapped files, so the browser joins them when it
/// is dropped and none outlives it (in a test, its sandbox directory).
#[derive(Default)]
struct HelperThreads(Vec<std::thread::JoinHandle<()>>);

impl HelperThreads {
    /// Keeps `thread`, forgetting the threads that have ended.
    fn push(&mut self, thread: std::thread::JoinHandle<()>) {
        self.0.retain(|thread| !thread.is_finished());
        self.0.push(thread);
    }

    fn join_all(&mut self) {
        for thread in self.0.drain(..) {
            let _ = thread.join();
        }
    }
}

impl Drop for Browser {
    /// Gives up a semantic corpus still being read (it stops before its
    /// next card) and waits for the helper threads. The semantic worker is
    /// not waited for: its channel closes and its running step is cancelled
    /// (background indexing stops at its next batch).
    fn drop(&mut self) {
        self.retire_semantic_corpus();
        self.helpers.join_all();
        if let Some(abandoned) = &self.semantic_search.abandoned {
            abandoned.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        self.semantic_search.worker_tx = None;
        if let Some(cancellation) = &self.semantic_search.cancellation {
            cancellation.cancel();
        }
    }
}

struct BrowserParts {
    conversations: Vec<Conversation>,
    searchable: Vec<SearchableConversation>,
    filtered: Vec<usize>,
    selected: Option<usize>,
    readiness: Readiness,
    single_file_mode: bool,
    single_file_error: Option<String>,
    search_tx: mpsc::Sender<SearchCommand>,
    search_rx: mpsc::Receiver<SearchResponse>,
}

impl Browser {
    fn from_parts(opts: BrowserOptions, parts: BrowserParts) -> Self {
        let semantic_available = opts.semantic_available && !parts.single_file_mode;
        // Upstream only disabled semantic search in single-file mode, which
        // also forced lexical mode: never start in a mode the user could not
        // leave (toggling is a no-op while semantic search is unavailable).
        let list_search_mode = if semantic_available {
            opts.default_mode
        } else {
            ListSearchMode::Lexical
        };
        let (workspace, workspace_filter, all_kinds, excluded_projects, excluded_paths) =
            if parts.single_file_mode {
                (None, false, false, HashSet::new(), Vec::new())
            } else {
                (
                    opts.workspace,
                    opts.workspace_filter,
                    opts.all_kinds,
                    opts.exclude_projects.into_iter().collect(),
                    opts.exclude_paths,
                )
            };
        let conversations: CorpusSnapshot =
            Arc::new(parts.conversations.into_iter().map(Arc::new).collect());
        let index = CorpusIndex::build(
            &conversations,
            Some(ScopeSettings {
                excluded: excluded_projects.clone(),
                excluded_paths: excluded_paths.clone(),
                workspace: workspace.clone().filter(|_| workspace_filter),
                all_kinds,
            }),
        );
        let searchable: SearchSnapshot =
            Arc::new(parts.searchable.into_iter().map(Arc::new).collect());
        Self {
            env: opts.env,
            show_last: opts.show_last,
            waker: opts.waker,
            embedder_factory: opts.embedder_factory,
            hold_indexing: opts.hold_indexing,
            semantic_corpus_version: 1,
            semantic_scope_version: 0,
            semantic_sent_corpus_version: 0,
            semantic_sent_scope_signature: None,
            conversations,
            searchable,
            index,
            filtered: parts.filtered,
            selected: parts.selected,
            selection_anchor: None,
            query: String::new(),
            readiness: parts.readiness,
            indexing: None,
            index_notice: None,
            snapshot: None,
            search_index: None,
            index_scope: None,
            doc_rows: Vec::new(),
            cards: cards::CardRows::default(),
            semantic_corpus: SemanticCorpus::default(),
            streaming: false,
            single_file_mode: parts.single_file_mode,
            single_file_error: parts.single_file_error,
            workspace_filter,
            all_kinds,
            user_only: false,
            workspace,
            excluded_projects,
            excluded_paths,
            search_tx: parts.search_tx,
            search_rx: parts.search_rx,
            search_generation: 0,
            search_in_flight: false,
            search_page_shown: false,
            rerank_pending: false,
            list_search_mode,
            sort_order: if parts.single_file_mode {
                ListSortOrder::Relevance
            } else {
                opts.sort_order
            },
            semantic_search: SemanticSearchState {
                available: semantic_available,
                policy: opts.background_indexing,
                ..Default::default()
            },
            lexical_evidence: HashMap::new(),
            uuid_lookup: None,
            corpus_edits: CorpusEdits::default(),
            helpers: HelperThreads::default(),
        }
    }

    /// A browser over already loaded conversations (upstream
    /// `App::new_with_options`). The order of `conversations` is kept.
    pub fn new(conversations: Vec<Conversation>, opts: BrowserOptions) -> Self {
        let searchable = search::precompute_search_text(&conversations);
        let (search_tx, search_rx) = spawn_search_worker(opts.waker.clone());
        let mut browser = Self::from_parts(
            opts,
            BrowserParts {
                conversations,
                searchable,
                filtered: Vec::new(),
                selected: None,
                readiness: Readiness::ready(),
                single_file_mode: false,
                single_file_error: None,
                search_tx,
                search_rx,
            },
        );
        let mut filtered = browser.filter_indices(0..browser.conversations.len());
        browser.order_rows(&mut filtered);
        browser.filtered = filtered;
        browser.selected = if browser.filtered.is_empty() {
            None
        } else {
            Some(0)
        };
        browser
    }

    /// An empty browser waiting for [`Browser::append_conversations`] and
    /// [`Browser::finish_loading`] (upstream `App::new_loading_with_options`).
    pub fn new_loading(opts: BrowserOptions) -> Self {
        let (search_tx, search_rx) = spawn_search_worker(opts.waker.clone());
        Self::from_parts(
            opts,
            BrowserParts {
                conversations: Vec::new(),
                searchable: Vec::new(),
                filtered: Vec::new(),
                selected: None,
                readiness: Readiness::default(),
                single_file_mode: false,
                single_file_error: None,
                search_tx,
                search_rx,
            },
        )
    }

    /// A browser for one opened JSONL file (upstream `App::new_single_file`).
    ///
    /// The file is parsed like a listed session and its project name is
    /// derived from its `cwd` (or the file path). It is parsed in
    /// [`BrowserOptions::env`] (`history::process_conversation_file_in`): a
    /// rollout of that env's Codex home finds its state database through the
    /// env's `CODEX_SQLITE_HOME`, as the viewer's history service does.
    /// Semantic search, exclusions, the workspace scope and delete are
    /// unavailable.
    ///
    /// A file the list would leave out (a clear-only session, or one with
    /// no listable preview such as a Warmup prompt and its reply) yields an
    /// empty browser. That is an error ([`Browser::single_file_error`]) only
    /// when the file cannot be read or the viewer would render no message
    /// in any display mode; otherwise the GUI opens the viewer on the path
    /// as upstream did, with no list row or metadata (the header falls back
    /// to the file stem). Upstream showed an empty viewer for a bad file.
    pub fn new_single_file(path: PathBuf, opts: BrowserOptions) -> Self {
        let (search_tx, search_rx) = spawn_search_worker(opts.waker.clone());
        let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        let show_last = opts.show_last;

        let mut conversations = Vec::new();
        let mut filtered = Vec::new();
        let mut selected = None;
        let mut single_file_error = None;

        match process_conversation_file_in(&opts.env, path.clone(), modified, None) {
            Ok(Some(mut conv)) => {
                // Set project_name the same way as the loader does
                let project_path = conv.cwd.clone().unwrap_or_else(|| path.clone());
                conv.project_name = Some(format_short_name_from_path(&project_path));
                apply_preview_mode(&mut conv, show_last);
                conversations.push(conv);
                filtered.push(0);
                selected = Some(0);
            }
            Ok(None) => match single_file_renders_nothing(&opts.env, &path) {
                Ok(false) => {}
                Ok(true) => {
                    single_file_error = Some(format!(
                        "{} contains no conversation messages",
                        path.display()
                    ));
                }
                Err(error) => single_file_error = Some(error.to_string()),
            },
            Err(error) => single_file_error = Some(error.to_string()),
        }

        Self::from_parts(
            opts,
            BrowserParts {
                conversations,
                searchable: Vec::new(),
                filtered,
                selected,
                readiness: Readiness::ready(),
                single_file_mode: true,
                single_file_error,
                search_tx,
                search_rx,
            },
        )
    }

    /// The environment this browser was created with.
    pub fn env(&self) -> &Arc<HistoryEnv> {
        &self.env
    }

    /// Whether previews show the last messages (see [`BrowserOptions::show_last`]).
    pub fn show_last(&self) -> bool {
        self.show_last
    }

    /// Change the preview mode (applies to later renames; the rows are
    /// replaced by the next load or generation).
    pub fn set_show_last(&mut self, show_last: bool) {
        self.show_last = show_last;
    }

    /// Consume the browser and return its conversations (cloned where a
    /// worker still shares them).
    pub fn into_conversations(mut self) -> Vec<Conversation> {
        Arc::unwrap_or_clone(std::mem::take(&mut self.conversations))
            .into_iter()
            .map(Arc::unwrap_or_clone)
            .collect()
    }

    /// Which parts of the list are usable.
    pub fn readiness(&self) -> &Readiness {
        &self.readiness
    }

    /// Whether there are no rows yet ([`Readiness::list`]): the in-memory
    /// history is still loading, or no generation is shown yet.
    pub fn is_loading(&self) -> bool {
        !self.readiness.list
    }

    /// Row list: indices into [`Browser::conversations`], in display order.
    pub fn filtered(&self) -> &[usize] {
        &self.filtered
    }

    /// Every row's conversation (including excluded and out-of-scope ones):
    /// the loaded conversations, or the cards in generation mode. The
    /// elements are shared with the search workers.
    pub fn conversations(&self) -> &[Arc<Conversation>] {
        &self.conversations
    }

    /// The current corpus, shared (no copy): the same `Arc` the workers
    /// search. It stays valid (and unchanged) after the browser moves on.
    pub fn corpus_snapshot(&self) -> CorpusSnapshot {
        self.conversations.clone()
    }

    /// The conversation shown at row `filtered_pos`.
    pub fn row(&self, filtered_pos: usize) -> Option<&Conversation> {
        self.filtered
            .get(filtered_pos)
            .map(|&index| self.conversations[index].as_ref())
    }

    /// Index and conversation of the loaded session at `path`.
    pub fn conversation_by_path(&self, path: &Path) -> Option<(usize, &Conversation)> {
        self.position_of_path(path)
            .map(|index| (index, self.conversations[index].as_ref()))
    }

    /// Index (into [`Browser::conversations`]) of the first loaded session
    /// at `path` (an indexed lookup, CCR-2); never a row hidden by a delete
    /// in generation mode.
    pub(super) fn position_of_path(&self, path: &Path) -> Option<usize> {
        self.index
            .first_path(&self.conversations, path)
            .filter(|&index| !self.is_hidden(index))
    }

    /// Selected row (position in [`Browser::filtered`]).
    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn is_single_file_mode(&self) -> bool {
        self.single_file_mode
    }

    /// Why the single opened file cannot be shown (single-file mode): an
    /// I/O or parse error, or a file the viewer would render empty. `None`
    /// with no conversations means the file is readable but not listable;
    /// it still opens in the viewer.
    pub fn single_file_error(&self) -> Option<&str> {
        self.single_file_error.as_deref()
    }

    pub fn workspace_filter(&self) -> bool {
        self.workspace_filter
    }

    /// Whether automated (Codex exec) and child (subagent) conversations are
    /// listed ([`Browser::toggle_all_kinds`]).
    pub fn all_kinds(&self) -> bool {
        self.all_kinds
    }

    /// The workspace used by the project scope.
    pub fn workspace(&self) -> Option<&WorkspaceScope> {
        self.workspace.as_ref()
    }

    /// The workspace folder with the env's home directory written as `~`
    /// (upstream 82b355a `Workspace::display`, which the TUI's search prompt
    /// shows while the project scope is on). No file system access.
    pub fn workspace_display(&self) -> Option<String> {
        self.workspace.as_ref().map(|scope| {
            crate::history::path::tilde_path(scope.dir(), self.env.home_dir.as_deref())
        })
    }

    /// Whether a workspace is set (the scope toggle is a no-op without one).
    pub fn has_project_context(&self) -> bool {
        self.workspace.is_some()
    }

    pub fn list_search_mode(&self) -> ListSearchMode {
        self.list_search_mode
    }

    /// The order the user chose ([`Browser::set_sort_order`]), whatever the
    /// search mode.
    pub fn sort_order(&self) -> ListSortOrder {
        self.sort_order
    }

    /// The order the rows are in: the chosen one in lexical mode,
    /// [`ListSortOrder::Relevance`] in semantic mode (semantic search ranks
    /// nearly every conversation, so a date order would lose its ranking).
    pub fn effective_sort_order(&self) -> ListSortOrder {
        match self.list_search_mode {
            ListSearchMode::Lexical => self.sort_order,
            ListSearchMode::Semantic => ListSortOrder::Relevance,
        }
    }

    /// Whether the sort order applies ([`Browser::effective_sort_order`]):
    /// lexical mode, outside single-file mode.
    pub fn sort_order_applies(&self) -> bool {
        !self.single_file_mode && self.list_search_mode == ListSearchMode::Lexical
    }

    /// Whether semantic search can be used (always false in single-file mode).
    pub fn semantic_available(&self) -> bool {
        self.semantic_search.available
    }

    /// Project names hidden from the list.
    pub fn excluded_projects(&self) -> &HashSet<String> {
        &self.excluded_projects
    }

    /// Working-directory prefixes hidden from the list.
    pub fn excluded_paths(&self) -> &[String] {
        &self.excluded_paths
    }

    /// Outcome of the current query if it is a session UUID. A
    /// [`UuidLookup::Found`] index always points into
    /// [`Browser::conversations`]; the lookup is cleared when that session
    /// is deleted.
    pub fn uuid_lookup(&self) -> Option<&UuidLookup> {
        self.uuid_lookup.as_ref()
    }

    /// Search-bar count text: `"Loading..."` before there are rows,
    /// `"<sel>/<rows>"` or `"0/<rows>"` (upstream `render_search_bar`).
    /// While the in-memory loader streams, `"Loading... <n>"` with the
    /// conversations received (fork: upstream loaded in memory before the
    /// first frame).
    pub fn count_text(&self) -> String {
        if !self.readiness.list {
            if self.streaming {
                return format!("Loading... {}", self.conversations.len());
            }
            return "Loading...".to_string();
        }
        match self.selected {
            Some(selected) => format!("{}/{}", selected + 1, self.filtered.len()),
            None => format!("0/{}", self.filtered.len()),
        }
    }

    /// Inputs of [`crate::display_format::build_row_preview`] for row
    /// `filtered_pos`, wired to this browser's mode, semantic metadata and
    /// lexical evidence. `query` is [`HighlightQuery::parse`] of
    /// [`Browser::query`], parsed once per frame.
    pub fn row_preview_input<'a>(
        &'a self,
        filtered_pos: usize,
        query: &'a HighlightQuery,
        max_width: usize,
    ) -> Option<RowPreviewInput<'a>> {
        let conversation_index = *self.filtered.get(filtered_pos)?;
        Some(RowPreviewInput {
            conversation: &self.conversations[conversation_index],
            query,
            semantic_mode: self.list_search_mode == ListSearchMode::Semantic,
            semantic_metadata: self.semantic_result_metadata(conversation_index),
            lexical_evidence: self.lexical_evidence(conversation_index),
            max_width,
        })
    }

    /// Inputs of [`crate::display_format::build_row_header`] for row
    /// `filtered_pos` (`width` in cells, `now` computed once per frame).
    pub fn row_header_input<'a>(
        &'a self,
        filtered_pos: usize,
        query: &'a HighlightQuery,
        width: usize,
        now: chrono::DateTime<chrono::Local>,
    ) -> Option<RowHeaderInput<'a>> {
        let conversation_index = *self.filtered.get(filtered_pos)?;
        Some(RowHeaderInput {
            conversation: &self.conversations[conversation_index],
            query,
            width,
            show_source_label: self.has_multiple_sources(),
            show_kind_label: true,
            semantic_mode: self.list_search_mode == ListSearchMode::Semantic,
            semantic_metadata: self.semantic_result_metadata(conversation_index),
            now,
        })
    }

    /// The whole right-aligned search-bar status: the count, prefixed with
    /// `"sem "` in semantic mode and followed by
    /// [`Browser::semantic_status_text`] when there is one.
    pub fn search_status_text(&self) -> String {
        let count_text = self.count_text();
        if self.list_search_mode == ListSearchMode::Semantic {
            self.semantic_status_text()
                .map(|status| {
                    format!(
                        "{} {} {}",
                        self.list_search_mode.label(),
                        count_text,
                        status
                    )
                })
                .unwrap_or_else(|| format!("{} {}", self.list_search_mode.label(), count_text))
        } else {
            count_text
        }
    }
}

use crate::history::apply_preview_mode;

/// Whether the viewer would show no message for `path` even with every
/// display toggle on (thinking, full tool output). Used for a single file
/// the list leaves out: only then is it reported as empty. Decoded in `env`,
/// as the viewer decodes it.
fn single_file_renders_nothing(env: &HistoryEnv, path: &Path) -> std::io::Result<bool> {
    let transcript = crate::history::sources::decode_path_in(env, path, None, false)
        .map_err(|error| std::io::Error::other(error.to_string()))?;
    let entries = crate::view::renderable_entries(&transcript);
    let prefs = crate::view::ViewPrefs {
        tool_display: crate::view::ToolDisplayMode::Full,
        show_thinking: true,
        show_timing: false,
    };
    Ok(
        crate::view::build_document(&entries, &prefs, &Default::default())
            .messages
            .is_empty(),
    )
}

#[cfg(test)]
mod test_helpers;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod interaction_tests;

#[cfg(test)]
mod gap_tests;

#[cfg(test)]
mod ccr_tests;

#[cfg(test)]
mod perf_tests;

#[cfg(test)]
mod snapshot_tests;

#[cfg(test)]
mod sort_tests;
