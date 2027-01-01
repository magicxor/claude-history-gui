use crate::agent::protocol::{MessageLineRange, escape_atom};
use crate::agent::refs::MessageRange;
use crate::agent::response::AgentConversationInfo;
use crate::agent::sanitize::sanitize_agent_text;
use crate::time_filter::TimeFilterError;
use std::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AgentErrorKind {
    InvalidRef,
    AmbiguousRef,
    NotFound,
    /// A message anchor that no message of the conversation's current
    /// history matches: the history changed since the anchor was issued.
    StaleAnchor,
    OutOfRange,
    BudgetTooSmall,
    MalformedTranscript,
    Io,
    SemanticUnavailable,
}

impl AgentErrorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidRef => "invalid-ref",
            Self::AmbiguousRef => "ambiguous-ref",
            Self::NotFound => "not-found",
            Self::StaleAnchor => "stale-anchor",
            Self::OutOfRange => "out-of-range",
            Self::BudgetTooSmall => "budget-too-small",
            Self::MalformedTranscript => "malformed-transcript",
            Self::Io => "io",
            Self::SemanticUnavailable => "semantic-unavailable",
        }
    }
}

/// What was wrong with a request, as data: for a front end that words the
/// error itself (fork, for a GUI). The offending text is the error's
/// `reference`. The protocol's own words are `detail`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AgentErrorCause {
    /// Neither a `ch_` ref nor a UUID nor a session file name.
    NotARef,
    /// `ch_` followed by too few, too many or other than hexadecimal digits.
    MalformedRef,
    /// Neither `mN` nor `mN..mM`.
    NotAMessageRange,
    /// `m0`.
    MessageZero,
    /// `m9..m5`.
    ReversedMessageRange,
    /// The conversations a ref matches.
    AmbiguousRef(Vec<AgentConversationInfo>),
    /// One of the others, or an unknown ref (`None`), in the focus instead of
    /// in the refs to read.
    Focus(Option<Box<AgentErrorCause>>),
    /// A focus without a ref, reading several conversations.
    FocusNeedsRef,
    /// A focus on messages that are not read.
    FocusNotRead(MessageRange),
    /// An anchor together with several refs or a message range.
    AnchorNeedsOneConversation,
    NotAnAnchor,
    /// An anchor that several messages with the same content share.
    AmbiguousAnchor,
    /// `lines` or `match_query` without exactly one message.
    SliceNeedsOneMessage,
    /// Messages after the last one of the conversation.
    MessagesPastEnd {
        range: MessageRange,
        last: usize,
    },
    /// Lines after the last one of the message.
    LinesPastEnd {
        range: MessageLineRange,
        message: usize,
        last: usize,
    },
    /// The local scope without a workspace.
    NoWorkspace,
    TimeRange(TimeFilterError),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentError {
    pub kind: AgentErrorKind,
    pub reference: Option<String>,
    pub detail: String,
    /// Not part of the protocol.
    pub cause: Option<Box<AgentErrorCause>>,
}

impl AgentError {
    pub fn new(kind: AgentErrorKind, reference: Option<&str>, detail: impl Into<String>) -> Self {
        Self {
            kind,
            reference: reference.map(str::to_string),
            detail: detail.into(),
            cause: None,
        }
    }

    pub fn because(mut self, cause: AgentErrorCause) -> Self {
        self.cause = Some(Box::new(cause));
        self
    }

    pub fn invalid_ref(reference: &str, detail: impl Into<String>) -> Self {
        Self::new(AgentErrorKind::InvalidRef, Some(reference), detail)
    }

    pub fn out_of_range(reference: Option<&str>, detail: impl Into<String>) -> Self {
        Self::new(AgentErrorKind::OutOfRange, reference, detail)
    }

    pub fn io(reference: Option<&str>, detail: impl Into<String>) -> Self {
        Self::new(AgentErrorKind::Io, reference, detail)
    }

    pub fn malformed_transcript(reference: Option<&str>, detail: impl Into<String>) -> Self {
        Self::new(AgentErrorKind::MalformedTranscript, reference, detail)
    }

    pub fn semantic_unavailable(detail: impl Into<String>) -> Self {
        Self::new(AgentErrorKind::SemanticUnavailable, None, detail)
    }
}

impl fmt::Display for AgentError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.detail)
    }
}

impl std::error::Error for AgentError {}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum AgentWarningKind {
    Skipped,
    MalformedTranscript,
    Io,
    SemanticUnavailable,
}

impl AgentWarningKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Skipped => "skipped",
            Self::MalformedTranscript => "malformed-transcript",
            Self::Io => "io",
            Self::SemanticUnavailable => "semantic-unavailable",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentWarning {
    pub kind: AgentWarningKind,
    pub reference: Option<String>,
    pub detail: String,
}

impl AgentWarning {
    pub fn from_app_error(error: &crate::error::AppError, reference: Option<&str>) -> Self {
        if let crate::error::AppError::Agent(agent_error) = error {
            let mut warning = Self::from_error(agent_error);
            if reference.is_some() {
                warning.reference = reference.map(str::to_string);
            }
            return warning;
        }
        Self {
            kind: AgentWarningKind::Io,
            reference: reference.map(str::to_string),
            detail: error.to_string(),
        }
    }

    pub fn from_error(error: &AgentError) -> Self {
        Self {
            kind: match error.kind {
                AgentErrorKind::MalformedTranscript => AgentWarningKind::MalformedTranscript,
                AgentErrorKind::SemanticUnavailable => AgentWarningKind::SemanticUnavailable,
                _ => AgentWarningKind::Io,
            },
            reference: error.reference.clone(),
            detail: error.detail.clone(),
        }
    }

    pub fn skipped(reference: Option<&str>, detail: impl Into<String>) -> Self {
        Self {
            kind: AgentWarningKind::Skipped,
            reference: reference.map(str::to_string),
            detail: detail.into(),
        }
    }
}

pub fn format_error(error: &AgentError) -> String {
    format_record(
        "agent-error",
        error.kind.as_str(),
        error.reference.as_deref(),
        &error.detail,
    )
}

pub fn format_warning(warning: &AgentWarning) -> String {
    format_record(
        "agent-warning",
        warning.kind.as_str(),
        warning.reference.as_deref(),
        &warning.detail,
    )
}

pub fn format_warning_records(warnings: &[AgentWarning]) -> (usize, Vec<String>) {
    let mut seen = std::collections::HashSet::new();
    let mut grouped = std::collections::BTreeMap::<AgentWarningKind, Vec<&AgentWarning>>::new();
    for warning in warnings {
        if seen.insert((warning.kind, warning.reference.as_deref())) {
            grouped.entry(warning.kind).or_default().push(warning);
        }
    }

    let total = grouped.values().map(Vec::len).sum();
    let records = grouped
        .into_iter()
        .map(|(kind, warnings)| {
            if warnings.len() == 1 {
                format_warning(warnings[0])
            } else {
                format!(
                    "protocol agent-warning kind={} count={}\n",
                    kind.as_str(),
                    warnings.len()
                )
            }
        })
        .collect();
    (total, records)
}

fn format_record(protocol: &str, kind: &str, reference: Option<&str>, detail: &str) -> String {
    let mut output = format!("protocol {protocol} kind={kind}");
    if let Some(reference) = reference {
        output.push_str(" ref=");
        output.push_str(&escape_atom(&sanitize_agent_text(reference)));
    }
    if !detail.is_empty() {
        output.push_str(" detail=");
        output.push_str(&escape_atom(&sanitize_agent_text(detail)));
    }
    output.push('\n');
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_envelope_sanitizes_control_sequences() {
        let error = AgentError::new(
            AgentErrorKind::AmbiguousRef,
            Some("ch_12345678\u{1b}[31m"),
            "two\nchoices\u{1b}[2J",
        );

        assert_eq!(
            format_error(&error),
            "protocol agent-error kind=ambiguous-ref ref=ch_12345678 detail=two%0Achoices\n"
        );
    }

    #[test]
    fn every_error_kind_has_a_stable_atom() {
        let cases = [
            (AgentErrorKind::InvalidRef, "invalid-ref"),
            (AgentErrorKind::AmbiguousRef, "ambiguous-ref"),
            (AgentErrorKind::NotFound, "not-found"),
            (AgentErrorKind::OutOfRange, "out-of-range"),
            (AgentErrorKind::BudgetTooSmall, "budget-too-small"),
            (AgentErrorKind::MalformedTranscript, "malformed-transcript"),
            (AgentErrorKind::Io, "io"),
            (AgentErrorKind::SemanticUnavailable, "semantic-unavailable"),
        ];
        for (kind, atom) in cases {
            assert_eq!(
                format_error(&AgentError::new(kind, None, "detail")),
                format!("protocol agent-error kind={atom} detail=detail\n")
            );
        }
    }

    #[test]
    fn warning_envelope_is_stable() {
        let warning = AgentWarning::skipped(Some("ch_12345678"), "empty transcript");
        assert_eq!(
            format_warning(&warning),
            "protocol agent-warning kind=skipped ref=ch_12345678 detail=empty%20transcript\n"
        );
    }

    #[test]
    fn repeated_warning_kinds_are_summarized() {
        let warnings = vec![
            AgentWarning {
                kind: AgentWarningKind::MalformedTranscript,
                reference: Some("ch_a".to_string()),
                detail: "bad line 1".to_string(),
            },
            AgentWarning {
                kind: AgentWarningKind::MalformedTranscript,
                reference: Some("ch_b".to_string()),
                detail: "bad line 2".to_string(),
            },
            AgentWarning::skipped(Some("ch_c"), "empty transcript"),
        ];

        let (total, records) = format_warning_records(&warnings);

        assert_eq!(total, 3);
        assert_eq!(
            records,
            vec![
                "protocol agent-warning kind=skipped ref=ch_c detail=empty%20transcript\n",
                "protocol agent-warning kind=malformed-transcript count=2\n",
            ]
        );
    }
}
