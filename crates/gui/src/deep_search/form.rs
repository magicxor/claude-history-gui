//! The agent forms (DESIGN §5.4, §11.14): the Deep search options, the
//! Within form, the output flags (visibility + budget) shared by Outline and
//! Read, and the Read form. Plain data that maps to the core's argument
//! structs: arguments core's `validate()` accepts, or the message to show
//! inline ([`errors`]); no gpui here, so the tables are unit-tested. WP4.

use std::num::IntErrorKind;
use std::str::FromStr as _;

use claude_history_core::agent::args::{
    AgentOutlineArgs, AgentOutputFlags, AgentReadArgs, AgentSearchArgs, AgentSearchModeArgs,
    AgentWithinArgs, DEFAULT_READ_CONTEXT, TimeRangeArgs,
};
use claude_history_core::agent::protocol::MessageLineRange;
use claude_history_core::config::{AgentScopeConfig, ConfigFile};
use claude_history_core::search::mode::SearchMode;
use claude_history_core::time_filter::TimePoint;

use crate::deep_search::{errors, tips};
use crate::widgets::time_range::time_error;

/// The search mode control: Default (the resolved `[agent].mode` →
/// `[search].mode` → lexical) or an explicit mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModeChoice {
    #[default]
    Default,
    Lexical,
    Semantic,
    Exact,
    Hybrid,
}

impl ModeChoice {
    pub const ALL: [ModeChoice; 5] = [
        ModeChoice::Default,
        ModeChoice::Lexical,
        ModeChoice::Semantic,
        ModeChoice::Exact,
        ModeChoice::Hybrid,
    ];

    /// The modes of the Within tab, which has no Default: it remembers its
    /// mode, and starts with Lexical.
    pub const WITHIN: [ModeChoice; 4] = [
        ModeChoice::Lexical,
        ModeChoice::Exact,
        ModeChoice::Semantic,
        ModeChoice::Hybrid,
    ];

    /// Whether the mode compares meanings (it needs the embedding model and a
    /// conversation inside the history folders).
    pub fn is_semantic(self) -> bool {
        matches!(self, ModeChoice::Semantic | ModeChoice::Hybrid)
    }

    pub fn mode(self) -> Option<SearchMode> {
        match self {
            ModeChoice::Default => None,
            ModeChoice::Lexical => Some(SearchMode::Lexical),
            ModeChoice::Semantic => Some(SearchMode::Semantic),
            ModeChoice::Exact => Some(SearchMode::Exact),
            ModeChoice::Hybrid => Some(SearchMode::Hybrid),
        }
    }

    /// The segment label; Default shows the resolved default.
    pub fn label(self, defaults: &Defaults) -> String {
        match self {
            ModeChoice::Default => format!("Default ({})", defaults.mode),
            ModeChoice::Lexical => "Lexical".to_string(),
            ModeChoice::Semantic => "Semantic".to_string(),
            ModeChoice::Exact => "Exact".to_string(),
            ModeChoice::Hybrid => "Hybrid".to_string(),
        }
    }

    /// The probe/test name (`default`, `lexical`, …).
    pub fn name(self) -> &'static str {
        match self {
            ModeChoice::Default => "default",
            ModeChoice::Lexical => "lexical",
            ModeChoice::Semantic => "semantic",
            ModeChoice::Exact => "exact",
            ModeChoice::Hybrid => "hybrid",
        }
    }

    pub fn tooltip(self) -> &'static str {
        match self {
            ModeChoice::Default => tips::DEFAULT_MODE,
            ModeChoice::Lexical => tips::LEXICAL,
            ModeChoice::Semantic => tips::SEMANTIC,
            ModeChoice::Exact => tips::EXACT,
            ModeChoice::Hybrid => tips::HYBRID,
        }
    }

    fn modes(self) -> AgentSearchModeArgs {
        match self.mode() {
            Some(mode) => AgentSearchModeArgs::explicit(mode),
            None => AgentSearchModeArgs::default(),
        }
    }
}

/// The scope control: Default (neither `--local` nor `--all`, so core uses
/// `[agent] scope`), All or Workspace.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScopeChoice {
    #[default]
    Default,
    All,
    Workspace,
}

impl ScopeChoice {
    pub const ALL: [ScopeChoice; 3] = [
        ScopeChoice::Default,
        ScopeChoice::All,
        ScopeChoice::Workspace,
    ];

    pub fn label(self, defaults: &Defaults) -> String {
        match self {
            ScopeChoice::Default => format!("Default ({})", defaults.scope),
            ScopeChoice::All => "All".to_string(),
            ScopeChoice::Workspace => "Workspace".to_string(),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            ScopeChoice::Default => "default",
            ScopeChoice::All => "all",
            ScopeChoice::Workspace => "workspace",
        }
    }

    pub fn tooltip(self) -> &'static str {
        match self {
            ScopeChoice::Default => tips::DEFAULT_SCOPE,
            ScopeChoice::All => tips::ALL,
            ScopeChoice::Workspace => tips::WORKSPACE,
        }
    }
}

/// The values the form shows as defaults, resolved from the effective
/// `[agent]` / `[search]` configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Defaults {
    /// `All` or `Workspace` (`[agent] scope`).
    pub scope: &'static str,
    /// `lexical`, `exact`, … (`[agent] mode` → `[search] mode` → lexical).
    pub mode: &'static str,
    pub top: usize,
    pub within_top: usize,
    pub hits_per_conv: usize,
    pub budget: usize,
}

/// The built-in defaults of core's `agent` service.
pub const BUILTIN_TOP: usize = 10;
pub const BUILTIN_WITHIN_TOP: usize = 20;
pub const BUILTIN_HITS_PER_CONV: usize = 2;
pub const BUILTIN_BUDGET: usize = 6000;

impl Defaults {
    pub fn resolve(config: &ConfigFile) -> Defaults {
        let agent = config.agent.clone().unwrap_or_default();
        let mode = agent
            .mode
            .or(config.search.as_ref().and_then(|search| search.mode))
            .unwrap_or_default();
        Defaults {
            scope: match agent.scope {
                Some(AgentScopeConfig::Local) => "Workspace",
                _ => "All",
            },
            mode: mode.as_str(),
            top: agent.top.unwrap_or(BUILTIN_TOP),
            within_top: agent.within_top.unwrap_or(BUILTIN_WITHIN_TOP),
            hits_per_conv: agent.hits_per_conversation.unwrap_or(BUILTIN_HITS_PER_CONV),
            budget: agent.output_chars.unwrap_or(BUILTIN_BUDGET),
        }
    }
}

/// `Default (<n>)`, the placeholder of a number field.
pub fn default_placeholder(value: usize) -> String {
    format!("Default ({value})")
}

/// The time range of the form as the two texts the dropdown works with
/// (`2d`, `2026-07-20`); empty = no bound.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TimeTexts {
    pub since: String,
    pub before: String,
}

impl TimeTexts {
    /// The chip label (`Since 2d · Before 2026-07-20`), `None` = Any time.
    pub fn label(&self) -> Option<String> {
        let mut parts = Vec::new();
        if !self.since.trim().is_empty() {
            parts.push(format!("Since {}", self.since.trim()));
        }
        if !self.before.trim().is_empty() {
            parts.push(format!("Before {}", self.before.trim()));
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    /// Read the texts back from a chip label of the time widget.
    pub fn from_label(label: Option<&str>) -> TimeTexts {
        let mut texts = TimeTexts::default();
        for part in label.unwrap_or_default().split(" · ") {
            if let Some(text) = part.strip_prefix("Since ") {
                texts.since = text.to_string();
            } else if let Some(text) = part.strip_prefix("Before ") {
                texts.before = text.to_string();
            }
        }
        texts
    }

    /// The core arguments; a bound that does not parse is the inline error.
    pub fn to_args(&self) -> Result<TimeRangeArgs, String> {
        let parse = |text: &str| -> Result<Option<TimePoint>, String> {
            let text = text.trim();
            if text.is_empty() {
                return Ok(None);
            }
            TimePoint::from_str(text)
                .map(Some)
                .map_err(|error| time_error(&error))
        };
        Ok(TimeRangeArgs {
            since: parse(&self.since)?,
            after: None,
            before: parse(&self.before)?,
        })
    }
}

/// The Deep search options (§5.4). Numbers are the field texts: empty =
/// default.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchForm {
    pub mode: ModeChoice,
    pub scope: ScopeChoice,
    /// Also search automated (Codex exec) and subagent conversations
    /// (`--all-kinds`, upstream cb990e6).
    pub all_kinds: bool,
    /// Search only the person's own messages (`--user-only`, upstream
    /// dcd3978); semantic and hybrid modes search lexically instead.
    pub user_only: bool,
    pub time: TimeTexts,
    pub top: String,
    pub flat: bool,
    pub hits_per_conv: String,
    pub all_hits: bool,
    pub budget: String,
    pub no_budget: bool,
}

impl SearchForm {
    /// `AgentSearchArgs` for `query` (trimmed, not empty); the error is the
    /// inline text.
    pub fn to_args(&self, query: &str) -> Result<AgentSearchArgs, String> {
        Ok(AgentSearchArgs {
            query: query.trim().to_string(),
            top: parse_count("Top", &self.top)?,
            budget: parse_budget(&self.budget, self.no_budget)?,
            no_budget: self.no_budget,
            flat: self.flat,
            hits_per_conv: parse_count("Hits per conversation", &self.hits_per_conv)?,
            all_hits: self.all_hits,
            local: self.scope == ScopeChoice::Workspace,
            all: self.scope == ScopeChoice::All,
            all_kinds: self.all_kinds,
            user_only: self.user_only,
            search_mode: self.mode.modes(),
            time: self.time.to_args()?,
        })
    }
}

/// The Within tab's form: query, mode, top and budget (the conversation is
/// the viewer's, never a field).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WithinForm {
    pub mode: ModeChoice,
    pub top: String,
    pub budget: String,
    pub no_budget: bool,
}

impl Default for WithinForm {
    fn default() -> Self {
        Self {
            mode: ModeChoice::Lexical,
            top: String::new(),
            budget: String::new(),
            no_budget: false,
        }
    }
}

impl WithinForm {
    pub fn to_args(&self, conversation: &str, query: &str) -> Result<AgentWithinArgs, String> {
        Ok(AgentWithinArgs {
            conversation: conversation.trim().to_string(),
            query: query.trim().to_string(),
            top: parse_count("Top", &self.top)?,
            budget: parse_budget(&self.budget, self.no_budget)?,
            no_budget: self.no_budget,
            search_mode: self.mode.modes(),
        })
    }
}

/// The visibility toggles and the budget of Outline and Read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OutputForm {
    pub tools: bool,
    pub tool_results: bool,
    pub thinking: bool,
    pub subagents: bool,
    pub budget: String,
    pub no_budget: bool,
}

/// One visibility flag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flag {
    Tools,
    ToolResults,
    Thinking,
    Subagents,
}

impl Flag {
    pub const ALL: [Flag; 4] = [
        Flag::Tools,
        Flag::ToolResults,
        Flag::Thinking,
        Flag::Subagents,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Flag::Tools => "tools",
            Flag::ToolResults => "tool results",
            Flag::Thinking => "thinking",
            Flag::Subagents => "subagents",
        }
    }

    /// The `[agent]` key that forces the flag on.
    pub fn config_key(self) -> &'static str {
        match self {
            Flag::Tools => "tools",
            Flag::ToolResults => "tool_results",
            Flag::Thinking => "thinking",
            Flag::Subagents => "subagents",
        }
    }

    pub fn tooltip(self) -> &'static str {
        match self {
            Flag::Tools => tips::TOOLS,
            Flag::ToolResults => tips::TOOL_RESULTS,
            Flag::Thinking => tips::THINKING,
            Flag::Subagents => tips::SUBAGENTS,
        }
    }

    /// Whether `[agent]` forces the flag on (core ORs it into every read
    /// and outline).
    pub fn forced_by_config(self, config: &ConfigFile) -> bool {
        let Some(agent) = &config.agent else {
            return false;
        };
        match self {
            Flag::Tools => agent.tools,
            Flag::ToolResults => agent.tool_results,
            Flag::Thinking => agent.thinking,
            Flag::Subagents => agent.subagents,
        }
        .unwrap_or(false)
    }
}

impl OutputForm {
    pub fn get(&self, flag: Flag) -> bool {
        match flag {
            Flag::Tools => self.tools,
            Flag::ToolResults => self.tool_results,
            Flag::Thinking => self.thinking,
            Flag::Subagents => self.subagents,
        }
    }

    pub fn set(&mut self, flag: Flag, value: bool) {
        match flag {
            Flag::Tools => self.tools = value,
            Flag::ToolResults => self.tool_results = value,
            Flag::Thinking => self.thinking = value,
            Flag::Subagents => self.subagents = value,
        }
    }

    /// The core flags (the form's own toggles; core ORs the `[agent]` ones).
    pub fn to_flags(&self) -> Result<AgentOutputFlags, String> {
        Ok(AgentOutputFlags {
            budget: parse_budget(&self.budget, self.no_budget)?,
            no_budget: self.no_budget,
            tools: self.tools,
            tool_results: self.tool_results,
            thinking: self.thinking,
            subagents: self.subagents,
        })
    }

    pub fn to_outline_args(&self, conversation: &str) -> Result<AgentOutlineArgs, String> {
        Ok(AgentOutlineArgs {
            conversation: conversation.trim().to_string(),
            output: self.to_flags()?,
        })
    }
}

/// The Read tab's form (besides the output flags).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReadForm {
    /// One or more refs separated by whitespace or commas; empty = the
    /// viewer's conversation.
    pub refs: String,
    pub anchor: String,
    pub focus: String,
    /// `START..END` (content lines of one message).
    pub lines: String,
    /// Text to find in one message.
    pub match_query: String,
    /// Lines around each match; empty = 3. Only used with a match text.
    pub context: String,
    pub output: OutputForm,
}

/// The refs of the Refs field: split on whitespace and commas.
pub fn parse_refs(text: &str) -> Vec<String> {
    text.split(|c: char| c.is_whitespace() || c == ',')
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect()
}

impl ReadForm {
    /// Lines and Match exclude each other: the empty one is off while the
    /// other one is filled in.
    pub fn lines_off(&self) -> bool {
        self.lines.trim().is_empty() && !self.match_query.trim().is_empty()
    }

    pub fn match_off(&self) -> bool {
        self.match_query.trim().is_empty() && !self.lines.trim().is_empty()
    }

    /// Context belongs to Match.
    pub fn context_off(&self) -> bool {
        self.match_query.trim().is_empty()
    }

    /// `AgentReadArgs`; `default_ref` (the viewer's full ref) stands in for
    /// an empty Refs field: one of them is there.
    pub fn to_args(&self, default_ref: Option<&str>) -> Result<AgentReadArgs, String> {
        let mut refs = parse_refs(&self.refs);
        if refs.is_empty()
            && let Some(default_ref) = default_ref
        {
            refs.push(default_ref.to_string());
        }
        let text = |value: &str| {
            let value = value.trim();
            (!value.is_empty()).then(|| value.to_string())
        };
        let lines = match text(&self.lines) {
            Some(lines) => {
                Some(MessageLineRange::from_str(&lines).map_err(|_| errors::LINES.to_string())?)
            }
            None => None,
        };
        let match_query = text(&self.match_query);
        if lines.is_some() && match_query.is_some() {
            return Err(errors::LINES_AND_MATCH.to_string());
        }
        let context = if self.context_off() {
            None
        } else {
            parse_number("Context", &self.context, 0)?
        };
        Ok(AgentReadArgs {
            refs,
            anchor: text(&self.anchor),
            focus: text(&self.focus),
            lines,
            match_query,
            context: context.unwrap_or(DEFAULT_READ_CONTEXT),
            output: self.output.to_flags()?,
        })
    }
}

/// No budget turns the Budget field off.
fn parse_budget(text: &str, no_budget: bool) -> Result<Option<usize>, String> {
    if no_budget {
        return Ok(None);
    }
    parse_count("Budget", text)
}

fn parse_count(label: &str, text: &str) -> Result<Option<usize>, String> {
    parse_number(label, text, 1)
}

/// A number field: empty = `None`.
fn parse_number(label: &str, text: &str, minimum: usize) -> Result<Option<usize>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    match text.parse::<usize>() {
        Ok(number) if number >= minimum => Ok(Some(number)),
        Err(error) if *error.kind() == IntErrorKind::PosOverflow => Err(errors::too_large(label)),
        _ => Err(errors::number(label, minimum)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use claude_history_core::config::AgentConfig;

    fn config(agent: AgentConfig) -> ConfigFile {
        ConfigFile {
            agent: Some(agent),
            ..ConfigFile::default()
        }
    }

    /// D-002: each control sets its field; Scope Default → neither flag.
    #[test]
    fn the_search_form_maps_every_control_to_its_argument() {
        let form = SearchForm::default();
        let args = form.to_args("  token refresh ").unwrap();
        assert_eq!(args.query, "token refresh");
        assert!(!args.local && !args.all, "Default scope sets neither flag");
        assert_eq!(args.mode_override(), None);
        assert_eq!(
            (args.top, args.budget, args.hits_per_conv),
            (None, None, None)
        );
        assert!(!args.flat && !args.all_hits && !args.no_budget && !args.all_kinds);
        assert!(!args.user_only);

        let form = SearchForm {
            mode: ModeChoice::Hybrid,
            scope: ScopeChoice::Workspace,
            all_kinds: true,
            user_only: true,
            time: TimeTexts {
                since: "2d".into(),
                before: String::new(),
            },
            top: "3".into(),
            flat: true,
            hits_per_conv: "1".into(),
            all_hits: true,
            budget: "200".into(),
            no_budget: false,
        };
        let args = form.to_args("q").unwrap();
        assert!(args.local && !args.all && args.all_kinds && args.user_only);
        assert_eq!(args.mode_override(), Some(SearchMode::Hybrid));
        assert_eq!(args.top, Some(3));
        assert_eq!(args.hits_per_conv, Some(1));
        assert_eq!(args.budget, Some(200));
        assert!(args.flat && args.all_hits);
        assert!(args.time.since.is_some() && args.time.before.is_none());

        let all = SearchForm {
            scope: ScopeChoice::All,
            no_budget: true,
            ..SearchForm::default()
        };
        let args = all.to_args("q").unwrap();
        assert!(args.all && !args.local && args.no_budget);
        for (mode, expected) in [
            (ModeChoice::Lexical, SearchMode::Lexical),
            (ModeChoice::Semantic, SearchMode::Semantic),
            (ModeChoice::Exact, SearchMode::Exact),
        ] {
            let form = SearchForm {
                mode,
                ..SearchForm::default()
            };
            assert_eq!(form.to_args("q").unwrap().mode_override(), Some(expected));
        }
    }

    /// D-002: a number field takes whole numbers from 1; No budget turns the
    /// Budget field off.
    #[test]
    fn the_search_form_names_the_wrong_field() {
        for (text, problem) in [
            ("0", "must be a whole number, 1 or more"),
            ("many", "must be a whole number, 1 or more"),
            ("-3", "must be a whole number, 1 or more"),
            ("1.5", "must be a whole number, 1 or more"),
            ("99999999999999999999999", "is too large"),
        ] {
            let top = SearchForm {
                top: text.into(),
                ..SearchForm::default()
            };
            let hits = SearchForm {
                hits_per_conv: text.into(),
                ..SearchForm::default()
            };
            let budget = SearchForm {
                budget: text.into(),
                ..SearchForm::default()
            };
            for (label, form) in [
                ("Top", top),
                ("Hits per conversation", hits),
                ("Budget", budget),
            ] {
                assert_eq!(form.to_args("q").unwrap_err(), format!("{label} {problem}"));
            }
        }
        for budget in ["10", "many"] {
            let form = SearchForm {
                budget: budget.into(),
                no_budget: true,
                ..SearchForm::default()
            };
            let args = form.to_args("q").unwrap();
            assert_eq!((args.budget, args.no_budget), (None, true));
            assert_eq!(args.validate(), Ok(()));
        }
        let form = SearchForm {
            time: TimeTexts {
                since: "soon".into(),
                before: String::new(),
            },
            ..SearchForm::default()
        };
        assert_eq!(
            form.to_args("q").unwrap_err(),
            "'soon': every unit needs a count before it (e.g. '2d', not 'd')"
        );
    }

    /// D-003: the form shows the resolved defaults.
    #[test]
    fn defaults_resolve_from_the_agent_and_search_config() {
        let none = Defaults::resolve(&ConfigFile::default());
        assert_eq!((none.scope, none.mode, none.top), ("All", "lexical", 10));
        assert_eq!(
            ModeChoice::Default.label(&none),
            "Default (lexical)",
            "built-in default"
        );
        let agent = config(AgentConfig {
            scope: Some(AgentScopeConfig::Local),
            mode: Some(SearchMode::Exact),
            top: Some(3),
            within_top: Some(7),
            hits_per_conversation: Some(4),
            output_chars: Some(900),
            ..AgentConfig::default()
        });
        let resolved = Defaults::resolve(&agent);
        assert_eq!(ScopeChoice::Default.label(&resolved), "Default (Workspace)");
        assert_eq!(ModeChoice::Default.label(&resolved), "Default (exact)");
        assert_eq!(default_placeholder(resolved.top), "Default (3)");
        assert_eq!(
            (resolved.within_top, resolved.hits_per_conv, resolved.budget),
            (7, 4, 900)
        );
        // `[search] mode` applies below `[agent] mode`.
        let search = ConfigFile {
            search: Some(claude_history_core::config::SearchConfig {
                mode: Some(SearchMode::Hybrid),
            }),
            ..ConfigFile::default()
        };
        assert_eq!(Defaults::resolve(&search).mode, "hybrid");
    }

    #[test]
    fn time_texts_round_trip_the_widget_label() {
        let texts = TimeTexts::from_label(Some("Since 2d · Before 2026-07-20"));
        assert_eq!(texts.since, "2d");
        assert_eq!(texts.before, "2026-07-20");
        assert_eq!(
            texts.label().as_deref(),
            Some("Since 2d · Before 2026-07-20")
        );
        assert_eq!(TimeTexts::from_label(None).label(), None);
        assert!(texts.to_args().is_ok());
    }

    /// D-020, D-023: Refs split on whitespace and commas; the default is the
    /// viewer's ref; Lines and Match exclude each other.
    #[test]
    fn the_read_form_maps_to_read_arguments() {
        assert_eq!(parse_refs("a b,c ,, d"), vec!["a", "b", "c", "d"]);
        let form = ReadForm::default();
        let args = form.to_args(Some("ch_full")).unwrap();
        assert_eq!(args.refs, vec!["ch_full"]);
        let form = ReadForm {
            refs: "ch_a:m2..m3 ch_b".into(),
            anchor: "ma_1".into(),
            focus: "m2".into(),
            output: OutputForm {
                tools: true,
                budget: "500".into(),
                ..OutputForm::default()
            },
            ..ReadForm::default()
        };
        let args = form.to_args(Some("ignored")).unwrap();
        assert_eq!(args.refs, vec!["ch_a:m2..m3", "ch_b"]);
        assert_eq!(args.anchor.as_deref(), Some("ma_1"));
        assert_eq!(args.focus.as_deref(), Some("m2"));
        assert!(args.output.tools && args.output.budget == Some(500));

        let both = ReadForm {
            lines: "1..3".into(),
            match_query: "retry".into(),
            ..ReadForm::default()
        };
        assert_eq!(
            both.to_args(Some("ch_x")).unwrap_err(),
            "Use either Lines or Match, not both"
        );
        assert!(
            !both.lines_off() && !both.match_off(),
            "either one can be cleared"
        );
        let lines = ReadForm {
            lines: "2..4".into(),
            ..ReadForm::default()
        };
        let args = lines.to_args(Some("ch_x")).unwrap();
        assert_eq!(args.lines.map(|l| (l.start, l.end)), Some((2, 4)));
        for bad in ["x", "3", "0..2", "4..2", "1..", "m1..m2"] {
            let form = ReadForm {
                lines: bad.into(),
                ..ReadForm::default()
            };
            assert_eq!(
                form.to_args(Some("ch_x")).unwrap_err(),
                "Lines must be the first and the last line to show, counted from 1, such as 2..5",
                "{bad}"
            );
        }
        let context = ReadForm {
            context: "many".into(),
            ..ReadForm::default()
        };
        assert!(context.context_off(), "Context does nothing without Match");
        let args = context.to_args(Some("ch_x")).unwrap();
        assert_eq!(args.context, DEFAULT_READ_CONTEXT);
        assert_eq!(args.validate(), Ok(()));
        let context = ReadForm {
            match_query: "retry".into(),
            ..context
        };
        assert_eq!(
            context.to_args(Some("ch_x")).unwrap_err(),
            "Context must be a whole number, 0 or more"
        );
        let matching = ReadForm {
            match_query: "retry".into(),
            context: "5".into(),
            ..ReadForm::default()
        };
        let args = matching.to_args(Some("ch_x")).unwrap();
        assert_eq!(
            (args.match_query.as_deref(), args.context),
            (Some("retry"), 5)
        );
        assert_eq!(args.validate(), Ok(()));
    }

    #[test]
    fn within_and_outline_forms_map_their_fields() {
        let form = WithinForm {
            mode: ModeChoice::Exact,
            top: "5".into(),
            budget: "200".into(),
            no_budget: false,
        };
        let args = form.to_args(" ch_full ", " zzz ").unwrap();
        assert_eq!(args.conversation, "ch_full");
        assert_eq!(args.query, "zzz");
        assert_eq!((args.top, args.budget), (Some(5), Some(200)));
        assert_eq!(args.mode_override(), Some(SearchMode::Exact));

        let output = OutputForm {
            thinking: true,
            no_budget: true,
            ..OutputForm::default()
        };
        let outline = output.to_outline_args("ch_full").unwrap();
        assert!(outline.output.thinking && outline.output.no_budget);
    }

    /// D-036: config-true flags are reported as forced.
    #[test]
    fn config_forced_flags_are_detected() {
        let forced = config(AgentConfig {
            tools: Some(true),
            ..AgentConfig::default()
        });
        assert!(Flag::Tools.forced_by_config(&forced));
        assert!(!Flag::Thinking.forced_by_config(&forced));
        assert!(!Flag::Tools.forced_by_config(&ConfigFile::default()));
    }
}
