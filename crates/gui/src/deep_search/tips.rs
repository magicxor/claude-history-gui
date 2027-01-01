//! The tooltips of the Deep search options and the agent panel's controls:
//! what a control does, in a few plain words. The command line has its own
//! help texts (core's `agent::cli`); no option names here.

/// The search modes, as DESIGN §12 words them. The conversation list has its
/// own two (`list::toolbar`): its words may be in different messages.
pub const LEXICAL: &str = "All your words, in any order";
pub const EXACT: &str = "Exact phrase, case-insensitive";
pub const SEMANTIC: &str = "Similar meaning, even if the words differ";
pub const HYBRID: &str = "Combines Lexical and Semantic: matching words and similar meaning";

/// `Default (<value>)`: Settings → Agent, for the mode also Settings →
/// Search.
pub const DEFAULT_MODE: &str = "The mode chosen in Settings";
pub const DEFAULT_SCOPE: &str = "The scope chosen in Settings";
pub const ALL: &str = "Search all workspaces";
pub const WORKSPACE: &str = "Search only the current workspace";

pub const ALL_KINDS: &str = "Also search conversations started by a script or another conversation";
pub const USER_ONLY: &str =
    "Skips replies and tool output. Semantic and Hybrid then search like Lexical";

pub const TOP_GROUPED: &str = "How many conversations to show";
pub const TOP_FLAT: &str = "How many hits to show";
pub const WITHIN_TOP: &str = "How many Semantic or Hybrid results to show";
pub const GROUPED: &str = "Hits grouped by conversation";
pub const FLAT: &str = "One list of hits from all conversations";
pub const HITS_PER_CONV: &str = "How many hits to show in each group (Grouped layout only)";
pub const ALL_HITS: &str =
    "Keep several hits in the same message instead of merging them (Grouped layout only)";

/// The budget never cuts the results, only the text of "Show agent text
/// output".
pub const BUDGET: &str = "Length limit of the agent text output, in characters";
pub const NO_BUDGET: &str = "Never shorten the agent text output";

pub const REFS: &str =
    "What to read: refs, session IDs or file names. Add :m5 or :m5..m9 for some messages only";
pub const ANCHOR: &str = "Read the message this anchor was copied from";
pub const FOCUS: &str =
    "Messages to mark, and to keep when the budget shortens the text: m7 or m5..m9";
pub const LINES: &str = "Only these lines of one message: 2..5";
pub const MATCH: &str = "Only the lines of one message that contain this text";
pub const CONTEXT: &str = "How many lines to show before and after each match";

/// Why a field of the Read tab is disabled.
pub const LINES_OFF: &str = "Not together with Match: clear Match first";
pub const MATCH_OFF: &str = "Not together with Lines: clear Lines first";
pub const CONTEXT_OFF: &str = "Only together with Match";

pub const TOOLS: &str = "Commands, file edits and other tool calls";
pub const TOOL_RESULTS: &str = "What the tools returned";
pub const THINKING: &str = "The model's reasoning";
pub const SUBAGENTS: &str = "What subagents wrote and did";
/// A visibility toggle that the configuration forces on.
pub const FORCED: &str = "Always on: turned on in Settings \u{2192} Agent";
