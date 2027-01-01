//! Value types of the list controller (upstream `tui/app/types.rs`, minus the
//! terminal-only `Action`, `DialogMode`, `AppMode` and `ViewState`, which a
//! GUI models itself).

use crate::error::AppError;
use crate::history::Provenance;
use crate::history::actions::refusal;
use crate::history::model::SourceKind;
use crate::search::literal::LetterCase;
use crate::search::mode::TuiSearchMode;
use crate::search::query::ParsedQuery;
use crate::semantic::types::{SemanticExplanation, SemanticScoreBreakdown};
use std::fmt;
use std::path::PathBuf;

/// Search mode of the conversation list.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ListSearchMode {
    #[default]
    Lexical,
    Semantic,
}

impl ListSearchMode {
    /// Short label shown in the search bar: `"lex"` / `"sem"`.
    pub fn label(self) -> &'static str {
        match self {
            ListSearchMode::Lexical => "lex",
            ListSearchMode::Semantic => "sem",
        }
    }

    /// The other mode.
    pub fn toggled(self) -> Self {
        match self {
            ListSearchMode::Lexical => ListSearchMode::Semantic,
            ListSearchMode::Semantic => ListSearchMode::Lexical,
        }
    }
}

/// When conversations are embedded for semantic search before a search needs
/// them (fork: upstream only does [`BackgroundIndexing::SemanticMode`]).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum BackgroundIndexing {
    /// Never: only a semantic query embeds (and loads the model).
    Off,
    /// In semantic mode, also with an empty query.
    #[default]
    SemanticMode,
    /// In every mode, as soon as the list is complete.
    Always,
}

/// Order of the conversation list's rows (fork: the TUI has only the rank).
///
/// The date orders sort by [`crate::history::Conversation::timestamp`], the
/// conversation's last activity, which the rows show. They apply to the
/// browse list and to lexical results; semantic results are always ranked
/// ([`super::Browser::effective_sort_order`]).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ListSortOrder {
    /// The search's rank (newest first without a query).
    #[default]
    Relevance,
    /// Most recently active first.
    Newest,
    /// Least recently active first.
    Oldest,
}

impl ListSortOrder {
    /// Every order, in menu order.
    pub const ALL: [ListSortOrder; 3] = [
        ListSortOrder::Relevance,
        ListSortOrder::Newest,
        ListSortOrder::Oldest,
    ];

    /// Label of the order: `Relevance`, `Newest first`, `Oldest first`.
    pub fn label(self) -> &'static str {
        match self {
            ListSortOrder::Relevance => "Relevance",
            ListSortOrder::Newest => "Newest first",
            ListSortOrder::Oldest => "Oldest first",
        }
    }
}

impl From<TuiSearchMode> for ListSearchMode {
    fn from(mode: TuiSearchMode) -> Self {
        match mode {
            TuiSearchMode::Lexical => ListSearchMode::Lexical,
            TuiSearchMode::Semantic => ListSearchMode::Semantic,
        }
    }
}

impl From<ListSearchMode> for TuiSearchMode {
    fn from(mode: ListSearchMode) -> Self {
        match mode {
            ListSearchMode::Lexical => TuiSearchMode::Lexical,
            ListSearchMode::Semantic => TuiSearchMode::Semantic,
        }
    }
}

/// The list's query, for its lexical and semantic searches and its evidence:
/// letter case never matters, as in the highlights of the results
/// (`display_format::HighlightQuery`).
pub(crate) fn parse_list_query(query: &str) -> ParsedQuery {
    ParsedQuery::parse(query, LetterCase::Ignore)
}

/// Whether `query` contains at least one quoted literal.
///
/// Replaces upstream's `list_lines_per_item` (3 or 4 terminal lines per
/// row): rows reserve the extra "literal context" line exactly when this is
/// true.
pub fn query_has_literals(query: &str) -> bool {
    !parse_list_query(query).literals().is_empty()
}

/// Progress of the semantic worker, as reported to the list.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum SemanticProgress {
    #[default]
    Idle,
    /// Reading the semantic data of the cards semantic search ranks
    /// (generation mode, where rows are cards without it).
    LoadingSessions,
    InitializingModel,
    CacheReady,
    Embedding {
        completed: usize,
        total: usize,
    },
    Ranking,
    Complete,
    EmptyCorpus,
    Failed,
    /// The semantic worker is suspended ([`super::Browser::suspend_semantic`])
    /// while the semantic cache is generated or cleared.
    Suspended,
}

/// Scores and explanation of one semantic hit.
#[derive(Clone, Debug, PartialEq)]
pub struct SemanticResultMetadata {
    pub score_breakdown: SemanticScoreBreakdown,
    pub explanation: SemanticExplanation,
}

/// Which parts of the list are usable. Each part becomes ready on its own.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Readiness {
    /// Rows are shown newest first and can be acted on.
    pub list: bool,
    /// Lexical queries run, against the generation index or the loaded
    /// conversations.
    pub lexical: bool,
    /// Whether the store is being reconciled with the session files.
    pub reconcile: ReconcileState,
    /// The semantic worker can rank its corpus.
    pub semantic: bool,
}

impl Readiness {
    pub fn ready() -> Self {
        Self {
            list: true,
            lexical: true,
            reconcile: ReconcileState::Done,
            semantic: true,
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum ReconcileState {
    /// A reconcile pass may publish a newer generation (or, without a
    /// store, the history is still loading).
    #[default]
    Running,
    Done,
}

/// What a reconcile pass left for the status line (upstream 04c714b: the
/// TUI's status message), taken once with
/// [`super::Browser::take_index_notice`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IndexNotice {
    /// A pass shown as indexing ended: `total` sessions were indexed.
    Indexed { total: usize },
    /// A pass failed with this message (the first line of its error), and
    /// no load event reports it.
    Failed(String),
}

impl IndexNotice {
    /// The upstream status message (`Indexed 7,185 sessions`,
    /// `Indexing failed: <message>`).
    pub fn status_message(&self) -> String {
        match self {
            IndexNotice::Indexed { total } => {
                format!(
                    "Indexed {} sessions",
                    crate::display_format::group_digits(*total)
                )
            }
            IndexNotice::Failed(message) => format!("Indexing failed: {message}"),
        }
    }
}

/// Result of [`super::Browser::escape`] (upstream: Esc in the list).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EscapeOutcome {
    /// The query was non-empty and has been cleared.
    Cleared,
    /// The query was already empty: upstream quits the app.
    Quit,
}

/// Outcome of the last query that was a session UUID (36 characters,
/// 8-4-4-4-12 hex groups).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UuidLookup {
    /// The session is the only row of the list.
    Found {
        conversation_index: usize,
        /// The session was not loaded yet and has been read from disk.
        loaded_from_disk: bool,
    },
    /// No loaded session has this id. The previous rows stay until the GUI
    /// has run [`crate::history::load_session_by_uuid`] in the background
    /// and passed the result, as a [`super::PreparedSession`], to
    /// [`super::Browser::resolve_uuid_lookup_session`].
    Pending { uuid: String },
    /// No loaded session and no `<uuid>.jsonl` in any Claude project.
    /// Upstream silently kept the previous rows (quirk 6); core reports it so
    /// the GUI can say so. The previous rows are still kept.
    NotFound { uuid: String },
}

impl UuidLookup {
    /// `"Session not found: <uuid>"` for [`UuidLookup::NotFound`].
    pub fn status_message(&self) -> Option<String> {
        match self {
            UuidLookup::Found { .. } | UuidLookup::Pending { .. } => None,
            UuidLookup::NotFound { uuid } => Some(format!("Session not found: {uuid}")),
        }
    }
}

/// Status shown after a successful rename (upstream wording).
pub const RENAMED_STATUS: &str = "Session renamed";

/// Why a rename did not happen.
#[derive(Debug)]
pub enum RenameError {
    /// No row is selected, or the target is no longer in the list.
    NoTarget,
    /// The session re-parsed to nothing after the rename was written.
    BecameEmpty,
    /// The adapter of the session's source cannot rename its conversations
    /// (upstream 9799550; the TUI's status message).
    Unsupported(SourceKind),
    /// Writing or re-parsing the session failed.
    Failed(AppError),
}

impl fmt::Display for RenameError {
    /// The exact upstream status messages.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RenameError::NoTarget => f.write_str("Failed to rename: session not found"),
            RenameError::BecameEmpty => f.write_str("Failed to rename: conversation became empty"),
            RenameError::Unsupported(source) => {
                f.write_str(&refusal(*source, Provenance::default(), "Renaming"))
            }
            RenameError::Failed(error) => write!(f, "Failed to rename: {error}"),
        }
    }
}

impl std::error::Error for RenameError {}

/// A session removed by [`super::Browser::delete_conversation`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeletedSession {
    pub path: PathBuf,
    pub source: SourceKind,
    /// Transcript files removed: every copy of a Claude session across
    /// projects (cross-project forks), else 1.
    pub files_removed: usize,
}

/// Why a delete did not happen.
#[derive(Debug)]
pub enum DeleteError {
    /// No row is selected, or the target is no longer in the list.
    NoTarget,
    /// Single-file mode has no list; upstream disabled delete there.
    SingleFileMode,
    /// The adapter of the session's source cannot delete its conversations
    /// (upstream 9799550; the TUI's status message).
    Unsupported(SourceKind),
    /// The files could not be removed (upstream only logged this).
    Failed { path: PathBuf, error: AppError },
}

impl fmt::Display for DeleteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DeleteError::NoTarget => f.write_str("Failed to delete session: session not found"),
            DeleteError::SingleFileMode => {
                f.write_str("Deleting is not available for a single opened file")
            }
            DeleteError::Unsupported(source) => {
                f.write_str(&refusal(*source, Provenance::default(), "Deleting"))
            }
            // Upstream's debug-log line.
            DeleteError::Failed { path, error } => {
                write!(f, "Failed to delete session {}: {}", path.display(), error)
            }
        }
    }
}

impl std::error::Error for DeleteError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_search_mode_labels_and_conversions() {
        assert_eq!(ListSearchMode::Lexical.label(), "lex");
        assert_eq!(ListSearchMode::Semantic.label(), "sem");
        assert_eq!(ListSearchMode::Lexical.toggled(), ListSearchMode::Semantic);
        assert_eq!(ListSearchMode::Semantic.toggled(), ListSearchMode::Lexical);
        assert_eq!(
            ListSearchMode::from(TuiSearchMode::Semantic),
            ListSearchMode::Semantic
        );
        assert_eq!(
            TuiSearchMode::from(ListSearchMode::Lexical),
            TuiSearchMode::Lexical
        );
    }

    #[test]
    fn literal_queries_reserve_the_context_line() {
        assert!(!query_has_literals(""));
        assert!(!query_has_literals("plain words"));
        assert!(!query_has_literals("snake_case identifier"));
        assert!(query_has_literals("\"exact\""));
        assert!(query_has_literals("alpha \"beta"));
        assert!(!query_has_literals("\"  \""));
    }

    #[test]
    fn status_messages_keep_upstream_wording() {
        assert_eq!(
            RenameError::BecameEmpty.to_string(),
            "Failed to rename: conversation became empty"
        );
        assert_eq!(
            RenameError::Failed(AppError::SessionNotFound("x".to_string())).to_string(),
            "Failed to rename: Session not found: x"
        );
        assert_eq!(
            DeleteError::Failed {
                path: PathBuf::from("a.jsonl"),
                error: AppError::SessionNotFound("a".to_string()),
            }
            .to_string(),
            "Failed to delete session a.jsonl: Session not found: a"
        );
        // Upstream 9799550's TUI status messages for refused actions.
        assert_eq!(
            RenameError::Unsupported(SourceKind::Omp).to_string(),
            "Renaming OMP sessions is not supported"
        );
        assert_eq!(
            DeleteError::Unsupported(SourceKind::Pi).to_string(),
            "Deleting Pi sessions is not supported"
        );
        assert_eq!(
            UuidLookup::NotFound {
                uuid: "u".to_string()
            }
            .status_message()
            .as_deref(),
            Some("Session not found: u")
        );
        assert_eq!(
            UuidLookup::Found {
                conversation_index: 0,
                loaded_from_disk: false
            }
            .status_message(),
            None
        );
    }

    #[test]
    fn readiness_starts_loading_and_becomes_ready_at_once() {
        let loading = Readiness::default();
        assert!(!loading.list && !loading.lexical && !loading.semantic);
        assert_eq!(loading.reconcile, ReconcileState::Running);
        let ready = Readiness::ready();
        assert!(ready.list && ready.lexical && ready.semantic);
        assert_eq!(ready.reconcile, ReconcileState::Done);
    }
}
