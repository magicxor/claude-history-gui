//! Agent protocol requests (`agent search|within|read|outline`).
//!
//! Upstream `claude-history agent ...` printed the compact protocol text to
//! stdout and semantic-search notices to stderr. Here [`execute`] returns an
//! [`AgentResponse`] with both the structured answer and that exact text
//! (stdout, stderr, exit code); [`execute_text`] / [`AgentService::execute`]
//! return just the protocol text, with errors carrying the pre-formatted
//! protocol envelope ([`AppError::AgentProtocol`]). Notices are collected by
//! the [`AgentService`] (see [`AgentNotice`]) instead of being printed (R6).
//! Every location comes from the [`HistoryEnv`] and every setting from the
//! [`ConfigFile`] passed in (R1): nothing reads the process environment.
//!
//! `agent within` embeds at most
//! [`semantic::types::MAX_WITHIN_INTERACTIVE_PASSAGE_EMBEDDINGS`] missing
//! passages, as upstream. A GUI searches through
//! [`AgentService::respond_within_indexing`] instead, which has no limit, and
//! ignores letter case ([`AgentService::with_letter_case`]).

use crate::agent;
use crate::agent::args::{
    AgentOutlineArgs, AgentReadArgs, AgentRequest, AgentSearchArgs, AgentWithinArgs,
};
use crate::agent::diagnostic::{
    AgentError, AgentErrorCause, AgentErrorKind, AgentWarning, AgentWarningKind,
};
use crate::agent::response::{
    AgentConversationInfo, AgentOutlineResult, AgentReadResult, AgentResponse, AgentResult,
    AgentSearchResult, conversations_for_output,
};
use crate::config::{AgentConfig, AgentScopeConfig, ConfigFile};
use crate::env::HistoryEnv;
use crate::error::{AppError, Result};
use crate::history;
use crate::search;
use crate::search::literal::LetterCase;
use crate::search::mode::SearchMode;
use crate::search::query::ParsedQuery;
use crate::semantic;
use crate::semantic::embed::SemanticEmbedder;
use crate::semantic::index::SemanticIndexProgress;
use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

type ResolvedReadRefs = Vec<(agent::refs::ReadRef, agent::refs::ResolvedConversation)>;

const DEFAULT_OUTPUT_CHARS: usize = 6000;
const DEFAULT_SEARCH_TOP: usize = 10;
const DEFAULT_WITHIN_TOP: usize = 20;
const DEFAULT_HITS_PER_CONVERSATION: usize = 2;

fn configured_usize(cli_value: Option<usize>, default: usize, configured: Option<usize>) -> usize {
    cli_value.or(configured).unwrap_or(default)
}

fn configured_visibility(cli_value: bool, configured: Option<bool>) -> bool {
    cli_value || configured.unwrap_or(false)
}

fn configured_render_policy(config: &AgentConfig) -> agent::visibility::ContentVisibility {
    agent::visibility::ContentVisibility {
        tools: config.tools.unwrap_or(false),
        tool_results: config.tool_results.unwrap_or(false),
        thinking: config.thinking.unwrap_or(false),
        subagents: config.subagents.unwrap_or(false),
    }
}

fn apply_configured_render_policy(
    output: &mut agent::search::AgentSearchOutput,
    config: &AgentConfig,
) {
    let policy = configured_render_policy(config);
    for hit in &mut output.hits {
        hit.render_options.merge(policy);
    }
    for hit in output
        .groups
        .iter_mut()
        .flat_map(|group| group.hits.iter_mut())
    {
        hit.render_options.merge(policy);
    }
}

fn configured_budget(
    no_budget: bool,
    cli_budget: Option<usize>,
    configured: Option<usize>,
) -> Option<usize> {
    (!no_budget).then(|| configured_usize(cli_budget, DEFAULT_OUTPUT_CHARS, configured))
}

fn configured_scope(
    args: &AgentSearchArgs,
    config: &AgentConfig,
) -> agent::search::AgentSearchScope {
    if args.local {
        agent::search::AgentSearchScope::Local
    } else if args.all {
        agent::search::AgentSearchScope::Global
    } else {
        match config.scope.unwrap_or(AgentScopeConfig::Global) {
            AgentScopeConfig::Global => agent::search::AgentSearchScope::Global,
            AgentScopeConfig::Local => agent::search::AgentSearchScope::Local,
        }
    }
}

fn project_is_excluded(path: &Path, excluded: &[String]) -> bool {
    history::sources::claude::project_dir(path)
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .is_some_and(|project| {
            excluded
                .iter()
                .any(|excluded| history::is_same_project(project, excluded))
        })
}

/// Creates the semantic embedder used by semantic and hybrid requests.
pub type EmbedderFactory = Box<dyn Fn() -> Result<Box<dyn SemanticEmbedder>>>;

/// Receives each [`AgentNotice`] as it is produced.
pub type NoticeSink = Box<dyn FnMut(&AgentNotice)>;

/// A side-channel message upstream printed to stderr while serving a
/// request. Its [`fmt::Display`] text is upstream's exact line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentNotice {
    /// Semantic index progress (`Semantic search: {progress:?}`).
    SemanticProgress(SemanticIndexProgress),
    /// Passages that are still not embedded after the request.
    UncachedPassages {
        count: usize,
        /// Of `count`, those of conversations that the semantic index leaves
        /// out ([`semantic::coverage`]), which nothing will embed. Counted
        /// only for [`AgentService::with_index_coverage`].
        beyond_index: usize,
        /// `false` for global search (no new embeddings are computed),
        /// `true` for `within` (a bounded top-up ran).
        bounded_top_up: bool,
    },
}

impl fmt::Display for AgentNotice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AgentNotice::SemanticProgress(progress) => {
                write!(f, "Semantic search: {progress:?}")
            }
            AgentNotice::UncachedPassages {
                count,
                bounded_top_up: false,
                ..
            } => write!(
                f,
                "Semantic search: {count} passage(s) are not cached; run claude-history --generate-semantic-cache"
            ),
            AgentNotice::UncachedPassages {
                count,
                bounded_top_up: true,
                ..
            } => write!(
                f,
                "Semantic search: {count} passage(s) remain uncached after the bounded top-up; rerun this search to cache more"
            ),
        }
    }
}

/// Serves agent requests. Holds the environment, the effective
/// configuration (upstream re-read `config.toml` per request; core takes it
/// explicitly), a per-invocation transcript cache, and collected notices.
#[derive(Default)]
pub struct AgentService {
    history: crate::history::service::HistoryService,
    env: HistoryEnv,
    config: ConfigFile,
    embedder_factory: Option<EmbedderFactory>,
    letter_case: LetterCase,
    index_coverage: bool,
    notices: RefCell<Vec<AgentNotice>>,
    notice_sink: RefCell<Option<NoticeSink>>,
    transcripts: RefCell<
        HashMap<PathBuf, std::result::Result<agent::transcript::AgentTranscript, AgentError>>,
    >,
    cancellation: Option<semantic::types::SemanticCancellationToken>,
    #[cfg(test)]
    transcript_parse_count: std::cell::Cell<usize>,
}

/// Run one agent request and return its [`AgentResponse`]: the structured
/// answer (hits, messages, outline records, diagnostics) and the exact text
/// the CLI printed (`stdout`, `stderr`, `exit_code`).
///
/// The request is trimmed and validated first ([`AgentRequest::normalized`],
/// the checks upstream's clap parser applied); invalid requests fail with
/// an `invalid-ref` envelope like every other error.
pub fn execute(env: &HistoryEnv, config: &ConfigFile, request: AgentRequest) -> AgentResponse {
    AgentService::new(env.clone(), config.clone()).respond(request)
}

/// Run one agent request and return only the compact protocol text. On
/// failure the error is [`AppError::AgentProtocol`] holding the formatted
/// `protocol agent-error` envelope (upstream printed it to stderr and
/// exited 1).
pub fn execute_text(
    env: &HistoryEnv,
    config: &ConfigFile,
    request: AgentRequest,
) -> Result<String> {
    AgentService::new(env.clone(), config.clone()).execute(request)
}

/// A successfully served request: protocol text plus structured answer.
pub(crate) struct Served {
    text: String,
    result: AgentResult,
    warnings: Vec<AgentWarning>,
}

impl Served {
    /// `agent search` / `agent within` output, with the conversations it
    /// refers to resolved from `resolved`.
    fn search(
        output: agent::search::AgentSearchOutput,
        warnings: Vec<AgentWarning>,
        resolved: &[agent::refs::ResolvedConversation],
    ) -> Self {
        let text = agent::search::format_agent_output_with_warnings(&output, &warnings);
        let conversations = conversations_for_output(&output, resolved);
        let protocol = output.protocol;
        let result = AgentSearchResult {
            output,
            conversations,
        };
        Self {
            text,
            result: match protocol {
                agent::search::AgentProtocolKind::Search => AgentResult::Search(result),
                agent::search::AgentProtocolKind::Within => AgentResult::Within(result),
            },
            warnings,
        }
    }
}

/// The error envelope upstream printed (and the structured error behind it).
fn error_envelope(error: AppError) -> (String, Option<AgentError>) {
    match structured_agent_error(error) {
        AppError::Agent(error) => (agent::diagnostic::format_error(&error), Some(error)),
        AppError::AgentProtocol(text) => (text, None),
        other => (format!("Error: {other}\n"), None),
    }
}

impl AgentService {
    pub fn new(env: HistoryEnv, config: ConfigFile) -> Self {
        Self {
            history: crate::history::service::HistoryService::new(
                crate::history::sources::Registry::from_env(&env),
            ),
            env,
            config,
            ..Self::default()
        }
    }

    /// Use `factory` instead of the fastembed model (for tests, or to share
    /// an already loaded model).
    pub fn with_embedder_factory(mut self, factory: EmbedderFactory) -> Self {
        self.embedder_factory = Some(factory);
        self
    }

    /// Also deliver every notice to `sink` as it happens (for progress UI).
    pub fn with_notice_sink(self, sink: NoticeSink) -> Self {
        *self.notice_sink.borrow_mut() = Some(sink);
        self
    }

    /// What letter case means in the literals of a query: the quoted phrases,
    /// the phrase of Exact mode and the words with `_`. Without it
    /// [`LetterCase::Smart`], the protocol's rule, which the headless
    /// subcommand keeps; the GUI's searches ask for [`LetterCase::Ignore`]
    /// (fork).
    pub fn with_letter_case(mut self, letter_case: LetterCase) -> Self {
        self.letter_case = letter_case;
        self
    }

    /// Tell uncached passages that are only not embedded yet from those the
    /// semantic index leaves out ([`AgentNotice::UncachedPassages`]). When a
    /// search of a part of the history misses any, that reads all of it.
    pub fn with_index_coverage(mut self) -> Self {
        self.index_coverage = true;
        self
    }

    /// How many of the `missing` distinct passages of `candidates` that are
    /// not in `cache` the semantic index leaves out.
    fn count_beyond_index(
        &self,
        candidates: &[semantic::index::SemanticIndexCandidate],
        missing: usize,
        cache: &semantic::types::EmbeddingCache,
        whole_history: Option<&[history::Conversation]>,
    ) -> Result<usize> {
        let limit = self.env.semantic_limits.corpus;
        let coverage = match whole_history {
            Some(history) => semantic::coverage::Coverage::of(history, limit),
            // Which are covered depends on those the search left out too (a
            // time range, an excluded project).
            None => {
                let cancellation = self.semantic_cancellation();
                let history = crate::store::load_conversations_cancellable(
                    &self.env,
                    false,
                    None,
                    crate::store::Contents::Full,
                    &|| cancellation.is_cancelled(),
                );
                self.check_cancelled()?;
                let Ok(history) = history else {
                    return Ok(0);
                };
                semantic::coverage::Coverage::of(&history, limit)
            }
        };
        if coverage.uncovered == 0 {
            return Ok(0);
        }
        if (coverage.keys.iter()).all(|key| cache.entries.contains_key(key)) {
            return Ok(missing);
        }
        let chunks = semantic::chunk::build_chunks_with_sources(
            candidates.iter().map(|candidate| {
                (
                    candidate.index,
                    candidate.source,
                    candidate.conversation.as_ref(),
                )
            }),
            Default::default(),
        );
        Ok(chunks
            .iter()
            .map(|chunk| semantic::cache::embedding_cache_key(&chunk.text))
            .filter(|key| !cache.entries.contains_key(key) && !coverage.keys.contains(key))
            .collect::<std::collections::HashSet<_>>()
            .len())
    }

    fn parse_query(&self, query: &str) -> ParsedQuery {
        ParsedQuery::parse(query, self.letter_case)
    }

    /// Let `token` cancel the requests this service serves (K7): it is
    /// checked between conversations (every transcript load), between the
    /// steps of a search, and between retrieval and embedding batches of
    /// semantic and hybrid requests. A cancelled request fails with
    /// [`AppError::SemanticSearchCancelled`]; [`AgentService::respond`]
    /// returns exit code 1, no structured error and the stderr text
    /// `Error: Semantic search cancelled\n`
    /// ([`AgentResponse::CANCELLED_TEXT`], after any notices).
    pub fn with_cancellation(mut self, token: semantic::types::SemanticCancellationToken) -> Self {
        self.cancellation = Some(token);
        self
    }

    /// `Err(SemanticSearchCancelled)` once the cancellation token fired.
    fn check_cancelled(&self) -> Result<()> {
        if self
            .cancellation
            .as_ref()
            .is_some_and(semantic::types::SemanticCancellationToken::is_cancelled)
        {
            Err(AppError::SemanticSearchCancelled)
        } else {
            Ok(())
        }
    }

    /// The token semantic work checks: the service's token, or one that
    /// never fires.
    fn semantic_cancellation(&self) -> semantic::types::SemanticCancellationToken {
        self.cancellation.clone().unwrap_or_default()
    }

    pub fn env(&self) -> &HistoryEnv {
        &self.env
    }

    pub fn config(&self) -> &ConfigFile {
        &self.config
    }

    /// Notices collected so far (and clears them).
    pub fn take_notices(&self) -> Vec<AgentNotice> {
        std::mem::take(&mut self.notices.borrow_mut())
    }

    /// Delivers `notice` to the sink only.
    fn report(&self, notice: &AgentNotice) {
        if let Some(sink) = self.notice_sink.borrow_mut().as_mut() {
            sink(notice);
        }
    }

    fn notify(&self, notice: AgentNotice) {
        self.report(&notice);
        self.notices.borrow_mut().push(notice);
    }

    fn agent_config(&self) -> AgentConfig {
        self.config.agent.clone().unwrap_or_default()
    }

    fn create_embedder(&self) -> Result<Box<dyn SemanticEmbedder>> {
        if let Some(factory) = &self.embedder_factory {
            return factory();
        }
        let model_dir = self.env.semantic_model_dir().ok_or_else(|| {
            AppError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "Could not determine home directory",
            ))
        })?;
        // Refuses under cfg(test): tests inject an embedder factory. Every
        // core, as upstream's `FastembedEmbedder::new()` (8322afe): a
        // command the person is waiting on.
        semantic::fastembed::quiet_embedder_in(
            model_dir,
            semantic::fastembed::EmbedPriority::Foreground,
        )
    }

    /// Run `request` and return the compact protocol text (errors carry the
    /// formatted envelope, see [`execute_text`]). Notices stay collected
    /// ([`AgentService::take_notices`]).
    pub fn execute(&mut self, request: AgentRequest) -> Result<String> {
        self.serve(request)
            .map(|served| served.text)
            .map_err(|error| {
                let error = structured_agent_error(error);
                if let AppError::Agent(agent_error) = error {
                    AppError::AgentProtocol(agent::diagnostic::format_error(&agent_error))
                } else {
                    error
                }
            })
    }

    /// Run `request` and return the full [`AgentResponse`] (see
    /// [`execute`]). The notices produced are moved into the response.
    pub fn respond(&mut self, request: AgentRequest) -> AgentResponse {
        let served = self.serve(request);
        self.response_of(served)
    }

    fn response_of(&self, served: Result<Served>) -> AgentResponse {
        let notices = self.take_notices();
        match served {
            Ok(served) => {
                AgentResponse::success(served.text, served.result, served.warnings, notices)
            }
            Err(error) => {
                let (envelope, error) = error_envelope(error);
                AgentResponse::failure(envelope, error, notices)
            }
        }
    }

    /// Run an `agent within` request without the limit on new embeddings
    /// (fork, for a GUI). A semantic or hybrid search answers `partial`
    /// first, from the passages embedded so far, then embeds the missing ones
    /// in slices and answers `partial` again as they are ranked; the response
    /// returned covers every passage. Other modes, and a search that misses
    /// nothing, never call `partial`. The progress goes to the notice sink
    /// ([`AgentNotice::SemanticProgress`]) and is not part of the response.
    ///
    /// Which passages there are depends on the query in hybrid mode (the
    /// tool output that matches it), so each search embeds its own. What was
    /// embedded is written to the cache also when the search is cancelled or
    /// fails.
    ///
    /// Embedding lowers the scheduling priority of the calling thread for
    /// good: call it on a thread made for the search.
    pub fn respond_within_indexing(
        &mut self,
        args: AgentWithinArgs,
        partial: &mut dyn FnMut(AgentResponse),
    ) -> AgentResponse {
        let mut on_served = |served: Served| {
            // An output budget too small for one record fails the search;
            // its end reports that.
            if ensure_complete_compact_output(&served.text).is_ok() {
                partial(AgentResponse::success(
                    served.text,
                    served.result,
                    served.warnings,
                    Vec::new(),
                ));
            }
        };
        let served = AgentRequest::Within(args)
            .normalized()
            .map_err(AppError::ConfigError)
            .and_then(|request| match request {
                AgentRequest::Within(args) => self.run_within(&args, Some(&mut on_served)),
                _ => unreachable!("normalized keeps the kind"),
            })
            .and_then(|served| ensure_complete_compact_output(&served.text).map(|()| served));
        self.response_of(served)
    }

    fn serve(&mut self, request: AgentRequest) -> Result<Served> {
        let served = self.execute_inner(request)?;
        ensure_complete_compact_output(&served.text)?;
        Ok(served)
    }

    fn execute_inner(&mut self, request: AgentRequest) -> Result<Served> {
        match request.normalized().map_err(AppError::ConfigError)? {
            AgentRequest::Search(args) => self.run_search(&args),
            AgentRequest::Within(args) => self.run_within(&args, None),
            AgentRequest::Read(args) => self.serve_read(&args, None),
            AgentRequest::Outline(args) => self.serve_outline(&args, None),
        }
    }

    fn load_transcript(&self, path: &Path) -> Result<agent::transcript::AgentTranscript> {
        // Checked between conversations: every search loads transcripts one
        // by one.
        self.check_cancelled()?;
        if let Some(cached) = self.transcripts.borrow().get(path) {
            return cached.clone().map_err(AppError::from);
        }
        #[cfg(test)]
        self.transcript_parse_count
            .set(self.transcript_parse_count.get() + 1);
        // Fork: an I/O failure of the open stays an `io` error (the GUI's
        // warnings banner counts it apart from malformed transcripts).
        let loaded = self
            .history
            .open_path(path)
            .and_then(|(_, transcript)| {
                agent::transcript::AgentTranscript::from_transcript(&transcript)
            })
            .map_err(|error| match error {
                AppError::Agent(error) => error,
                AppError::Io(error) => AgentError::io(
                    Some(&path.to_string_lossy()),
                    format!("failed to read transcript: {error}"),
                ),
                AppError::Json(error) => AgentError::malformed_transcript(
                    Some(&path.to_string_lossy()),
                    format!("failed to parse transcript JSONL: {error}"),
                ),
                error => AgentError::malformed_transcript(
                    Some(&path.to_string_lossy()),
                    error.to_string(),
                ),
            });
        self.transcripts
            .borrow_mut()
            .insert(path.to_path_buf(), loaded.clone());
        loaded.map_err(AppError::from)
    }

    fn run_search(&self, args: &AgentSearchArgs) -> Result<Served> {
        let search_config = self.config.search.clone().unwrap_or_default();
        let agent_config = self.agent_config();
        let tui_config = self.config.tui.clone().unwrap_or_default();
        let exclude_paths = tui_config.exclude_paths;
        // Projects the list hides stay out of agent search too.
        let tui_excluded_projects = tui_config
            .exclude_projects
            .into_iter()
            .collect::<std::collections::HashSet<_>>();
        // Resolved before loading so an inverted range fails without paying for
        // a full corpus parse.
        let time = args.time.resolve()?;
        self.check_cancelled()?;
        let excluded_paths = std::sync::Mutex::new(std::collections::HashSet::new());
        // Whether conversations with dialogue are left out (those hidden by
        // default have none that is embedded).
        let partial = std::sync::atomic::AtomicBool::new(false);
        // Fork: the load may wait for the GUI list's reconcile pass, so a
        // cancel (K7) also ends that wait.
        let cancellation = self.semantic_cancellation();
        let loaded = crate::store::load_conversations_where_cancellable(
            &self.env,
            false,
            None,
            crate::store::Contents::Full,
            &|| cancellation.is_cancelled(),
            &|conversation| {
                let hidden = conversation.provenance.hidden_by_default();
                if history::path::cwd_is_excluded(conversation.cwd.as_deref(), &exclude_paths)
                    || conversation.project_name.as_deref().is_some_and(|name| {
                        history::path::project_is_excluded(name, &tui_excluded_projects)
                    })
                {
                    excluded_paths
                        .lock()
                        .unwrap()
                        .insert(conversation.path.clone());
                    partial.fetch_or(!hidden, std::sync::atomic::Ordering::Relaxed);
                    return false;
                }
                let kept = !project_is_excluded(&conversation.path, &agent_config.exclude_projects)
                    && time.matches(conversation.timestamp);
                partial.fetch_or(!kept && !hidden, std::sync::atomic::Ordering::Relaxed);
                kept && (args.all_kinds || !hidden)
            },
        );
        self.check_cancelled()?;
        let mut conversations = loaded?;
        let excluded_paths = excluded_paths.into_inner().unwrap();
        conversations.sort_by_key(|a| std::cmp::Reverse(a.timestamp));
        let whole_history = (!partial.into_inner()).then_some(conversations.as_slice());
        let scope = configured_scope(args, &agent_config);
        // Upstream derived the local scope from the process cwd; core uses
        // the environment's workspace (W1: encoded from the non-canonical
        // path).
        let workspace = if scope == agent::search::AgentSearchScope::Local {
            history::Workspace::of_env(&self.env)?
        } else {
            None
        };
        let scoped =
            agent::search::scoped_conversation_inputs(&conversations, scope, workspace.as_ref())?;
        let mut request = agent::search::AgentSearchRequest {
            query: args.query.clone(),
            top: configured_usize(args.top, DEFAULT_SEARCH_TOP, agent_config.top),
            cli_mode: args.mode_override(),
            config_mode: agent_config.mode.or(search_config.mode),
            tui_semantic_search: None,
            flat: args.flat,
            hits_per_conversation: configured_usize(
                args.hits_per_conv,
                DEFAULT_HITS_PER_CONVERSATION,
                agent_config.hits_per_conversation,
            ),
            retrieval_hits_per_conversation: None,
            all_hits: args.all_hits,
            budget: configured_budget(args.no_budget, args.budget, agent_config.output_chars),
            user_only: args.user_only,
            letter_case: self.letter_case,
        };
        let mut mode = agent::search::effective_agent_mode(
            &request.query,
            request.cli_mode,
            request.config_mode,
            request.tui_semantic_search,
        );
        let mut user_only_warning = None;
        if args.forces_lexical() && matches!(mode, SearchMode::Semantic | SearchMode::Hybrid) {
            // Embeddings cover chunks of both sides of a conversation, so
            // only lexical search can keep to the person's own messages.
            user_only_warning = Some(AgentWarning::from_error(&AgentError::semantic_unavailable(
                "semantic and hybrid search cannot be limited to your own messages; \
                     searched lexically",
            )));
            mode = SearchMode::Lexical;
            request.cli_mode = Some(SearchMode::Lexical);
        }
        // Ranks on what the person typed when only that is searched.
        let own_view;
        let ranked_conversations = if args.user_only {
            own_view = search::user_only_view(&conversations);
            &own_view
        } else {
            &conversations
        };
        let (mut keys, mut base_warnings) = discover_agent_keys(
            &self.env,
            workspace.as_ref(),
            Some(&conversations),
            args.all_kinds,
        )?;
        // The workspace also takes in sessions stored under other projects
        // that recorded a cwd inside it; their references must resolve too.
        let registry = history::sources::Registry::from_env(&self.env);
        let keyed: std::collections::HashSet<PathBuf> =
            keys.iter().map(|key| key.path.clone()).collect();
        for &index in &scoped {
            let conversation = &conversations[index];
            if !keyed.contains(&conversation.path)
                && let Ok(key) =
                    agent::refs::AgentConversationKey::from_conversation_in(conversation, &registry)
            {
                keys.push(key);
            }
        }
        keys.sort_by(|left, right| left.path.cmp(&right.path));
        keys.retain(|key| {
            !excluded_paths.contains(&key.path)
                && !project_is_excluded(&key.path, &agent_config.exclude_projects)
        });
        if time.is_active() {
            // Key discovery walks the projects directory independently, so
            // without this every conversation outside the window would be
            // reported as a skipped transcript rather than simply filtered out.
            // Tested against each file's own timestamp, not against membership
            // in `conversations`, so that transcripts inside the window which
            // failed to parse still report their diagnostics.
            keys.retain(|key| transcript_timestamp(&key.path).is_none_or(|at| time.matches(at)));
        }
        base_warnings.extend(warnings_for_skipped_transcripts(
            self,
            &conversations,
            &keys,
        ));
        base_warnings.extend(user_only_warning);
        self.check_cancelled()?;
        let parsed_query = self.parse_query(&args.query);
        match mode {
            SearchMode::Lexical | SearchMode::Exact => {
                let ranked = lexically_rank_scoped(ranked_conversations, &parsed_query, &scoped);
                self.check_cancelled()?;
                let warnings = RefCell::new(base_warnings.clone());
                let mut output = agent::search::run_global_lexical_search_reporting(
                    &request,
                    &conversations,
                    &keys,
                    &ranked,
                    |key| self.load_transcript(&key.path),
                    |key, error| {
                        warnings.borrow_mut().push(AgentWarning::from_app_error(
                            error,
                            Some(
                                &agent::refs::resolved_conversation_for_key(&keys, key)
                                    .reference
                                    .canonical(),
                            ),
                        ));
                    },
                )?;
                // Transcript loads after a cancel fail fast; report the
                // cancel, not those failures.
                self.check_cancelled()?;
                apply_configured_render_policy(&mut output, &agent_config);
                Ok(Served::search(
                    output,
                    warnings.into_inner(),
                    &agent::refs::resolved_conversations_for_keys(&keys),
                ))
            }
            SearchMode::Semantic => {
                let (mut output, mut warnings) = run_agent_semantic_search(
                    self,
                    &request,
                    &conversations,
                    whole_history,
                    &keys,
                    &scoped,
                )?;
                self.check_cancelled()?;
                apply_configured_render_policy(&mut output, &agent_config);
                warnings.splice(0..0, base_warnings);
                Ok(Served::search(
                    output,
                    warnings,
                    &agent::refs::resolved_conversations_for_keys(&keys),
                ))
            }
            SearchMode::Hybrid => {
                let lexical_request = agent::search::AgentSearchRequest {
                    top: agent::search::modality_candidate_depth(&request),
                    cli_mode: Some(SearchMode::Lexical),
                    flat: true,
                    retrieval_hits_per_conversation: Some(
                        request.hits_per_conversation.saturating_mul(4).max(1),
                    ),
                    ..request.clone()
                };
                let ranked = lexically_rank_scoped(&conversations, &parsed_query, &scoped);
                let warnings = RefCell::new(base_warnings.clone());
                let lexical = agent::search::run_global_lexical_search_reporting(
                    &lexical_request,
                    &conversations,
                    &keys,
                    &ranked,
                    |key| self.load_transcript(&key.path),
                    |key, error| {
                        warnings.borrow_mut().push(AgentWarning::from_app_error(
                            error,
                            Some(
                                &agent::refs::resolved_conversation_for_key(&keys, key)
                                    .reference
                                    .canonical(),
                            ),
                        ));
                    },
                )?;
                self.check_cancelled()?;
                let inputs = agent_inputs_for_indices(&conversations, &keys, &scoped)?;
                match run_agent_semantic_hits(self, &args.query, &inputs, whole_history) {
                    Ok((semantic, semantic_warnings)) => {
                        warnings.borrow_mut().extend(semantic_warnings);
                        let mut output = agent::search::run_global_hybrid_search(
                            &request, lexical, &semantic, &inputs,
                        );
                        attach_input_transcript_metadata(self, &mut output, &inputs);
                        self.check_cancelled()?;
                        apply_configured_render_policy(&mut output, &agent_config);
                        Ok(Served::search(
                            output,
                            warnings.into_inner(),
                            &agent::refs::resolved_conversations_for_keys(&keys),
                        ))
                    }
                    // A cancel is not a semantic failure to fall back from.
                    Err(AppError::SemanticSearchCancelled) => {
                        Err(AppError::SemanticSearchCancelled)
                    }
                    Err(error) => {
                        warnings
                            .borrow_mut()
                            .push(AgentWarning::from_app_error(&error, None));
                        let lexical = agent::search::run_global_lexical_search_reporting(
                            &request,
                            &conversations,
                            &keys,
                            &ranked,
                            |key| self.load_transcript(&key.path),
                            |key, error| {
                                warnings.borrow_mut().push(AgentWarning::from_app_error(
                                    error,
                                    Some(
                                        &agent::refs::resolved_conversation_for_key(&keys, key)
                                            .reference
                                            .canonical(),
                                    ),
                                ));
                            },
                        )?;
                        let mut output = lexical;
                        output.mode = SearchMode::Hybrid;
                        apply_configured_render_policy(&mut output, &agent_config);
                        Ok(Served::search(
                            output,
                            warnings.into_inner(),
                            &agent::refs::resolved_conversations_for_keys(&keys),
                        ))
                    }
                }
            }
        }
    }

    /// With `partial`, a semantic or hybrid search embeds every missing
    /// passage ([`AgentService::respond_within_indexing`]).
    fn run_within(
        &self,
        args: &AgentWithinArgs,
        partial: Option<&mut dyn FnMut(Served)>,
    ) -> Result<Served> {
        let search_config = self.config.search.clone().unwrap_or_default();
        let agent_config = self.agent_config();
        let (keys, _) = discover_agent_keys(&self.env, None, None, true)?;
        let resolved = resolve_agent_conversation_arg(&self.env, &args.conversation, Some(&keys))?;
        let transcript = self
            .load_transcript(&resolved.key.path)
            .map_err(|error| target_error(error, &resolved))?;
        let conversation = conversation_from_agent_transcript(&transcript, resolved.key.source);
        let transcript_warnings = transcript_warning(&transcript, &resolved.reference.canonical())
            .into_iter()
            .collect::<Vec<_>>();
        let request = agent::search::AgentWithinRequest {
            query: args.query.clone(),
            top: configured_usize(args.top, DEFAULT_WITHIN_TOP, agent_config.within_top),
            cli_mode: args.mode_override(),
            config_mode: agent_config.mode.or(search_config.mode),
            tui_semantic_search: None,
            budget: configured_budget(args.no_budget, args.budget, agent_config.output_chars),
            letter_case: self.letter_case,
        };
        let mode = agent::search::effective_agent_mode(
            &request.query,
            request.cli_mode,
            request.config_mode,
            request.tui_semantic_search,
        );
        let serve = |mut output: agent::search::AgentSearchOutput, warnings: Vec<AgentWarning>| {
            agent::search::attach_transcript_metadata(&mut output, &resolved, &transcript);
            apply_configured_render_policy(&mut output, &agent_config);
            Served::search(output, warnings, std::slice::from_ref(&resolved))
        };
        let ranked = |request: &agent::search::AgentWithinRequest,
                      semantic: &[semantic::types::SemanticHit]| {
            agent::search::run_within_search(
                request,
                &conversation,
                &resolved,
                &transcript,
                semantic,
            )
        };
        let tool_content = match mode {
            SearchMode::Lexical | SearchMode::Exact => {
                return Ok(serve(ranked(&request, &[]), transcript_warnings));
            }
            SearchMode::Semantic => SemanticToolContent::All,
            SearchMode::Hybrid => SemanticToolContent::MatchingQuery(&request.query),
        };
        let candidates =
            agent_within_candidates(&conversation, &resolved, &transcript, tool_content);
        let hits = match partial {
            None => run_agent_semantic_hits_for_candidates(
                self,
                &request.query,
                &candidates,
                semantic::types::MAX_WITHIN_INTERACTIVE_PASSAGE_EMBEDDINGS,
                None,
            ),
            Some(partial) => {
                index_agent_candidates(self, &request.query, &candidates, &mut |hits| {
                    partial(serve(ranked(&request, hits), transcript_warnings.clone()))
                })
            }
        };
        match hits {
            Ok(hits) => Ok(serve(ranked(&request, &hits), transcript_warnings)),
            Err(error) if mode == SearchMode::Semantic => Err(error),
            Err(AppError::SemanticSearchCancelled) => Err(AppError::SemanticSearchCancelled),
            Err(error) => {
                let mut output = ranked(
                    &agent::search::AgentWithinRequest {
                        cli_mode: Some(SearchMode::Lexical),
                        ..request.clone()
                    },
                    &[],
                );
                output.mode = SearchMode::Hybrid;
                let mut warnings = transcript_warnings;
                warnings.push(AgentWarning::from_app_error(&error, None));
                Ok(serve(output, warnings))
            }
        }
    }
}

/// Discover every Claude session and Pi/OMP transcript key, and the keys of
/// the listed Codex threads, Copilot sessions (fork) and Claude sidecars (subagents and `/btw` forks, upstream 3c2ffeb) among
/// `listed`, else among the store's cards; automated and child conversations
/// only with `all_kinds`. Codex keys need the thread's working directory and
/// sidecar keys their metadata, which only decoding reveals, so they come
/// from the cards the store keeps; so do Copilot's. With a `workspace`, only
/// the workspace's Claude project directories (worktree-aware), the sidecars
/// and Copilot sessions it contains and the Pi/OMP sessions whose working
/// directory or project is the workspace or a folder below it are returned
/// (upstream 82b355a); Codex keys are not narrowed (as upstream), search
/// scopes its conversations itself and keys the ones a recorded cwd puts in
/// the workspace.
pub(crate) fn discover_agent_keys(
    env: &HistoryEnv,
    workspace: Option<&history::Workspace>,
    listed: Option<&[history::Conversation]>,
    all_kinds: bool,
) -> Result<(Vec<agent::refs::AgentConversationKey>, Vec<AgentWarning>)> {
    let root = env.claude_projects_root().map_err(structured_agent_error)?;
    let projects = if root.exists() {
        std::fs::read_dir(&root)
            .map_err(|error| {
                AgentError::io(
                    Some(&root.to_string_lossy()),
                    format!("failed to list projects: {error}"),
                )
            })?
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let mut keys = Vec::new();
    let mut warnings = Vec::new();
    for project in projects {
        let project = match project {
            Ok(project) => project,
            Err(error) => {
                warnings.push(AgentWarning {
                    kind: AgentWarningKind::Io,
                    reference: None,
                    detail: format!("failed to read project entry: {error}"),
                });
                continue;
            }
        };
        let project_path = project.path();
        if !project_path.is_dir() {
            continue;
        }
        let Some(project_name) = project_path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if workspace.is_some_and(|workspace| !workspace.contains_project_key(project_name, false)) {
            continue;
        }
        let entries = match std::fs::read_dir(&project_path) {
            Ok(entries) => entries,
            Err(error) => {
                warnings.push(AgentWarning {
                    kind: AgentWarningKind::Io,
                    reference: None,
                    detail: format!(
                        "failed to list project transcripts at {}: {error}",
                        project_path.display()
                    ),
                });
                continue;
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    warnings.push(AgentWarning {
                        kind: AgentWarningKind::Io,
                        reference: None,
                        detail: format!(
                            "failed to read transcript entry in {}: {error}",
                            project_path.display()
                        ),
                    });
                    continue;
                }
            };
            let path = entry.path();
            let Some(filename) = path
                .file_name()
                .and_then(|name| name.to_str())
                .map(str::to_string)
            else {
                continue;
            };
            if path.extension().and_then(|extension| extension.to_str()) == Some("jsonl")
                && !filename.starts_with("agent-")
            {
                keys.push(agent::refs::AgentConversationKey::new(
                    project_name,
                    filename,
                    path,
                ));
            }
        }
    }
    if let Ok(pi_root) = history::pi_loader::session_root(env)
        && let Ok(pi_files) = history::pi_loader::discover_files(&pi_root)
    {
        for path in pi_files {
            let Ok(Some((history::model::SourceKind::Pi, header))) =
                history::pi::read_header(&path, None)
            else {
                continue;
            };
            let project_identity = header
                .cwd
                .canonicalize()
                .unwrap_or_else(|_| header.cwd.clone())
                .to_string_lossy()
                .into_owned();
            if workspace.is_some_and(|workspace| {
                !workspace.contains_cwd(&header.cwd)
                    && !workspace.contains_project_key(&project_identity, true)
            }) {
                continue;
            }
            if path.file_name().and_then(|name| name.to_str()).is_none() {
                continue;
            }
            keys.push(agent::refs::AgentConversationKey::in_instance(
                history::model::SourceKind::Pi,
                &pi_root.path,
                project_identity,
                header.id,
                path,
            ));
        }
    }
    if let Ok(omp_root) = history::omp_loader::session_root(env)
        && let Ok(omp_files) = history::omp_loader::discover_files(&omp_root)
    {
        for path in omp_files {
            let Ok(Some((_, header))) =
                history::pi::read_header(&path, Some(history::model::SourceKind::Omp))
            else {
                continue;
            };
            let project_identity = header
                .cwd
                .canonicalize()
                .unwrap_or_else(|_| header.cwd.clone())
                .to_string_lossy()
                .into_owned();
            if workspace.is_some_and(|workspace| {
                !workspace.contains_cwd(&header.cwd)
                    && !workspace.contains_project_key(&project_identity, true)
            }) {
                continue;
            }
            if path.file_name().and_then(|name| name.to_str()).is_none() {
                continue;
            }
            keys.push(agent::refs::AgentConversationKey::in_instance(
                history::model::SourceKind::Omp,
                &omp_root.path,
                project_identity,
                header.id,
                path,
            ));
        }
    }
    let loaded;
    let listed = match listed {
        Some(listed) => listed,
        None => {
            loaded =
                crate::store::load_conversations(env, false, None, crate::store::Contents::Cards)?;
            &loaded
        }
    };
    let registry = history::sources::Registry::from_env(env);
    keys.extend(
        listed
            .iter()
            .filter(|conversation| {
                let from_cards = match conversation.source {
                    history::model::SourceKind::Codex => true,
                    history::model::SourceKind::Claude => {
                        history::sources::claude::sidecar(&conversation.path).is_some()
                            && workspace.is_none_or(|workspace| workspace.contains(conversation))
                    }
                    // Fork: narrowed like Pi/OMP.
                    history::model::SourceKind::Copilot => {
                        workspace.is_none_or(|workspace| workspace.contains(conversation))
                    }
                    _ => false,
                };
                from_cards && (all_kinds || !conversation.provenance.hidden_by_default())
            })
            .filter_map(|conversation| {
                agent::refs::AgentConversationKey::from_conversation_in(conversation, &registry)
                    .ok()
            }),
    );
    if keys.is_empty() && !root.exists() {
        return Err(AgentError::io(
            Some(&root.to_string_lossy()),
            "no Claude, Pi, OMP, Codex, or Copilot history storage is available",
        )
        .into());
    }
    keys.sort_by(|left, right| left.path.cmp(&right.path));
    Ok((keys, warnings))
}

fn warnings_for_skipped_transcripts(
    service: &AgentService,
    conversations: &[history::Conversation],
    keys: &[agent::refs::AgentConversationKey],
) -> Vec<AgentWarning> {
    let key_paths = keys
        .iter()
        .map(|key| key.path.as_path())
        .collect::<std::collections::HashSet<_>>();
    let known = conversations
        .iter()
        .map(|conversation| conversation.path.as_path())
        .collect::<std::collections::HashSet<_>>();
    let registry = history::sources::Registry::from_env(&service.env);
    let mut warnings = Vec::new();
    for conversation in conversations {
        if key_paths.contains(conversation.path.as_path()) && !conversation.parse_errors.is_empty()
        {
            let key =
                agent::refs::AgentConversationKey::from_conversation_in(conversation, &registry)
                    .ok();
            warnings.push(AgentWarning {
                kind: crate::agent::diagnostic::AgentWarningKind::MalformedTranscript,
                reference: key.as_ref().map(|key| {
                    agent::refs::resolved_conversation_for_key(keys, key)
                        .reference
                        .canonical()
                }),
                detail: format!(
                    "transcript contains {} malformed JSONL record(s)",
                    conversation.parse_errors.len()
                ),
            });
        }
    }
    for key in keys {
        if known.contains(key.path.as_path()) {
            continue;
        }
        let reference = agent::refs::resolved_conversation_for_key(keys, key)
            .reference
            .canonical();
        match service.load_transcript(&key.path) {
            Ok(transcript) => warnings.push(AgentWarning::skipped(
                Some(&reference),
                if transcript.is_empty() {
                    "transcript has no visible messages"
                } else {
                    "transcript has no searchable conversation metadata"
                },
            )),
            Err(error) => warnings.push(AgentWarning::from_app_error(&error, Some(&reference))),
        }
    }
    warnings
}

fn conversation_from_agent_transcript(
    transcript: &agent::transcript::AgentTranscript,
    source: history::model::SourceKind,
) -> history::Conversation {
    let message_text = transcript
        .messages
        .iter()
        .map(|message| {
            message
                .parts
                .iter()
                .filter_map(agent::transcript::agent_part_search_text)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>();
    let preview: Arc<str> = message_text
        .iter()
        .take(3)
        .cloned()
        .collect::<Vec<_>>()
        .join(" ... ")
        .into();
    let preview_last = message_text
        .iter()
        .rev()
        .take(3)
        .cloned()
        .collect::<Vec<_>>()
        .join(" ... ");
    let full_text = message_text.join(" ");
    let timestamp = std::fs::metadata(&transcript.path)
        .and_then(|metadata| metadata.modified())
        .map(chrono::DateTime::<chrono::Local>::from)
        .unwrap_or_else(|_| chrono::Local::now());
    let semantic_route_text = history::semantic_route_text(&full_text, "");
    history::Conversation {
        source,
        // Fork: a Copilot log is `events.jsonl`; its session directory names it.
        session_id: history::sources::session_stem(&transcript.path)
            .map(std::borrow::Cow::into_owned)
            .unwrap_or_default(),
        path: transcript.path.clone(),
        index: 0,
        timestamp,
        preview: preview.clone(),
        preview_first: preview,
        preview_last: preview_last.into(),
        full_text: full_text.into(),
        own_text: "".into(),
        agent_search_text: Arc::from(""),
        semantic_route_text: semantic_route_text.into(),
        semantic_turns: Arc::new([]),
        semantic_turn_ranges: Vec::new(),
        project_name: None,
        project_path: None,
        cwd: None,
        cwds: Vec::new(),
        message_count: transcript.messages.len(),
        prompt_count: 0,
        tool_call_count: 0,
        parse_errors: Vec::new(),
        summary: transcript.summary.clone(),
        custom_title: transcript.custom_title.clone(),
        model: None,
        total_tokens: 0,
        duration_minutes: None,
        provenance: Default::default(),
        parent: None,
    }
}

fn transcript_warning(
    transcript: &agent::transcript::AgentTranscript,
    reference: &str,
) -> Option<AgentWarning> {
    transcript
        .malformed_warning_detail()
        .map(|detail| AgentWarning {
            kind: AgentWarningKind::MalformedTranscript,
            reference: Some(reference.to_string()),
            detail,
        })
}

fn target_error(error: AppError, resolved: &agent::refs::ResolvedConversation) -> AppError {
    match error {
        AppError::Agent(mut error) => {
            error.reference = Some(resolved.reference.canonical());
            error.into()
        }
        error => structured_agent_error(error),
    }
}

fn ensure_complete_compact_output(output: &str) -> Result<()> {
    if output.ends_with('\n') {
        Ok(())
    } else {
        Err(AgentError::new(
            AgentErrorKind::BudgetTooSmall,
            None,
            "output budget cannot fit a complete compact record; increase --budget",
        )
        .into())
    }
}

/// The timestamp a transcript is filtered on, matching how conversation
/// timestamps are derived. `None` when the file cannot be inspected, so callers
/// keep it rather than silently dropping it.
fn transcript_timestamp(path: &std::path::Path) -> Option<chrono::DateTime<chrono::Local>> {
    std::fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .map(chrono::DateTime::<chrono::Local>::from)
}

fn structured_agent_error(error: AppError) -> AppError {
    match error {
        // Not a protocol error: `Error: Semantic search cancelled` (K7).
        AppError::Agent(_) | AppError::SemanticSearchCancelled => error,
        AppError::SessionNotFound(reference) => AgentError::new(
            AgentErrorKind::NotFound,
            Some(&reference),
            "conversation was not found",
        )
        .into(),
        AppError::Json(error) => {
            AgentError::malformed_transcript(None, format!("failed to parse transcript: {error}"))
                .into()
        }
        AppError::Io(error) => AgentError::io(None, error.to_string()).into(),
        AppError::ConfigError(detail) => AgentError::invalid_ref("command", detail).into(),
        AppError::TimeFilter(error) => AgentError::out_of_range(Some("command"), error.to_string())
            .because(AgentErrorCause::TimeRange(error))
            .into(),
        error => AgentError::io(None, error.to_string()).into(),
    }
}

fn run_agent_semantic_search(
    service: &AgentService,
    request: &agent::search::AgentSearchRequest,
    conversations: &[history::Conversation],
    whole_history: Option<&[history::Conversation]>,
    keys: &[agent::refs::AgentConversationKey],
    indices: &[usize],
) -> Result<(agent::search::AgentSearchOutput, Vec<AgentWarning>)> {
    let inputs = agent_inputs_for_indices(conversations, keys, indices)?;
    let (semantic, warnings) =
        run_agent_semantic_hits(service, &request.query, &inputs, whole_history)?;
    let mut output = agent::search::run_global_semantic_search(request, &inputs, &semantic);
    attach_input_transcript_metadata(service, &mut output, &inputs);
    Ok((output, warnings))
}

fn attach_input_transcript_metadata(
    service: &AgentService,
    output: &mut agent::search::AgentSearchOutput,
    inputs: &[agent::search::AgentConversationInput<'_>],
) {
    let referenced = output
        .hits
        .iter()
        .chain(output.groups.iter().flat_map(|group| group.hits.iter()))
        .map(|hit| hit.conversation_ref.clone())
        .collect::<std::collections::HashSet<_>>();
    for input in inputs {
        if !referenced.contains(input.resolved.reference.canonical().as_str()) {
            continue;
        }
        if let Ok(transcript) = service.load_transcript(&input.resolved.key.path) {
            agent::search::attach_transcript_metadata(output, &input.resolved, &transcript);
        }
    }
}

/// `whole_history`: every conversation, if the search loaded them all.
fn run_agent_semantic_hits(
    service: &AgentService,
    query: &str,
    inputs: &[agent::search::AgentConversationInput<'_>],
    whole_history: Option<&[history::Conversation]>,
) -> Result<(Vec<semantic::types::SemanticHit>, Vec<AgentWarning>)> {
    let mut candidates = Vec::with_capacity(inputs.len().saturating_mul(2));
    for input in inputs {
        candidates.push(semantic::index::SemanticIndexCandidate {
            index: input.original_index,
            source: semantic::types::SemanticChunkSource::VisibleDialogue,
            conversation: std::sync::Arc::new(stripped_semantic_conversation(
                input.conversation,
                input.conversation.path.clone(),
                input.conversation.semantic_turns.to_vec(),
                input.conversation.semantic_turn_ranges.clone(),
            )),
        });
        if !input.conversation.semantic_turns.is_empty()
            && let Some(route) = agent_route_semantic_conversation(input.conversation)
        {
            candidates.push(semantic::index::SemanticIndexCandidate {
                index: input.original_index,
                source: semantic::types::SemanticChunkSource::AgentRoute,
                conversation: std::sync::Arc::new(route),
            });
        }
    }
    run_agent_semantic_hits_for_candidates(
        service,
        query,
        &candidates,
        semantic::types::MAX_GLOBAL_INTERACTIVE_PASSAGE_EMBEDDINGS,
        whole_history,
    )
    .map(|hits| (hits, Vec::new()))
}

pub fn agent_route_semantic_conversation(
    conversation: &history::Conversation,
) -> Option<history::Conversation> {
    let route_text = if conversation.semantic_route_text.is_empty() {
        conversation
            .custom_title
            .as_deref()
            .or(conversation.summary.as_deref())?
            .to_string()
    } else {
        conversation.semantic_route_text.to_string()
    };
    let file_name = conversation
        .path
        .file_name()
        .map(|name| format!("{}.agent-route-semantic", name.to_string_lossy()))?;
    Some(stripped_semantic_conversation(
        conversation,
        conversation.path.with_file_name(file_name),
        vec![route_text],
        vec![
            conversation
                .semantic_turn_ranges
                .first()
                .copied()
                .unwrap_or_else(|| agent::refs::MessageRange::single(1)),
        ],
    ))
}

fn stripped_semantic_conversation(
    conversation: &history::Conversation,
    path: PathBuf,
    semantic_turns: Vec<String>,
    semantic_turn_ranges: Vec<agent::refs::MessageRange>,
) -> history::Conversation {
    history::Conversation {
        source: conversation.source,
        session_id: conversation.session_id.clone(),
        path,
        index: conversation.index,
        timestamp: conversation.timestamp,
        preview: Arc::from(""),
        preview_first: Arc::from(""),
        preview_last: Arc::from(""),
        full_text: Arc::from(""),
        own_text: "".into(),
        agent_search_text: Arc::from(""),
        semantic_route_text: Arc::from(""),
        semantic_turns: semantic_turns.into(),
        semantic_turn_ranges,
        project_name: None,
        project_path: None,
        cwd: None,
        cwds: Vec::new(),
        message_count: conversation.message_count,
        prompt_count: conversation.prompt_count,
        tool_call_count: conversation.tool_call_count,
        parse_errors: Vec::new(),
        summary: None,
        custom_title: None,
        model: None,
        total_tokens: 0,
        duration_minutes: None,
        provenance: Default::default(),
        parent: None,
    }
}

fn run_agent_semantic_hits_for_candidates(
    service: &AgentService,
    query: &str,
    candidates: &[semantic::index::SemanticIndexCandidate],
    max_new_embeddings: usize,
    whole_history: Option<&[history::Conversation]>,
) -> Result<Vec<semantic::types::SemanticHit>> {
    let parsed = service.parse_query(query);
    let request = semantic::index::SemanticIndexRequest {
        query: parsed.semantic_text(),
        literal_filters: parsed.literals(),
        full_corpus: candidates,
        scope: candidates,
        corpus_version: 3,
        prewarm: false,
        include_chunk_hits: true,
    };
    service.check_cancelled()?;
    let cache_path = service.env.embedding_cache_file();
    let mut state = semantic::index::SemanticIndexState::of_env(&service.env);
    let mut embedder = service.create_embedder().map_err(|error| {
        AgentError::semantic_unavailable(format!("failed to initialize semantic search: {error}"))
    })?;
    // Checked between retrieval and embedding batches (K7).
    let cancellation = service.semantic_cancellation();
    let response = state
        .refresh_or_prewarm_with_budget(
            &request,
            embedder.as_mut(),
            &cancellation,
            Some(max_new_embeddings),
            |progress| service.notify(AgentNotice::SemanticProgress(progress)),
            semantic::cache::embedding_cache_writer(cache_path.clone()),
        )
        .map_err(|error| match error {
            AppError::SemanticSearchCancelled => error,
            error => {
                AgentError::semantic_unavailable(format!("semantic search failed: {error}")).into()
            }
        })?;
    if response.missing_chunk_count > 0 {
        let beyond_index = if service.index_coverage && max_new_embeddings == 0 {
            let missing = response.missing_chunk_count;
            service.count_beyond_index(candidates, missing, &state.cache, whole_history)?
        } else {
            0
        };
        service.notify(AgentNotice::UncachedPassages {
            count: response.missing_chunk_count,
            beyond_index,
            bounded_top_up: max_new_embeddings != 0,
        });
    }
    Ok(response.chunk_hits)
}

#[cfg(test)]
pub(crate) fn agent_semantic_candidates(
    inputs: &[agent::search::AgentConversationInput<'_>],
) -> (
    Vec<semantic::index::SemanticIndexCandidate>,
    Vec<AgentWarning>,
) {
    agent_semantic_candidates_with_loader(
        inputs,
        |path| agent::transcript::AgentTranscript::load(path),
        SemanticToolContent::All,
    )
}

#[cfg(test)]
pub(crate) fn agent_semantic_candidates_matching_tools(
    inputs: &[agent::search::AgentConversationInput<'_>],
    query: &str,
) -> (
    Vec<semantic::index::SemanticIndexCandidate>,
    Vec<AgentWarning>,
) {
    agent_semantic_candidates_with_loader(
        inputs,
        |path| agent::transcript::AgentTranscript::load(path),
        SemanticToolContent::MatchingQuery(query),
    )
}

#[cfg(test)]
fn agent_semantic_candidates_with_loader<'a>(
    inputs: &[agent::search::AgentConversationInput<'_>],
    load_transcript: impl Fn(&Path) -> Result<agent::transcript::AgentTranscript>,
    tool_content: SemanticToolContent<'a>,
) -> (
    Vec<semantic::index::SemanticIndexCandidate>,
    Vec<AgentWarning>,
) {
    let mut candidates = Vec::new();
    let mut warnings = Vec::new();
    for input in inputs {
        match load_transcript(&input.resolved.key.path) {
            Ok(transcript) => {
                if let Some(warning) =
                    transcript_warning(&transcript, &input.resolved.reference.canonical())
                {
                    warnings.push(warning);
                }
                push_agent_semantic_candidates(&mut candidates, input, &transcript, tool_content)
            }
            Err(error) => warnings.push(AgentWarning::from_app_error(
                &error,
                Some(&input.resolved.reference.canonical()),
            )),
        }
    }
    (candidates, warnings)
}

#[derive(Clone, Copy)]
enum SemanticToolContent<'a> {
    All,
    MatchingQuery(&'a str),
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum SemanticAgentPartKind {
    Dialogue,
    Tool,
    Thinking,
}

fn push_agent_semantic_candidates<'a>(
    candidates: &mut Vec<semantic::index::SemanticIndexCandidate>,
    input: &agent::search::AgentConversationInput<'_>,
    transcript: &agent::transcript::AgentTranscript,
    tool_content: SemanticToolContent<'a>,
) {
    for (subagents, kind, source) in [
        (
            false,
            SemanticAgentPartKind::Dialogue,
            semantic::types::SemanticChunkSource::VisibleDialogue,
        ),
        (
            false,
            SemanticAgentPartKind::Tool,
            semantic::types::SemanticChunkSource::AgentTool,
        ),
        (
            false,
            SemanticAgentPartKind::Thinking,
            semantic::types::SemanticChunkSource::AgentThinking,
        ),
        (
            true,
            SemanticAgentPartKind::Dialogue,
            semantic::types::SemanticChunkSource::AgentSubagentDialogue,
        ),
        (
            true,
            SemanticAgentPartKind::Tool,
            semantic::types::SemanticChunkSource::AgentSubagentTool,
        ),
        (
            true,
            SemanticAgentPartKind::Thinking,
            semantic::types::SemanticChunkSource::AgentSubagentThinking,
        ),
    ] {
        push_agent_semantic_candidate(
            candidates,
            input,
            transcript,
            subagents,
            kind,
            source,
            tool_content,
        );
    }
}

fn push_agent_semantic_candidate<'a>(
    candidates: &mut Vec<semantic::index::SemanticIndexCandidate>,
    input: &agent::search::AgentConversationInput<'_>,
    transcript: &agent::transcript::AgentTranscript,
    subagents: bool,
    kind: SemanticAgentPartKind,
    source: semantic::types::SemanticChunkSource,
    tool_content: SemanticToolContent<'a>,
) {
    let Some(conversation) = agent_semantic_conversation(
        input.conversation,
        transcript,
        subagents,
        kind,
        tool_content,
    ) else {
        return;
    };
    candidates.push(semantic::index::SemanticIndexCandidate {
        index: input.original_index,
        source,
        conversation: std::sync::Arc::new(conversation),
    });
}

fn agent_semantic_conversation<'a>(
    conversation: &history::Conversation,
    transcript: &agent::transcript::AgentTranscript,
    subagents: bool,
    kind: SemanticAgentPartKind,
    tool_content: SemanticToolContent<'a>,
) -> Option<history::Conversation> {
    let mut semantic_turns = Vec::new();
    let mut semantic_turn_ranges = Vec::new();
    for message in &transcript.messages {
        if message.parent_tool_use_id.is_some() != subagents {
            continue;
        }
        let role = match message.role {
            agent::transcript::AgentMessageRole::User => semantic::filter::SemanticTurnRole::User,
            agent::transcript::AgentMessageRole::Assistant => {
                semantic::filter::SemanticTurnRole::Assistant
            }
        };
        for part in &message.parts {
            let matches_kind = matches!(
                (kind, part),
                (
                    SemanticAgentPartKind::Dialogue,
                    agent::transcript::AgentMessagePart::Text { .. }
                ) | (
                    SemanticAgentPartKind::Tool,
                    agent::transcript::AgentMessagePart::ToolUse { .. }
                        | agent::transcript::AgentMessagePart::ToolResult { .. }
                ) | (
                    SemanticAgentPartKind::Thinking,
                    agent::transcript::AgentMessagePart::Thinking { .. }
                )
            );
            if !matches_kind {
                continue;
            }
            let texts = match (kind, part) {
                (SemanticAgentPartKind::Tool, part) => {
                    agent::transcript::agent_part_search_text(part)
                        .map(|text| semantic_tool_texts(&text, tool_content))
                        .unwrap_or_default()
                }
                _ => agent::transcript::agent_part_search_text(part)
                    .into_iter()
                    .collect(),
            };
            for text in texts {
                if let Some(turn) = semantic::filter::filter_turn(role, &text) {
                    semantic_turns.push(turn);
                    semantic_turn_ranges.push(agent::refs::MessageRange::single(message.ordinal));
                }
            }
        }
    }
    if semantic_turns.is_empty() {
        return None;
    }
    let mut conversation = conversation.clone();
    let scope = if subagents { "subagent" } else { "main" };
    let content = match kind {
        SemanticAgentPartKind::Dialogue => "dialogue",
        SemanticAgentPartKind::Tool => "tool",
        SemanticAgentPartKind::Thinking => "thinking",
    };
    let file_name = conversation.path.file_name().map(|name| {
        format!(
            "{}.agent-{scope}-{content}-semantic",
            name.to_string_lossy()
        )
    })?;
    conversation.path = conversation.path.with_file_name(file_name);
    conversation.semantic_turns = semantic_turns.into();
    conversation.semantic_turn_ranges = semantic_turn_ranges;
    Some(conversation)
}

fn semantic_tool_texts(text: &str, tool_content: SemanticToolContent<'_>) -> Vec<String> {
    let segments = stable_text_segments(text, semantic::types::DEFAULT_CHUNK_TARGET_CHARS);
    match tool_content {
        SemanticToolContent::All => segments,
        SemanticToolContent::MatchingQuery(query) => {
            let terms = semantic_tool_query_terms(query);
            let required_matches = if terms.len() >= 3 { 2 } else { 1 };
            segments
                .into_iter()
                .filter_map(|segment| {
                    let matches = semantic_tool_text_match_count(&segment, &terms);
                    (matches >= required_matches).then_some((matches, segment))
                })
                .max_by_key(|(matches, _)| *matches)
                .map(|(_, segment)| vec![segment])
                .unwrap_or_default()
        }
    }
}

fn semantic_tool_text_match_count(text: &str, terms: &[String]) -> usize {
    let normalized = normalize_semantic_tool_text(text);
    terms
        .iter()
        .filter(|term| crate::text_match::contains_prefix_match(&normalized, term))
        .count()
}

fn normalize_semantic_tool_text(text: &str) -> String {
    let mut expanded = String::with_capacity(text.len());
    let mut previous_was_lowercase = false;
    for ch in text.chars() {
        if previous_was_lowercase && ch.is_uppercase() {
            expanded.push(' ');
        }
        expanded.push(ch);
        previous_was_lowercase = ch.is_lowercase();
    }
    crate::text_match::normalize_for_search(&expanded)
}

fn semantic_tool_query_terms(query: &str) -> Vec<String> {
    const STOP_WORDS: &[&str] = &[
        "after", "all", "an", "and", "are", "as", "at", "be", "before", "but", "by", "can", "do",
        "does", "for", "from", "has", "have", "how", "if", "in", "is", "it", "its", "my", "no",
        "not", "of", "on", "or", "our", "so", "than", "that", "the", "them", "then", "they",
        "this", "to", "up", "was", "we", "what", "when", "where", "which", "why", "with", "would",
        "you", "your",
    ];

    normalize_semantic_tool_text(query)
        .split_whitespace()
        .map(|term| term.trim_matches(|ch: char| !ch.is_alphanumeric()))
        .filter(|term| term.chars().count() >= 2)
        .filter(|term| !STOP_WORDS.contains(term))
        .map(str::to_string)
        .collect::<std::collections::HashSet<_>>()
        .into_iter()
        .collect()
}

fn stable_text_segments(mut text: &str, max_bytes: usize) -> Vec<String> {
    let mut segments = Vec::new();
    while !text.is_empty() {
        let mut end = text.len().min(max_bytes);
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        if end == 0 {
            end = text
                .char_indices()
                .nth(1)
                .map_or(text.len(), |(index, _)| index);
        }
        segments.push(text[..end].to_string());
        text = &text[end..];
    }
    segments
}

/// What a semantic or hybrid search within `conversation` ranks.
fn agent_within_candidates(
    conversation: &history::Conversation,
    resolved: &agent::refs::ResolvedConversation,
    transcript: &agent::transcript::AgentTranscript,
    tool_content: SemanticToolContent<'_>,
) -> Vec<semantic::index::SemanticIndexCandidate> {
    let input = agent::search::AgentConversationInput {
        conversation,
        resolved: resolved.clone(),
        original_index: 0,
    };
    let mut candidates = Vec::new();
    push_agent_semantic_candidates(&mut candidates, &input, transcript, tool_content);
    candidates
}

/// [`run_agent_semantic_hits_for_candidates`] without a limit: while passages
/// are missing, `partial` gets the hits among those embedded so far, at once
/// and after slices of embedding.
fn index_agent_candidates(
    service: &AgentService,
    query: &str,
    candidates: &[semantic::index::SemanticIndexCandidate],
    partial: &mut dyn FnMut(&[semantic::types::SemanticHit]),
) -> Result<Vec<semantic::types::SemanticHit>> {
    use semantic::types::DEFAULT_EMBEDDING_BATCH_SIZE;
    use std::time::{Duration, Instant};
    /// How long a slice should take: the progress moves and a cancel is
    /// noticed between slices.
    const SLICE_TARGET: Duration = Duration::from_secs(1);
    const FIRST_SLICE: usize = DEFAULT_EMBEDDING_BATCH_SIZE / 4;
    /// The rows a person reads do not move more often than this.
    const PARTIAL_INTERVAL: Duration = Duration::from_secs(3);
    const SAVE_INTERVAL: Duration = Duration::from_secs(30);
    /// Giving the last write up would lose what was embedded.
    const LAST_SAVE_WAIT: Duration = Duration::from_secs(10);

    let parsed = service.parse_query(query);
    let request = semantic::index::SemanticIndexRequest {
        query: parsed.semantic_text(),
        literal_filters: parsed.literals(),
        full_corpus: candidates,
        scope: candidates,
        corpus_version: 3,
        prewarm: false,
        include_chunk_hits: true,
    };
    service.check_cancelled()?;
    let cache_path = service.env.embedding_cache_file();
    let mut state = semantic::index::SemanticIndexState::of_env(&service.env);
    let mut embedder = service.create_embedder().map_err(|error| {
        AgentError::semantic_unavailable(format!("failed to initialize semantic search: {error}"))
    })?;
    let cancellation = service.semantic_cancellation();
    let failed = |error| match error {
        AppError::SemanticSearchCancelled => error,
        error => {
            AgentError::semantic_unavailable(format!("semantic search failed: {error}")).into()
        }
    };
    let first = state
        .refresh_or_prewarm_with_budget(
            &request,
            embedder.as_mut(),
            &cancellation,
            Some(0),
            |_| {},
            |_| {},
        )
        .map_err(failed)?;
    if first.missing_chunk_count == 0 {
        return Ok(first.chunk_hits);
    }
    let progress = |completed: usize, total: usize| {
        service.report(&AgentNotice::SemanticProgress(
            SemanticIndexProgress::Embedding { completed, total },
        ));
    };
    progress(0, first.missing_chunk_count);
    partial(&first.chunk_hits);
    semantic::fastembed::lower_background_thread_priority();

    let save = |cache: &semantic::types::EmbeddingCache, wait: Duration| {
        cache_path
            .as_deref()
            .is_none_or(|path| semantic::cache::write_embedding_cache_locked(cache, path, wait))
    };
    let mut completed = 0;
    let mut budget = FIRST_SLICE;
    let mut last_save = Instant::now();
    let mut unsaved = false;
    let mut last_partial: Option<Instant> = None;
    let mut hits = || -> Result<Vec<semantic::types::SemanticHit>> {
        loop {
            let started = Instant::now();
            let slice = state.index_slice(
                &request,
                embedder.as_mut(),
                &cancellation,
                budget,
                |cache| {
                    unsaved = true;
                    if last_save.elapsed() >= SAVE_INTERVAL
                        && save(cache, semantic::cache::CACHE_LOCK_WAIT)
                    {
                        last_save = Instant::now();
                        unsaved = false;
                    }
                },
            )?;
            completed += slice.embedded_chunk_count;
            progress(completed, completed + slice.missing_chunk_count);
            let done = slice.missing_chunk_count == 0;
            budget = next_slice(
                budget,
                slice.embedded_chunk_count,
                started.elapsed(),
                SLICE_TARGET,
            );
            if !done && last_partial.is_some_and(|at| at.elapsed() < PARTIAL_INTERVAL) {
                continue;
            }
            let ranked =
                state.rank_refreshed(&request, embedder.as_mut(), &cancellation, |_| {})?;
            if done {
                return Ok(ranked.chunk_hits);
            }
            partial(&ranked.chunk_hits);
            last_partial = Some(Instant::now());
        }
    };
    let hits = hits();
    if unsaved {
        save(&state.cache, LAST_SAVE_WAIT);
    }
    hits.map_err(failed)
}

/// Passages for the next slice so that it takes about `target`, from the
/// `embedded` passages the last one took `elapsed` for.
fn next_slice(
    budget: usize,
    embedded: usize,
    elapsed: std::time::Duration,
    target: std::time::Duration,
) -> usize {
    if embedded == 0 || elapsed.is_zero() {
        return budget;
    }
    let per_second = embedded as f64 / elapsed.as_secs_f64();
    ((per_second * target.as_secs_f64()) as usize).clamp(8, 1024)
}

fn agent_inputs_for_indices<'a>(
    conversations: &'a [history::Conversation],
    keys: &[agent::refs::AgentConversationKey],
    indices: &[usize],
) -> Result<Vec<agent::search::AgentConversationInput<'a>>> {
    let resolved_by_path = agent::refs::resolved_conversations_for_keys(keys)
        .into_iter()
        .map(|resolved| (resolved.key.path.clone(), resolved))
        .collect::<std::collections::HashMap<_, _>>();
    indices
        .iter()
        .filter_map(|index| {
            let conversation = conversations.get(*index)?;
            let resolved = resolved_by_path.get(&conversation.path)?;
            Some(Ok(agent::search::AgentConversationInput {
                conversation,
                resolved: resolved.clone(),
                original_index: *index,
            }))
        })
        .collect()
}

impl AgentService {
    #[cfg(test)]
    pub(crate) fn run_read(
        &self,
        args: &AgentReadArgs,
        keys: Option<&[agent::refs::AgentConversationKey]>,
    ) -> Result<String> {
        self.serve_read(args, keys).map(|served| served.text)
    }

    fn serve_read(
        &self,
        args: &AgentReadArgs,
        keys: Option<&[agent::refs::AgentConversationKey]>,
    ) -> Result<Served> {
        let discovered;
        let keys = match keys {
            Some(keys) => keys,
            None => {
                discovered = discover_agent_keys(&self.env, None, None, true)?.0;
                &discovered
            }
        };
        let agent_config = self.agent_config();
        let (mut resolved_refs, focus) = resolve_agent_read_args(&self.env, args, Some(keys))?;
        let options = agent_protocol_options(
            args.output.no_budget,
            args.output.budget,
            args.output.tools,
            args.output.tool_results,
            args.output.thinking,
            args.output.subagents,
            &agent_config,
        );
        let transcripts = resolved_refs
            .iter()
            .map(|(_, resolved)| {
                self.load_transcript(&resolved.key.path)
                    .map_err(|error| target_error(error, resolved))
            })
            .collect::<Result<Vec<_>>>()?;
        if let Some(anchor) = args.anchor.as_deref() {
            let ordinal = transcripts[0].resolve_anchor(&resolved_refs[0].1, anchor)?;
            resolved_refs[0].0.range = Some(agent::refs::MessageRange::single(ordinal));
        }
        let requests = resolved_refs
            .iter()
            .zip(transcripts.iter())
            .map(
                |((read_ref, resolved), transcript)| agent::protocol::ReadRequest {
                    resolved,
                    transcript,
                    range: read_ref.range,
                },
            )
            .collect::<Vec<_>>();
        let protocol_focus = focus
            .map(|focus| -> Result<agent::protocol::ProtocolFocus> {
                let conversation_full_ref = focus
                    .conversation
                    .as_ref()
                    .map(|conversation| {
                        agent::refs::resolve_conversation_ref(keys, conversation)
                            .map(|resolved| resolved.reference.full_ref())
                    })
                    .transpose()?;
                Ok(agent::protocol::ProtocolFocus {
                    conversation_full_ref,
                    range: focus.range,
                })
            })
            .transpose()?;
        let slice = if let Some(range) = args.lines {
            Some(agent::protocol::ReadSlice::Lines(range))
        } else {
            args.match_query
                .as_ref()
                .map(|query| agent::protocol::ReadSlice::Match {
                    query: query.clone(),
                    context: args.context,
                })
        };
        let warnings = resolved_refs
            .iter()
            .zip(transcripts.iter())
            .filter_map(|((_, resolved), transcript)| {
                transcript_warning(transcript, &resolved.reference.canonical())
            })
            .collect::<Vec<_>>();
        let read_error = |error| match resolved_refs.first() {
            Some((_, resolved)) => target_error(error, resolved),
            None => structured_agent_error(error),
        };
        let text = agent::protocol::format_read_with_warnings(
            &requests,
            protocol_focus.clone(),
            slice.as_ref(),
            options,
            &warnings,
        )
        .map_err(read_error)?;
        let messages = agent::protocol::read_messages(
            &requests,
            protocol_focus.as_ref(),
            slice.as_ref(),
            options,
        )
        .map_err(read_error)?;
        let mut conversations: Vec<AgentConversationInfo> = Vec::new();
        for (_, resolved) in &resolved_refs {
            let info = AgentConversationInfo::from(resolved);
            if !conversations.contains(&info) {
                conversations.push(info);
            }
        }
        Ok(Served {
            text,
            result: AgentResult::Read(AgentReadResult {
                conversations,
                messages,
                focus: protocol_focus,
                slice,
                options,
            }),
            warnings,
        })
    }

    #[cfg(test)]
    pub(crate) fn run_outline(
        &self,
        args: &AgentOutlineArgs,
        keys: Option<&[agent::refs::AgentConversationKey]>,
    ) -> Result<String> {
        self.serve_outline(args, keys).map(|served| served.text)
    }

    fn serve_outline(
        &self,
        args: &AgentOutlineArgs,
        keys: Option<&[agent::refs::AgentConversationKey]>,
    ) -> Result<Served> {
        let discovered;
        let keys = match keys {
            Some(keys) => keys,
            None => {
                discovered = discover_agent_keys(&self.env, None, None, true)?.0;
                &discovered
            }
        };
        let agent_config = self.agent_config();
        let resolved = resolve_agent_conversation_arg(&self.env, &args.conversation, Some(keys))?;
        let transcript = self
            .load_transcript(&resolved.key.path)
            .map_err(|error| target_error(error, &resolved))?;
        let warnings: Vec<AgentWarning> =
            transcript_warning(&transcript, &resolved.reference.canonical())
                .into_iter()
                .collect();
        let options = agent_protocol_options(
            args.output.no_budget,
            args.output.budget,
            args.output.tools,
            args.output.tool_results,
            args.output.thinking,
            args.output.subagents,
            &agent_config,
        );
        let text = agent::protocol::format_outline_with_warnings(
            &resolved,
            &transcript,
            options,
            &warnings,
        );
        let (items, visible_messages) =
            agent::protocol::outline_items(&resolved, &transcript, options);
        Ok(Served {
            text,
            result: AgentResult::Outline(AgentOutlineResult {
                conversation: AgentConversationInfo::from(&resolved),
                items,
                total_messages: transcript.messages.len(),
                visible_messages,
                options,
            }),
            warnings,
        })
    }
}

pub(crate) fn resolve_agent_read_args(
    env: &HistoryEnv,
    args: &AgentReadArgs,
    keys: Option<&[agent::refs::AgentConversationKey]>,
) -> Result<(ResolvedReadRefs, Option<agent::refs::FocusRef>)> {
    let refs = args
        .refs
        .iter()
        .map(|reference| agent::refs::parse_read_ref(reference))
        .collect::<Result<Vec<_>>>()?;
    if args.anchor.is_some() && (refs.len() != 1 || refs[0].range.is_some()) {
        return Err(AgentError::invalid_ref(
            "command",
            "--anchor requires exactly one conversation ref without an mN range",
        )
        .because(AgentErrorCause::AnchorNeedsOneConversation)
        .into());
    }
    if (args.lines.is_some() || args.match_query.is_some())
        && (refs.len() != 1
            || (!refs[0].range.is_some_and(|range| range.start == range.end)
                && args.anchor.is_none()))
    {
        return Err(AgentError::invalid_ref(
            "command",
            "--lines and --match require exactly one single-message ref such as ch_...:m7",
        )
        .because(AgentErrorCause::SliceNeedsOneMessage)
        .into());
    }
    let loaded_keys;
    let keys = if let Some(keys) = keys {
        keys
    } else {
        let conversations =
            crate::store::load_conversations(env, false, None, crate::store::Contents::Cards)?;
        loaded_keys = agent::refs::conversation_keys_from_conversations(env, &conversations)?;
        &loaded_keys
    };
    let resolved_refs = refs
        .iter()
        .map(|reference| {
            agent::refs::resolve_conversation_ref(keys, &reference.conversation)
                .map(|resolved| (reference.clone(), resolved))
        })
        .collect::<Result<Vec<_>>>()?;
    let focus = args
        .focus
        .as_deref()
        .map(agent::refs::parse_focus_ref)
        .transpose()
        .map_err(error_in_focus)?;
    if let Some(focus) = &focus {
        let focus_conversation = focus
            .conversation
            .as_ref()
            .map(|conversation| agent::refs::resolve_conversation_ref(keys, conversation))
            .transpose()
            .map_err(error_in_focus)?;
        agent::refs::validate_resolved_focus_in_ranges(
            &resolved_refs,
            focus,
            focus_conversation.as_ref(),
        )?;
    }
    Ok((resolved_refs, focus))
}

fn error_in_focus(error: AppError) -> AppError {
    match error {
        AppError::Agent(mut error) => {
            let cause = error.cause.take();
            error.because(AgentErrorCause::Focus(cause)).into()
        }
        error => error,
    }
}

fn agent_protocol_options(
    no_budget: bool,
    budget: Option<usize>,
    tools: bool,
    tool_results: bool,
    thinking: bool,
    subagents: bool,
    config: &AgentConfig,
) -> agent::protocol::ProtocolOptions {
    agent::protocol::ProtocolOptions {
        budget: configured_budget(no_budget, budget, config.output_chars),
        tools: configured_visibility(tools, config.tools),
        tool_results: configured_visibility(tool_results, config.tool_results),
        thinking: configured_visibility(thinking, config.thinking),
        subagents: configured_visibility(subagents, config.subagents),
    }
}

fn lexically_rank_scoped(
    conversations: &[history::Conversation],
    query: &ParsedQuery,
    scoped: &[usize],
) -> Vec<usize> {
    let searchable = search::precompute_agent_search_text(conversations);
    let ranked_all = search::agent_search(conversations, &searchable, query, chrono::Local::now());
    let scoped_set = scoped
        .iter()
        .copied()
        .collect::<std::collections::HashSet<_>>();
    ranked_all
        .into_iter()
        .filter(|index| scoped_set.contains(index))
        .collect()
}

pub(crate) fn resolve_agent_conversation_arg(
    env: &HistoryEnv,
    reference: &str,
    keys: Option<&[agent::refs::AgentConversationKey]>,
) -> Result<agent::refs::ResolvedConversation> {
    let loaded_keys;
    let keys = if let Some(keys) = keys {
        keys
    } else {
        let conversations =
            crate::store::load_conversations(env, false, None, crate::store::Contents::Cards)?;
        loaded_keys = agent::refs::conversation_keys_from_conversations(env, &conversations)?;
        &loaded_keys
    };
    agent::refs::resolve_conversation_ref(keys, reference)
}

#[cfg(test)]
pub(crate) fn run_agent_read(
    args: &AgentReadArgs,
    keys: Option<&[agent::refs::AgentConversationKey]>,
) -> Result<String> {
    AgentService::default().run_read(args, keys)
}

#[cfg(test)]
pub(crate) fn run_agent_outline(
    args: &AgentOutlineArgs,
    keys: Option<&[agent::refs::AgentConversationKey]>,
) -> Result<String> {
    AgentService::default().run_outline(args, keys)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::args::AgentOutputFlags;
    use crate::agent::test_support::user_jsonl_line;
    use crate::config;

    fn output_flags() -> AgentOutputFlags {
        AgentOutputFlags {
            budget: Some(6000),
            no_budget: false,
            tools: false,
            tool_results: false,
            thinking: false,
            subagents: false,
        }
    }

    fn read_args(reference: String) -> AgentReadArgs {
        AgentReadArgs {
            refs: vec![reference],
            anchor: None,
            focus: None,
            lines: None,
            match_query: None,
            context: 3,
            output: output_flags(),
        }
    }

    #[test]
    fn agent_route_uses_compact_precomputed_text() {
        let mut conversation = crate::semantic::test_fixtures::SemanticConversationFixture::new(
            "/tmp/session.jsonl",
            ["dialogue that should not be copied into the route"],
        )
        .with_title("Align step calibration and treadmill UX")
        .with_summary(Some(
            "Calibrate automatic counting across treadmill sessions",
        ))
        .build();
        conversation.full_text =
            "calibration isolation and per-device capability memory from bounded tool evidence"
                .to_string()
                .into();
        conversation.semantic_route_text =
            history::semantic_route_text(&conversation.full_text, "").into();

        let route = agent_route_semantic_conversation(&conversation).unwrap();

        assert_eq!(route.semantic_turns.len(), 1);
        assert!(route.semantic_turns[0].chars().count() <= 1_805);
        assert!(route.semantic_turns[0].contains("per-device capability memory"));
        assert_eq!(
            route.semantic_turn_ranges,
            conversation.semantic_turn_ranges[..1]
        );
        assert!(
            route
                .path
                .to_string_lossy()
                .ends_with("session.jsonl.agent-route-semantic")
        );
        assert!(!route.semantic_turns[0].contains("should not be copied"));
    }

    #[test]
    fn anchor_read_resolves_message_after_unrelated_prefix() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("session.jsonl");
        std::fs::write(
            &path,
            [user_jsonl_line("unrelated"), user_jsonl_line("target")].join("\n"),
        )
        .unwrap();
        let key = agent::refs::AgentConversationKey::new("project", "session.jsonl", path);
        let resolved = agent::refs::resolved_conversation_for_key(std::slice::from_ref(&key), &key);
        let transcript = agent::transcript::AgentTranscript::load(&resolved.key.path).unwrap();
        let anchor = transcript.message_anchor(&resolved, &transcript.messages[1]);
        let mut args = read_args(resolved.reference.canonical());
        args.anchor = Some(anchor.clone());

        let output = AgentService::default()
            .run_read(&args, Some(std::slice::from_ref(&key)))
            .unwrap();

        assert!(output.contains("message m2 role=user"));
        assert!(output.contains(&format!("anchor={anchor}")));
        assert!(output.contains("| target\n"));
        assert!(!output.contains("| unrelated\n"));
    }

    #[test]
    fn agent_mode_ignores_tui_semantic_search() {
        let config: config::ConfigFile = toml::from_str(
            r#"
[search]
mode = "lexical"
[tui]
semantic_search = true
"#,
        )
        .unwrap();
        let search_config = config.search.unwrap_or_default();

        assert_eq!(
            agent::search::effective_agent_mode("needle", None, search_config.mode, None),
            SearchMode::Lexical
        );
    }

    #[test]
    fn agent_config_overrides_general_search_mode() {
        let config: config::ConfigFile = toml::from_str(
            r#"
[search]
mode = "lexical"
[agent]
mode = "hybrid"
"#,
        )
        .unwrap();

        assert_eq!(
            config.agent.unwrap().mode.or(config.search.unwrap().mode),
            Some(SearchMode::Hybrid)
        );
    }

    #[test]
    fn explicit_agent_values_override_agent_defaults() {
        assert_eq!(configured_usize(Some(7), 10, Some(12)), 7);
        assert_eq!(configured_usize(None, 10, Some(12)), 12);
        assert_eq!(configured_budget(false, Some(6000), Some(9000)), Some(6000));
        assert_eq!(configured_budget(false, None, Some(9000)), Some(9000));
        assert_eq!(configured_budget(true, Some(6000), Some(9000)), None);
    }

    #[test]
    fn invocation_cache_reuses_loaded_target_transcript() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("session.jsonl");
        std::fs::write(&path, user_jsonl_line("cached message")).unwrap();
        let key = agent::refs::AgentConversationKey::new("project", "session.jsonl", path.clone());
        let reference = key.conversation_ref().canonical();
        let args = AgentReadArgs {
            refs: vec![format!("{reference}:m1")],
            anchor: None,
            focus: None,
            lines: None,
            match_query: None,
            context: 3,
            output: output_flags(),
        };
        let service = AgentService::default();

        assert!(
            service
                .run_read(&args, Some(std::slice::from_ref(&key)))
                .is_ok()
        );
        std::fs::write(&path, "{malformed").unwrap();
        let output = service
            .run_read(&args, Some(std::slice::from_ref(&key)))
            .unwrap();

        assert!(output.contains("cached message"));
        assert_eq!(service.transcript_parse_count.get(), 1);
    }

    #[test]
    fn partial_target_reports_structured_warning_and_stable_ordinals() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("session.jsonl");
        std::fs::write(
            &path,
            [
                user_jsonl_line("first"),
                "{malformed".to_string(),
                user_jsonl_line("third"),
            ]
            .join("\n"),
        )
        .unwrap();
        let key = agent::refs::AgentConversationKey::new("project", "session.jsonl", path);
        let reference = key.conversation_ref().canonical();
        let args = AgentOutlineArgs {
            conversation: reference.clone(),
            output: output_flags(),
        };

        let output = AgentService::default()
            .run_outline(&args, Some(std::slice::from_ref(&key)))
            .unwrap();

        assert!(output.contains("warnings=1"));
        assert!(output.contains("kind=malformed-transcript"));
        assert!(output.contains("lines%202"));
        assert!(output.contains("m1 role=user"));
        assert!(output.contains("m2 role=user"));
    }

    #[test]
    fn malformed_target_is_a_typed_service_failure() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("session.jsonl");
        std::fs::write(&path, "{malformed").unwrap();
        let key = agent::refs::AgentConversationKey::new("project", "session.jsonl", path);
        let reference = key.conversation_ref().canonical();
        let args = AgentOutlineArgs {
            conversation: reference.clone(),
            output: output_flags(),
        };

        let error = AgentService::default()
            .run_outline(&args, Some(std::slice::from_ref(&key)))
            .unwrap_err();
        let AppError::Agent(error) = error else {
            panic!("expected typed agent error");
        };
        assert_eq!(error.kind, AgentErrorKind::MalformedTranscript);
        assert_eq!(error.reference.as_deref(), Some(reference.as_str()));
    }

    fn pi_session_with_cwd(path: &Path, cwd: &Path) {
        let header = serde_json::json!({
            "type": "session",
            "id": "local_scope_id",
            "timestamp": "2024-01-01T00:00:00.000Z",
            "cwd": cwd,
        });
        let user = r#"{"type":"message","timestamp":"2024-01-01T00:01:00.000Z","message":{"role":"user","content":"local question","timestamp":1704067260000}}"#;
        std::fs::write(path, format!("{header}\n{user}\n")).unwrap();
    }

    #[test]
    fn local_key_discovery_matches_pi_sessions_by_workspace_directory() {
        // W1: upstream re-encoded the canonicalized cwd, which on Windows
        // (`\\?\C:\...`) never matched and dropped every local Pi session.
        let home = tempfile::tempdir().unwrap();
        let sessions = home.path().join("pi-sessions");
        let workspace = home.path().join("workspace");
        let elsewhere = home.path().join("elsewhere");
        let claude_projects = home.path().join(".claude").join("projects");
        for dir in [&sessions, &workspace, &elsewhere, &claude_projects] {
            std::fs::create_dir_all(dir).unwrap();
        }
        pi_session_with_cwd(&sessions.join("local.jsonl"), &workspace);
        let env = HistoryEnv::sandbox(home.path())
            .with_pi_session_dir(&sessions)
            .with_workspace(&workspace);

        // The flat session directory feeds both the Pi and the OMP discovery
        // (upstream behavior), so the same file may yield one key per source.
        let (local, _) = discover_agent_keys(
            &env,
            history::Workspace::of_env(&env).unwrap().as_ref(),
            None,
            false,
        )
        .unwrap();
        assert!(
            local
                .iter()
                .any(|key| key.source == history::model::SourceKind::Pi
                    && key.session_id == "local_scope_id"),
            "{local:?}"
        );

        let at = |dir: &Path| {
            history::Workspace::new(&crate::env::WorkspaceScope::new(dir).unwrap(), None)
        };
        let (keys, _) = discover_agent_keys(&env, Some(&at(&elsewhere)), None, false).unwrap();
        assert!(keys.is_empty(), "{keys:?}");
        let (keys, _) =
            discover_agent_keys(&env, Some(&at(&workspace.join("sub"))), None, false).unwrap();
        assert!(keys.is_empty(), "{keys:?}");
        // Upstream 82b355a: a workspace above the session's folder takes it in.
        let (above, _) = discover_agent_keys(&env, Some(&at(home.path())), None, false).unwrap();
        assert_eq!(above, local);

        let (global, _) = discover_agent_keys(&env, None, None, false).unwrap();
        assert_eq!(global, local);
    }

    #[test]
    fn key_discovery_finds_copilot_sessions_and_narrows_them_by_workspace() {
        let home = tempfile::tempdir().unwrap();
        let workspace = home.path().join("workspace");
        let elsewhere = home.path().join("elsewhere");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        let root =
            crate::history::sources::copilot::tests::root_copy(&home.path().join(".copilot"));
        // The fixtures' working directory `/work/demo` is no real folder:
        // move the first session into the workspace.
        let plain = "0c0a0000-0000-4000-8000-000000000001";
        let log = root.join(plain).join("events.jsonl");
        let cwd = serde_json::to_string(&workspace.to_string_lossy()).unwrap();
        let text = std::fs::read_to_string(&log)
            .unwrap()
            .replace("\"/work/demo\"", &cwd);
        std::fs::write(&log, text).unwrap();
        let env = HistoryEnv::sandbox(home.path());
        // Without a Claude projects root an empty key set is an error.
        std::fs::create_dir_all(env.claude_projects_root().unwrap()).unwrap();

        let copilot = |keys: &[agent::refs::AgentConversationKey]| {
            let mut ids: Vec<String> = keys
                .iter()
                .filter(|key| key.source == history::model::SourceKind::Copilot)
                .map(|key| key.session_id.clone())
                .collect();
            ids.sort();
            ids
        };
        let (all, _) = discover_agent_keys(&env, None, None, false).unwrap();
        assert_eq!(copilot(&all).len(), 4, "{all:?}");

        let at = |dir: &Path| {
            history::Workspace::new(&crate::env::WorkspaceScope::new(dir).unwrap(), None)
        };
        let (inside, _) = discover_agent_keys(&env, Some(&at(&workspace)), None, false).unwrap();
        assert_eq!(copilot(&inside), [plain]);
        let (outside, _) = discover_agent_keys(&env, Some(&at(&elsewhere)), None, false).unwrap();
        assert!(copilot(&outside).is_empty(), "{outside:?}");
    }

    #[test]
    fn local_search_without_a_workspace_is_a_command_error() {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join(".claude").join("projects").join("-tmp-p");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("s.jsonl"), user_jsonl_line("needle")).unwrap();
        let env = HistoryEnv::sandbox(home.path());
        let request = AgentRequest::Search(AgentSearchArgs {
            local: true,
            ..AgentSearchArgs::new("needle")
        });
        let error = execute_text(&env, &ConfigFile::default(), request.clone()).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("local%20agent%20search%20requires%20a%20current%20project"),
            "{error}"
        );

        let response = execute(&env, &ConfigFile::default(), request);
        assert!(!response.is_success());
        assert_eq!(response.exit_code, 1);
        assert_eq!(response.stderr, error.to_string());
        assert_eq!(response.text(), response.stderr);
        assert!(response.stdout.is_empty() && response.result.is_none());
        let agent_error = response.error.unwrap();
        assert_eq!(
            agent::diagnostic::format_error(&agent_error),
            response.stderr
        );
    }

    /// Deterministic offline embedder: every text maps to the same vector.
    struct ConstantEmbedder;

    impl SemanticEmbedder for ConstantEmbedder {
        fn embed_passages(&mut self, passages: &[String]) -> Result<Vec<Vec<f32>>> {
            Ok(passages.iter().map(|_| vec![1.0, 0.0]).collect())
        }

        fn embed_query(&mut self, _query: &str) -> Result<Option<Vec<f32>>> {
            Ok(Some(vec![1.0, 0.0]))
        }
    }

    struct FailingEmbedder;

    impl SemanticEmbedder for FailingEmbedder {
        fn embed_passages(&mut self, _passages: &[String]) -> Result<Vec<Vec<f32>>> {
            Err(AppError::ConfigError("fake embedder offline".to_string()))
        }

        fn embed_query(&mut self, _query: &str) -> Result<Option<Vec<f32>>> {
            Err(AppError::ConfigError("fake embedder offline".to_string()))
        }
    }

    const SEMANTIC_UUID: &str = "12345678-1234-4234-9234-123456789abc";

    fn semantic_sandbox() -> (tempfile::TempDir, HistoryEnv) {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join(".claude").join("projects").join("-tmp-p");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join(format!("{SEMANTIC_UUID}.jsonl")),
            [
                user_jsonl_line("semantic needle question"),
                crate::agent::test_support::assistant_jsonl_line("semantic needle answer"),
            ]
            .join("\n"),
        )
        .unwrap();
        let env = HistoryEnv::sandbox(home.path());
        (home, env)
    }

    fn semantic_within() -> AgentRequest {
        let mut within = AgentWithinArgs::new(SEMANTIC_UUID, "semantic needle");
        within.search_mode.semantic = true;
        AgentRequest::Within(within)
    }

    #[test]
    fn semantic_requests_use_the_injected_embedder_and_report_notices() {
        let (_home, env) = semantic_sandbox();
        let created = std::rc::Rc::new(std::cell::Cell::new(0));
        let counter = std::rc::Rc::clone(&created);
        let streamed = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = std::rc::Rc::clone(&streamed);
        let mut service = AgentService::new(env.clone(), ConfigFile::default())
            .with_embedder_factory(Box::new(move || {
                counter.set(counter.get() + 1);
                Ok(Box::new(ConstantEmbedder))
            }))
            .with_notice_sink(Box::new(move |notice| {
                sink.borrow_mut().push(notice.clone())
            }));

        let output = service.execute(semantic_within()).unwrap();

        assert!(
            output.starts_with("protocol agent-within mode=semantic"),
            "{output}"
        );
        assert_eq!(created.get(), 1);
        let notices = service.take_notices();
        assert!(
            notices
                .iter()
                .any(|notice| matches!(notice, AgentNotice::SemanticProgress(_))),
            "{notices:?}"
        );
        assert_eq!(*streamed.borrow(), notices);
        assert!(service.take_notices().is_empty());
        // The bounded top-up cached the passages inside the sandbox; no model
        // was downloaded.
        assert!(env.embedding_cache_file().unwrap().is_file());
        assert!(!env.semantic_model_dir().unwrap().exists());
    }

    /// Every search of the protocol, in every mode: the headless subcommand
    /// ([`execute`]) keeps smart case, the GUI's service ignores letter case.
    #[test]
    fn literals_use_smart_case_unless_the_service_ignores_letter_case() {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join(".claude").join("projects").join("-tmp-p");
        std::fs::create_dir_all(&project).unwrap();
        let session = |uuid: &str, texts: [&str; 2]| {
            let lines = texts.map(user_jsonl_line).join("\n");
            std::fs::write(project.join(format!("{uuid}.jsonl")), lines).unwrap();
        };
        session(SEMANTIC_UUID, ["the max_tokens limit", "проверка поиска"]);
        const CAPITALS_UUID: &str = "22345678-1234-4234-9234-123456789abc";
        session(CAPITALS_UUID, ["the MAX_TOKENS limit", "Проверка Поиска"]);
        let env = HistoryEnv::sandbox(home.path());
        let run = |request: &AgentRequest, case: Option<LetterCase>| {
            // No case: exactly what the subcommand runs, with an embedder.
            let mut service = AgentService::new(env.clone(), ConfigFile::default())
                .with_embedder_factory(Box::new(|| Ok(Box::new(ConstantEmbedder))));
            if let Some(case) = case {
                service = service.with_letter_case(case);
            }
            let response = service.respond(request.clone());
            assert!(response.is_success(), "{}", response.stderr);
            response
        };
        // The conversations with hits, but not those hit as a whole (no
        // evidence): Exact mode lists one that only holds the words.
        let found = |response: &AgentResponse| match response.result.as_ref().unwrap() {
            AgentResult::Search(result) | AgentResult::Within(result) => result
                .output
                .hits
                .iter()
                .filter(|hit| hit.evidence_score > 0.0)
                .map(|hit| hit.conversation_ref.as_str())
                .collect::<std::collections::HashSet<_>>()
                .len(),
            _ => unreachable!("a search"),
        };

        // Agent search ranks only embedded passages; Within embeds them.
        for uuid in [SEMANTIC_UUID, CAPITALS_UUID] {
            let mut within = AgentWithinArgs::new(uuid, "limit");
            within.search_mode.semantic = true;
            assert!(found(&run(&AgentRequest::Within(within), None)) > 0);
        }

        // (query, exact mode, semantic or hybrid too: they filter by quotes)
        for (query, exact, filters) in [
            ("MAX_TOKENS", false, false),
            ("MAX_TOKENS limit", true, false),
            ("Проверка Поиска", true, false),
            ("\"MAX_TOKENS\"", false, false),
            ("limit \"MAX_TOKENS\"", false, true),
            ("проверка \"Проверка Поиска\"", false, true),
        ] {
            let mut modes = vec![if exact {
                SearchMode::Exact
            } else {
                SearchMode::Lexical
            }];
            if filters {
                modes.extend([SearchMode::Semantic, SearchMode::Hybrid]);
            }
            for mode in modes {
                let mut search = AgentSearchArgs::new(query);
                search.search_mode.mode = Some(mode);
                search.flat = true;
                let search = AgentRequest::Search(search);
                // The conversation with the other case.
                let mut within = AgentWithinArgs::new(SEMANTIC_UUID, query);
                within.search_mode.mode = Some(mode);
                let within = AgentRequest::Within(within);
                for (request, smart, ignored) in [(&search, 1, 2), (&within, 0, 1)] {
                    let headless = run(request, None);
                    assert_eq!(
                        found(&headless),
                        smart,
                        "{query} {mode:?} headless\n{}",
                        headless.stdout
                    );
                    let explicit = run(request, Some(LetterCase::Smart));
                    assert_eq!(headless.stdout, explicit.stdout);
                    let app = run(request, Some(LetterCase::Ignore));
                    assert_eq!(found(&app), ignored, "{query} {mode:?} in the app");
                }
            }
        }
        let plain = AgentRequest::Search(AgentSearchArgs::new("MAX_TOKENS"));
        assert_eq!(
            execute(&env, &ConfigFile::default(), plain.clone()).stdout,
            run(&plain, None).stdout
        );

        // Within without a limit, as the app runs it.
        let mut within = AgentWithinArgs::new(SEMANTIC_UUID, "limit \"MAX_TOKENS\"");
        within.search_mode.semantic = true;
        let response = AgentService::new(env, ConfigFile::default())
            .with_embedder_factory(Box::new(|| Ok(Box::new(ConstantEmbedder))))
            .with_letter_case(LetterCase::Ignore)
            .respond_within_indexing(within, &mut |_| {});
        assert_eq!(found(&response), 1, "{}", response.stderr);
    }

    #[test]
    fn default_embedder_refuses_to_load_the_real_model_in_tests() {
        // Without an injected factory the service would load (and download)
        // fastembed; under cfg(test) it must refuse instead.
        let (_home, env) = semantic_sandbox();
        let mut service = AgentService::new(env.clone(), ConfigFile::default());

        let AppError::AgentProtocol(text) = service.execute(semantic_within()).unwrap_err() else {
            panic!("expected protocol envelope");
        };
        assert!(
            text.starts_with("protocol agent-error kind=semantic-unavailable"),
            "{text}"
        );
        assert!(text.contains("tests%20must%20inject"), "{text}");
        assert!(!env.semantic_model_dir().unwrap().exists());
    }

    #[test]
    fn semantic_embedder_failures_are_semantic_unavailable_errors() {
        let (_home, env) = semantic_sandbox();
        let mut service = AgentService::new(env.clone(), ConfigFile::default())
            .with_embedder_factory(Box::new(|| Ok(Box::new(FailingEmbedder))));

        let AppError::AgentProtocol(text) = service.execute(semantic_within()).unwrap_err() else {
            panic!("expected protocol envelope");
        };
        assert!(
            text.starts_with("protocol agent-error kind=semantic-unavailable"),
            "{text}"
        );
        assert!(text.contains("semantic%20search%20failed"), "{text}");

        let mut service = AgentService::new(env.clone(), ConfigFile::default())
            .with_embedder_factory(Box::new(|| {
                Err(AppError::ConfigError("no model".to_string()))
            }));
        let AppError::AgentProtocol(text) = service.execute(semantic_within()).unwrap_err() else {
            panic!("expected protocol envelope");
        };
        assert!(
            text.contains("failed%20to%20initialize%20semantic%20search"),
            "{text}"
        );
        assert!(!env.semantic_model_dir().unwrap().exists());
    }

    /// Cancels `token` while embedding the first passage batch, as a user
    /// pressing Cancel during a long search would; counts what it did.
    struct CancellingEmbedder {
        token: semantic::types::SemanticCancellationToken,
        passage_batches: std::rc::Rc<std::cell::Cell<usize>>,
        queries: std::rc::Rc<std::cell::Cell<usize>>,
    }

    impl SemanticEmbedder for CancellingEmbedder {
        fn embed_passages(&mut self, passages: &[String]) -> Result<Vec<Vec<f32>>> {
            self.passage_batches.set(self.passage_batches.get() + 1);
            self.token.cancel();
            Ok(passages.iter().map(|_| vec![1.0, 0.0]).collect())
        }

        fn embed_query(&mut self, _query: &str) -> Result<Option<Vec<f32>>> {
            self.queries.set(self.queries.get() + 1);
            Ok(Some(vec![1.0, 0.0]))
        }
    }

    #[test]
    fn a_search_cancelled_while_embedding_ends_before_ranking() {
        // K7: the cancel is seen at the next batch boundary; nothing falls
        // back to lexical results.
        for hybrid in [false, true] {
            let (_home, env) = semantic_sandbox();
            let token = semantic::types::SemanticCancellationToken::new();
            let passage_batches = std::rc::Rc::new(std::cell::Cell::new(0));
            let queries = std::rc::Rc::new(std::cell::Cell::new(0));
            let (embedder_token, batches, query_count) = (
                token.clone(),
                std::rc::Rc::clone(&passage_batches),
                std::rc::Rc::clone(&queries),
            );
            let mut service = AgentService::new(env, ConfigFile::default())
                .with_cancellation(token)
                .with_embedder_factory(Box::new(move || {
                    Ok(Box::new(CancellingEmbedder {
                        token: embedder_token.clone(),
                        passage_batches: std::rc::Rc::clone(&batches),
                        queries: std::rc::Rc::clone(&query_count),
                    }))
                }));
            let mut within = AgentWithinArgs::new(SEMANTIC_UUID, "semantic needle");
            if hybrid {
                within.search_mode.hybrid = true;
            } else {
                within.search_mode.semantic = true;
            }

            let response = service.respond(AgentRequest::Within(within));

            assert_eq!(passage_batches.get(), 1, "hybrid={hybrid}");
            assert_eq!(queries.get(), 0, "ranking never started (hybrid={hybrid})");
            assert_eq!(response.exit_code, 1);
            assert!(response.error.is_none());
            assert!(response.result.is_none());
            assert!(response.stdout.is_empty());
            assert_eq!(response.error_text(), AgentResponse::CANCELLED_TEXT);
            assert!(
                response
                    .stderr
                    .ends_with("Error: Semantic search cancelled\n")
            );
            assert!(response.is_cancelled());
        }
    }

    /// Points at the axis of the words it knows; counts its passages and can
    /// run a hook before each batch.
    #[derive(Clone, Default)]
    struct TopicEmbedder {
        passages: std::rc::Rc<std::cell::Cell<usize>>,
        #[allow(clippy::type_complexity)]
        before_batch: std::rc::Rc<std::cell::RefCell<Option<Box<dyn FnMut(usize)>>>>,
    }

    impl TopicEmbedder {
        fn vector(text: &str) -> Vec<f32> {
            if text.contains("volcano") {
                vec![0.0, 1.0]
            } else {
                vec![1.0, 0.1]
            }
        }

        fn factory(&self) -> EmbedderFactory {
            let embedder = self.clone();
            Box::new(move || Ok(Box::new(embedder.clone())))
        }
    }

    impl SemanticEmbedder for TopicEmbedder {
        fn embed_passages(&mut self, passages: &[String]) -> Result<Vec<Vec<f32>>> {
            if let Some(hook) = self.before_batch.borrow_mut().as_mut() {
                hook(self.passages.get());
            }
            self.passages.set(self.passages.get() + passages.len());
            Ok(passages.iter().map(|text| Self::vector(text)).collect())
        }

        fn embed_query(&mut self, query: &str) -> Result<Option<Vec<f32>>> {
            Ok(Some(Self::vector(query)))
        }
    }

    /// Passages of [`long_sandbox`]'s conversation: a message each, the last
    /// one (short) with the message before it.
    const LONG_PASSAGES: usize = 89;

    /// A conversation of 90 messages; only the last one is about a volcano.
    fn long_sandbox() -> (tempfile::TempDir, HistoryEnv) {
        let (home, env) = semantic_sandbox();
        let path = home
            .path()
            .join(".claude/projects/-tmp-p")
            .join(format!("{SEMANTIC_UUID}.jsonl"));
        let mut lines: Vec<String> = (0..89)
            .map(|index| {
                user_jsonl_line(&format!("message {index} {}", "filler words ".repeat(180)))
            })
            .collect();
        lines.push(user_jsonl_line("the volcano erupted at noon"));
        std::fs::write(path, lines.join("\n")).unwrap();
        (home, env)
    }

    fn long_within(hybrid: bool) -> AgentWithinArgs {
        let mut within = AgentWithinArgs::new(SEMANTIC_UUID, "volcano");
        within.search_mode.hybrid = hybrid;
        within.search_mode.semantic = !hybrid;
        within
    }

    /// The last message of each hit.
    fn within_hits(response: &AgentResponse) -> Vec<usize> {
        let Some(AgentResult::Within(result)) = &response.result else {
            panic!("a within result: {}", response.stderr);
        };
        let hits = result.output.hits.iter();
        hits.map(|hit| hit.focus_range.end).collect()
    }

    /// Fork: the GUI's search answers at once, embeds every missing passage
    /// and answers again; `agent within` keeps upstream's limit.
    #[test]
    fn within_indexing_has_no_limit_and_updates_its_answer() {
        for hybrid in [false, true] {
            let (_home, env) = long_sandbox();
            let embedder = TopicEmbedder::default();
            let mut service = AgentService::new(env.clone(), ConfigFile::default())
                .with_embedder_factory(embedder.factory());
            let mut partials: Vec<(usize, AgentResponse)> = Vec::new();
            let response = service.respond_within_indexing(long_within(hybrid), &mut |partial| {
                partials.push((embedder.passages.get(), partial))
            });
            let total = embedder.passages.get();
            assert_eq!(total, LONG_PASSAGES);
            assert!(partials.len() >= 2, "answered while indexing");
            let (embedded, first) = &partials[0];
            assert_eq!(*embedded, 0, "the first answer waits for nothing");
            // Hybrid has the message with the word itself from the start.
            assert_eq!(within_hits(first), if hybrid { vec![90] } else { vec![] });
            assert_eq!(within_hits(&response)[0], 90);
            assert!(partials.iter().all(|(_, partial)| partial.is_success()));
            assert!(response.notices.is_empty(), "{:?}", response.notices);

            // Everything is cached: one answer, nothing embedded.
            partials.clear();
            let again = service.respond_within_indexing(long_within(hybrid), &mut |partial| {
                partials.push((0, partial))
            });
            assert!(partials.is_empty());
            assert_eq!(within_hits(&again), within_hits(&response));
            assert_eq!(embedder.passages.get(), total);
        }

        let (_home, env) = long_sandbox();
        let embedder = TopicEmbedder::default();
        let mut service =
            AgentService::new(env, ConfigFile::default()).with_embedder_factory(embedder.factory());
        let response = service.respond(AgentRequest::Within(long_within(false)));
        assert_eq!(
            embedder.passages.get(),
            semantic::types::MAX_WITHIN_INTERACTIVE_PASSAGE_EMBEDDINGS
        );
        assert!(response.stderr.contains("rerun this search to cache more"));
    }

    /// Cancelled in the middle, a search keeps what it embedded, and the next
    /// one embeds only the rest.
    #[test]
    fn a_cancelled_within_indexing_keeps_what_it_embedded() {
        let (_home, env) = long_sandbox();
        let embedder = TopicEmbedder::default();
        let token = semantic::types::SemanticCancellationToken::new();
        let cancel = token.clone();
        *embedder.before_batch.borrow_mut() = Some(Box::new(move |embedded| {
            if embedded > 0 {
                cancel.cancel();
            }
        }));
        let response = AgentService::new(env.clone(), ConfigFile::default())
            .with_embedder_factory(embedder.factory())
            .with_cancellation(token)
            .respond_within_indexing(long_within(false), &mut |_| {});
        assert!(response.is_cancelled(), "{}", response.stderr);
        let kept = embedder.passages.get();
        assert!(kept > 0 && kept < LONG_PASSAGES, "{kept}");

        let rest = TopicEmbedder::default();
        let response = AgentService::new(env, ConfigFile::default())
            .with_embedder_factory(rest.factory())
            .respond_within_indexing(long_within(false), &mut |_| {});
        assert_eq!(within_hits(&response)[0], 90);
        assert_eq!(kept + rest.passages.get(), LONG_PASSAGES);
    }

    /// The list's worker writes the same cache while a search indexes: both
    /// keep their passages, whoever writes last.
    #[test]
    fn two_writers_keep_each_others_passages() {
        let (_home, env) = long_sandbox();
        let path = env.embedding_cache_file().unwrap();
        let config = semantic::types::ChunkConfig::default();
        let other = |text: &str| {
            let mut cache = semantic::cache::empty_embedding_cache(config);
            cache.entries.insert(
                semantic::cache::embedding_cache_key(text),
                semantic::types::CachedChunk {
                    embedding: vec![0.5, 0.5].into(),
                    last_used: 1,
                    protected: false,
                },
            );
            cache
        };
        // Read by the other writer before the search saved anything.
        let stale = other("read before");
        let embedder = TopicEmbedder::default();
        let (written, during) = (path.clone(), other("written meanwhile"));
        *embedder.before_batch.borrow_mut() = Some(Box::new(move |embedded| {
            if embedded == 0 {
                semantic::cache::write_embedding_cache(&written, &during);
            }
        }));
        AgentService::new(env, ConfigFile::default())
            .with_embedder_factory(embedder.factory())
            .respond_within_indexing(long_within(false), &mut |_| {});
        semantic::cache::write_embedding_cache(&path, &stale);

        let cache = semantic::cache::read_embedding_cache(Some(&path), config);
        let has = |text: &str| semantic::cache::cache_contains_text(&cache, text);
        assert!(has("written meanwhile") && has("read before"));
        assert_eq!(embedder.passages.get(), LONG_PASSAGES);
        assert_eq!(cache.entries.len(), LONG_PASSAGES + 2);
    }

    /// Fork: the list's indexing over several starts, with searches within a
    /// long conversation in between that need more room than the index leaves
    /// them. Those end, and evict nothing of the index.
    #[test]
    fn within_searches_do_not_make_the_list_index_again() {
        use crate::browser::{BackgroundIndexing, Browser, BrowserOptions, ListSearchMode};
        use crate::semantic::test_fixtures::SemanticConversationFixture;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::{Duration, Instant};

        const ROOM: usize = LONG_PASSAGES - 9;
        const COVERED: usize = 10;
        let (_home, mut env) = long_sandbox();
        env.semantic_limits = semantic::types::CacheLimits {
            entries: 2 * COVERED + ROOM,
            corpus: 2 * COVERED + 1,
        };
        // A passage of dialogue and an overview each, newest first.
        let history = |from: i64| -> Vec<history::Conversation> {
            (from..15)
                .map(|age| {
                    let path = format!("/projects/-p/{age}.jsonl");
                    let turns = [format!("dialogue {age}")];
                    let mut conversation = SemanticConversationFixture::new(path, turns).build();
                    conversation.timestamp = chrono::Local::now() - chrono::Duration::hours(age);
                    conversation.semantic_route_text = format!("overview {age}").into();
                    conversation
                })
                .collect()
        };
        struct Counting(Arc<AtomicUsize>);
        impl SemanticEmbedder for Counting {
            fn embed_passages(&mut self, passages: &[String]) -> Result<Vec<Vec<f32>>> {
                self.0.fetch_add(passages.len(), Ordering::SeqCst);
                Ok(passages.iter().map(|_| vec![1.0, 0.1]).collect())
            }
            fn embed_query(&mut self, _: &str) -> Result<Option<Vec<f32>>> {
                Ok(Some(vec![1.0, 0.1]))
            }
        }
        // The passages one start embeds: background indexing, then a search
        // in Semantic mode.
        let start = |from: i64| {
            let embedded = Arc::new(AtomicUsize::new(0));
            let counter = embedded.clone();
            let mut app = Browser::new(
                history(from),
                BrowserOptions::new(Arc::new(env.clone()))
                    .with_embedder_factory(Arc::new(move || {
                        Ok(Box::new(Counting(counter.clone())) as Box<dyn SemanticEmbedder>)
                    }))
                    .with_background_indexing(BackgroundIndexing::Always),
            );
            let poll = |app: &mut Browser, done: &dyn Fn(&Browser) -> bool| {
                let deadline = Instant::now() + Duration::from_secs(20);
                while !done(app) {
                    assert!(Instant::now() < deadline, "timed out");
                    app.poll();
                    std::thread::sleep(Duration::from_millis(1));
                }
            };
            poll(&mut app, &Browser::is_background_index_complete);
            assert_eq!(app.semantic_uncovered(), 0, "said in Semantic mode only");
            app.set_list_search_mode(ListSearchMode::Semantic);
            app.set_query("dialogue");
            poll(&mut app, &|app| {
                !app.has_search_work_in_flight() && !app.semantic_worker_busy()
            });
            assert_eq!(app.filtered().len(), COVERED);
            assert_eq!(app.semantic_uncovered(), history(from).len() - COVERED);
            assert_eq!(app.semantic_activity_status_text(), None);
            // Waits for the worker's last write.
            app.suspend_semantic().join();
            embedded.load(Ordering::SeqCst)
        };
        let within = || {
            let embedder = TopicEmbedder::default();
            let response = AgentService::new(env.clone(), ConfigFile::default())
                .with_embedder_factory(embedder.factory())
                .respond_within_indexing(long_within(false), &mut |_| {});
            assert_eq!(within_hits(&response)[0], 90);
            embedder.passages.get()
        };

        assert_eq!(start(1), 2 * COVERED);
        assert_eq!(start(1), 0);
        assert_eq!(within(), LONG_PASSAGES, "more than there is room for");
        assert_eq!(start(1), 0);
        // Only what found no room is embedded again.
        assert_eq!(within(), LONG_PASSAGES - ROOM);
        assert_eq!(start(1), 0);
        assert_eq!(start(0), 2, "a new conversation");
        assert_eq!(start(0), 0);
        let cache = semantic::index::SemanticIndexState::of_env(&env).cache;
        assert_eq!(cache.entries.len(), env.semantic_limits.entries);
    }

    /// Fork: a search tells the passages that wait for indexing from those
    /// the index leaves out, also when a time range hides the conversations
    /// that fill it. The CLI's text does not change.
    #[test]
    fn uncached_passages_beyond_the_index_are_counted_apart() {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join(".claude/projects/-tmp-p");
        std::fs::create_dir_all(&project).unwrap();
        for day in 1..=4 {
            let line = serde_json::json!({
                "type": "user",
                "timestamp": format!("2024-01-0{day}T12:00:00Z"),
                "message": {"role": "user", "content": format!("volcano notes of day {day}")},
            });
            let name = format!("{day}{}.jsonl", &SEMANTIC_UUID[1..]);
            let path = project.join(name);
            std::fs::write(&path, line.to_string()).unwrap();
            let modified = std::time::SystemTime::UNIX_EPOCH
                + std::time::Duration::from_secs(1_704_110_400 + 86_400 * (day - 1));
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(modified)
                .unwrap();
        }
        let mut env = HistoryEnv::sandbox(home.path());
        let notice = |env: &HistoryEnv, coverage: bool, before: Option<&str>| {
            let embedder = TopicEmbedder::default();
            let mut service = AgentService::new(env.clone(), ConfigFile::default())
                .with_embedder_factory(embedder.factory());
            if coverage {
                service = service.with_index_coverage();
            }
            let mut args = AgentSearchArgs::new("volcano");
            args.search_mode.semantic = true;
            args.time.before = before.map(|before| before.parse().unwrap());
            let response = service.respond(AgentRequest::Search(args));
            assert_eq!(embedder.passages.get(), 0);
            let notice = response.notices.iter().find_map(|notice| match notice {
                AgentNotice::UncachedPassages {
                    count,
                    beyond_index,
                    ..
                } => Some((*count, *beyond_index)),
                _ => None,
            });
            (notice.unwrap(), response.stderr)
        };
        let ((count, beyond), text) = notice(&env, true, None);
        assert_eq!((count % 4, beyond), (0, 0), "everything fits");
        let each = count / 4;
        env.semantic_limits.corpus = 2 * each;
        assert_eq!(notice(&env, true, None), ((count, 2 * each), text.clone()));
        assert_eq!(notice(&env, false, None), ((count, 0), text));
        let old = notice(&env, true, Some("2024-01-02")).0;
        assert_eq!(old, (2 * each, 2 * each));

        // Once the index is complete, only those are left.
        let history =
            crate::maintenance::load_sorted_conversations(&env, false, None, &Default::default())
                .unwrap();
        crate::semantic_ops::generate_semantic_cache(
            &env,
            &history,
            None,
            &Default::default(),
            &mut || Ok(Box::new(TopicEmbedder::default())),
            &mut |_| {},
            &Default::default(),
        )
        .unwrap();
        assert_eq!(notice(&env, true, None).0, (2 * each, 2 * each));
    }

    #[test]
    fn d017_agent_exclude_projects_narrows_search_but_not_read_or_outline() {
        // `[agent] exclude_projects` holds encoded project directory names
        // and is worktree-aware; read/outline/within still reach them.
        let home = tempfile::tempdir().unwrap();
        let projects = home.path().join(".claude").join("projects");
        let sessions = [
            ("-tmp-keep", "11111111-1111-4111-8111-111111111111"),
            ("-tmp-hidden", "22222222-2222-4222-8222-222222222222"),
            (
                "-tmp-hidden--worktrees-feature",
                "33333333-3333-4333-8333-333333333333",
            ),
        ];
        for (project, uuid) in sessions {
            let dir = projects.join(project);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join(format!("{uuid}.jsonl")),
                [
                    user_jsonl_line("shared needle question"),
                    crate::agent::test_support::assistant_jsonl_line("shared needle answer"),
                ]
                .join("\n"),
            )
            .unwrap();
        }
        let env = HistoryEnv::sandbox(home.path());
        let config = ConfigFile {
            agent: Some(AgentConfig {
                exclude_projects: vec!["-tmp-hidden".to_string()],
                ..AgentConfig::default()
            }),
            ..ConfigFile::default()
        };

        let response = execute(
            &env,
            &config,
            AgentRequest::Search(AgentSearchArgs::new("shared needle")),
        );
        assert!(response.is_success(), "{}", response.stderr);
        let Some(AgentResult::Search(result)) = &response.result else {
            panic!("search result expected");
        };
        let paths = result
            .conversations
            .iter()
            .map(|conversation| conversation.uuid.clone())
            .collect::<Vec<_>>();
        assert_eq!(paths, vec![sessions[0].1.to_string()]);

        for (_, uuid) in &sessions[1..] {
            let read = execute(
                &env,
                &config,
                AgentRequest::Read(AgentReadArgs::new([uuid.to_string()])),
            );
            assert!(read.is_success(), "{}", read.stderr);
            assert!(read.stdout.contains("shared needle"), "{}", read.stdout);
            let outline = execute(
                &env,
                &config,
                AgentRequest::Outline(AgentOutlineArgs::new(uuid.to_string())),
            );
            assert!(outline.is_success(), "{}", outline.stderr);
        }
    }

    #[test]
    fn d017_tui_exclude_projects_narrows_agent_search_but_not_read_or_outline() {
        // `[tui] exclude_projects` holds project names (`hidden` also covers
        // `hidden/<worktree>`); read and outline still reach them.
        let home = tempfile::tempdir().unwrap();
        let projects = home.path().join(".claude").join("projects");
        let sessions = [
            ("-tmp-keep", "11111111-1111-4111-8111-111111111111"),
            ("-tmp-hidden", "22222222-2222-4222-8222-222222222222"),
            (
                "-tmp-hidden--worktrees-feature",
                "33333333-3333-4333-8333-333333333333",
            ),
        ];
        for (project, uuid) in sessions {
            let dir = projects.join(project);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join(format!("{uuid}.jsonl")),
                [
                    user_jsonl_line("shared needle question"),
                    crate::agent::test_support::assistant_jsonl_line("shared needle answer"),
                ]
                .join(
                    "
",
                ),
            )
            .unwrap();
        }
        let env = HistoryEnv::sandbox(home.path());
        let config = ConfigFile {
            tui: Some(crate::config::TuiConfig {
                exclude_projects: vec!["hidden".to_string()],
                ..crate::config::TuiConfig::default()
            }),
            ..ConfigFile::default()
        };

        let response = execute(
            &env,
            &config,
            AgentRequest::Search(AgentSearchArgs::new("shared needle")),
        );
        assert!(response.is_success(), "{}", response.stderr);
        assert!(response.warnings.is_empty(), "{:?}", response.warnings);
        let Some(AgentResult::Search(result)) = &response.result else {
            panic!("search result expected");
        };
        let uuids = result
            .conversations
            .iter()
            .map(|conversation| conversation.uuid.clone())
            .collect::<Vec<_>>();
        assert_eq!(uuids, vec![sessions[0].1.to_string()]);

        for (_, uuid) in &sessions[1..] {
            let read = execute(
                &env,
                &config,
                AgentRequest::Read(AgentReadArgs::new([uuid.to_string()])),
            );
            assert!(read.is_success(), "{}", read.stderr);
            assert!(read.stdout.contains("shared needle"), "{}", read.stdout);
            let outline = execute(
                &env,
                &config,
                AgentRequest::Outline(AgentOutlineArgs::new(uuid.to_string())),
            );
            assert!(outline.is_success(), "{}", outline.stderr);
        }
    }

    #[test]
    fn a_cancelled_token_stops_a_search_before_loading_transcripts() {
        let (_home, env) = semantic_sandbox();
        let token = semantic::types::SemanticCancellationToken::new();
        token.cancel();
        let mut service =
            AgentService::new(env.clone(), ConfigFile::default()).with_cancellation(token);
        let response = service.respond(AgentRequest::Search(AgentSearchArgs::new(
            "semantic needle",
        )));
        assert_eq!(service.transcript_parse_count.get(), 0);
        assert_eq!(response.stderr, "Error: Semantic search cancelled\n");
        assert_eq!(response.exit_code, 1);
        assert!(response.error.is_none());
        assert!(response.is_cancelled());
        assert!(matches!(
            service.execute(AgentRequest::Within(AgentWithinArgs::new(
                SEMANTIC_UUID,
                "needle"
            ))),
            Err(AppError::SemanticSearchCancelled)
        ));

        // An untouched token changes nothing.
        let mut service = AgentService::new(env, ConfigFile::default())
            .with_cancellation(semantic::types::SemanticCancellationToken::new());
        let response = service.respond(AgentRequest::Search(AgentSearchArgs::new(
            "semantic needle",
        )));
        assert!(response.is_success(), "{}", response.stderr);
        assert!(!response.is_cancelled());
    }

    /// K7 with upstream 16cc49c: a search waiting for the store's lock (the
    /// GUI list's pass holds it) ends when its token is cancelled.
    #[test]
    fn a_search_waiting_for_the_store_lock_ends_when_cancelled() {
        let (_home, env) = semantic_sandbox();
        let root = crate::store::default_root(&env).unwrap();
        let held = crate::store::generation::PublishLock::try_acquire(&root)
            .unwrap()
            .expect("the lock is free");
        let token = semantic::types::SemanticCancellationToken::new();
        let searching = {
            let token = token.clone();
            std::thread::spawn(move || {
                let mut service =
                    AgentService::new(env, ConfigFile::default()).with_cancellation(token);
                service.respond(AgentRequest::Search(AgentSearchArgs::new(
                    "semantic needle",
                )))
            })
        };
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(!searching.is_finished(), "the search waits for the lock");
        token.cancel();
        let response = searching.join().unwrap();
        assert!(response.is_cancelled(), "{}", response.stderr);
        assert_eq!(response.stderr, "Error: Semantic search cancelled\n");
        drop(held);
    }

    #[test]
    fn notices_render_upstream_stderr_lines() {
        assert_eq!(
            AgentNotice::UncachedPassages {
                count: 3,
                beyond_index: 1,
                bounded_top_up: false
            }
            .to_string(),
            "Semantic search: 3 passage(s) are not cached; run claude-history --generate-semantic-cache"
        );
        assert_eq!(
            AgentNotice::UncachedPassages {
                count: 2,
                beyond_index: 0,
                bounded_top_up: true
            }
            .to_string(),
            "Semantic search: 2 passage(s) remain uncached after the bounded top-up; rerun this search to cache more"
        );
        assert_eq!(
            AgentNotice::SemanticProgress(SemanticIndexProgress::CacheReady).to_string(),
            "Semantic search: CacheReady"
        );
    }
}
