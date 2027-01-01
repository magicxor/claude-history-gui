//! The error messages of Deep search and the agent panel: what is wrong and
//! what to do, with the fields named by their labels. The command line words
//! the same errors in its own way (core's `AgentError::detail`, which "Show
//! agent text output" shows); no option names here.

use claude_history_core::agent::diagnostic::{
    AgentError, AgentErrorCause as Cause, AgentErrorKind as Kind,
};
use claude_history_core::agent::refs::MessageRange;

use crate::widgets::time_range::time_error;

pub const LINES: &str =
    "Lines must be the first and the last line to show, counted from 1, such as 2..5";
pub const LINES_AND_MATCH: &str = "Use either Lines or Match, not both";

/// A number field that holds something else.
pub fn number(label: &str, minimum: usize) -> String {
    format!("{label} must be a whole number, {minimum} or more")
}

pub fn too_large(label: &str) -> String {
    format!("{label} is too large")
}

/// The message of an error core reports.
pub fn message(error: &AgentError) -> String {
    let given = error.reference.as_deref().unwrap_or_default();
    match (error.cause.as_deref(), error.kind) {
        (Some(Cause::Focus(Some(cause))), _) => {
            field_message("Focus", cause, given).unwrap_or_else(|| error.detail.clone())
        }
        (None | Some(Cause::Focus(None)), Kind::NotFound) => {
            format!("No conversation matches '{given}': the ref is mistyped or the conversation was deleted")
        }
        (None, Kind::StaleAnchor) => {
            "Anchor: the conversation has no such message. It has changed, or the anchor is from another conversation".to_string()
        }
        (None, Kind::BudgetTooSmall) => {
            "Budget is too small for the agent text output: enter a larger number or turn on No budget"
                .to_string()
        }
        (Some(cause), _) => {
            field_message("Refs", cause, given).unwrap_or_else(|| error.detail.clone())
        }
        (None, _) => error.detail.clone(),
    }
}

/// `field`: the one the ref or message `given` is from.
fn field_message(field: &str, cause: &Cause, given: &str) -> Option<String> {
    Some(match cause {
        Cause::NotARef => {
            format!("{field}: '{given}' is not a ref, a session ID or a file name")
        }
        Cause::MalformedRef => format!("{field}: '{given}' is not a complete ref: copy it again"),
        Cause::NotAMessageRange => {
            format!("{field}: '{given}' is not a message: write m5, or m5..m9 for several")
        }
        Cause::MessageZero => format!("{field}: there is no m0, the first message is m1"),
        Cause::ReversedMessageRange => {
            format!("{field}: in '{given}' the first message comes after the last")
        }
        Cause::AmbiguousRef(conversations) => {
            let count = conversations.len();
            if field == "Focus" {
                format!("Focus: '{given}' matches {count} conversations: use a complete ref")
            } else {
                format!("'{given}' matches {count} conversations. Choose one:")
            }
        }
        Cause::FocusNeedsRef => {
            "Focus: Refs names several conversations, add the ref of one: ch_…:m5".to_string()
        }
        Cause::FocusNotRead(range) => {
            format!("Focus: {} is not among the messages in Refs", messages(range))
        }
        Cause::AnchorNeedsOneConversation => {
            "Anchor works with one conversation: enter a single ref in Refs, without :m5"
                .to_string()
        }
        Cause::NotAnAnchor => {
            format!("Anchor: '{given}' is not an anchor: copy one from a message")
        }
        Cause::AmbiguousAnchor => {
            "Anchor: several messages have this anchor. Name the message in Refs instead: ch_…:m5"
                .to_string()
        }
        Cause::SliceNeedsOneMessage => {
            "Lines and Match work on one message: add :m5 to a single ref in Refs, or fill in Anchor"
                .to_string()
        }
        Cause::MessagesPastEnd { last: 0, .. } => "The conversation has no messages".to_string(),
        Cause::MessagesPastEnd { range, last } => format!(
            "Refs asks for {}, but the last message is m{last}",
            messages(range)
        ),
        Cause::LinesPastEnd {
            range,
            message,
            last,
        } => format!(
            "Lines asks for {}..{}, but the last line of m{message} is {last}",
            range.start, range.end
        ),
        Cause::NoWorkspace => {
            "Scope is Workspace, but no workspace is chosen: choose one, or set Scope to All"
                .to_string()
        }
        Cause::TimeRange(error) => time_error(error),
        Cause::Focus(_) => return None,
    })
}

fn messages(range: &MessageRange) -> String {
    if range.start == range.end {
        format!("m{}", range.start)
    } else {
        format!("m{}..m{}", range.start, range.end)
    }
}
