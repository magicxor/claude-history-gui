//! Background indexing for semantic search, seen from the list (DESIGN
//! §7.6): the setting, the retries of a failed run, and what the footer says.
//!
//! Core's browser embeds the conversations ([`BackgroundIndexing`]); it stops
//! at a failure (no network, usually). The pane tries again after
//! [`RETRY_DELAYS`] and mentions only the first failure in a row, for
//! [`NOTE_TIME`]: lexical search needs none of it.

use std::time::Duration;

use claude_history_core::browser::{BackgroundIndexing, ListSearchMode};
use claude_history_core::debug::{self, DebugLevel};
use gpui_kit::{App, AppContext as _, Context, Task};

use crate::embedder;

use super::ListPane;

/// The waits before the attempts after a failure; the last one repeats.
pub(super) const RETRY_DELAYS: [Duration; 3] = [
    Duration::from_secs(60),
    Duration::from_secs(5 * 60),
    Duration::from_secs(15 * 60),
];
/// How long the footer mentions a failure, in place of the key hints.
pub(super) const NOTE_TIME: Duration = Duration::from_secs(10);
/// The footer's text about a model that could not be loaded.
pub const MODEL_FAILED_NOTE: &str = "Couldn't get the search model, will retry later";
/// The footer's text about any other failure.
pub const INDEXING_FAILED_NOTE: &str = "Semantic indexing failed, will retry later";

/// A failure the footer mentions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexNote {
    pub text: &'static str,
    /// The whole error, as the tooltip.
    pub error: String,
}

/// The state of the retries.
#[derive(Default)]
pub(super) struct IndexRetry {
    /// Failures in a row.
    failures: usize,
    note: Option<IndexNote>,
    /// Whether the corpus was indexed at the last poll.
    was_complete: bool,
    note_task: Option<Task<()>>,
    retry_task: Option<Task<()>>,
}

impl ListPane {
    /// The `[gui] background_indexing` setting changed (or was read again).
    pub fn apply_background_indexing(&mut self, cx: &mut Context<Self>) {
        let policy = embedder::background_indexing(cx);
        if self.browser.background_indexing() == policy {
            return;
        }
        self.index_retry = IndexRetry::default();
        self.browser.set_background_indexing(policy);
        cx.notify();
    }

    /// After each poll of the browser: a failure schedules the next attempt;
    /// a finished index lets the model go.
    pub(super) fn check_background_index(&mut self, cx: &mut Context<Self>) {
        if let Some(error) = self.browser.take_background_failure() {
            self.background_index_failed(error, cx);
        }
        let complete = self.browser.is_background_index_complete();
        if complete && !self.index_retry.was_complete {
            self.index_retry = IndexRetry::default();
            if self.browser.background_indexing() == BackgroundIndexing::Always
                && self.mode() == ListSearchMode::Lexical
                && let Some(shared) = embedder::installed(cx)
            {
                // Freeing the model takes a while: off the UI thread.
                cx.background_spawn(async move { shared.drop_model_after_indexing() })
                    .detach();
            }
        }
        self.index_retry.was_complete = complete;
    }

    fn background_index_failed(&mut self, error: String, cx: &mut Context<Self>) {
        debug::warn(
            Some(DebugLevel::Warn),
            &format!("Background semantic indexing failed: {error}"),
        );
        let model_loaded = embedder::installed(cx).is_some_and(|shared| shared.is_loaded());
        let retry = &mut self.index_retry;
        let delay = RETRY_DELAYS[retry.failures.min(RETRY_DELAYS.len() - 1)];
        retry.failures += 1;
        // A semantic search that failed as well says so itself.
        if retry.failures == 1 && self.browser.semantic_error().is_none() {
            retry.note = Some(IndexNote {
                text: if model_loaded {
                    INDEXING_FAILED_NOTE
                } else {
                    MODEL_FAILED_NOTE
                },
                error,
            });
            retry.note_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(NOTE_TIME).await;
                this.update(cx, |this, cx| {
                    this.index_retry.note = None;
                    cx.notify();
                })
                .ok();
            }));
        }
        retry.retry_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            this.update(cx, |this, _| this.browser.retry_background_indexing())
                .ok();
        }));
    }

    /// The failure the footer mentions now.
    pub fn index_note(&self) -> Option<&IndexNote> {
        self.index_retry.note.as_ref()
    }

    /// `Downloading search model… 45%` and the percentage, while the model
    /// is downloaded (for whatever search needs it).
    pub(super) fn model_download(&self, cx: &App) -> Option<(String, Option<f32>)> {
        let state = self.model_monitor.read(cx).state();
        let percent = match state {
            embedder::ModelState::Downloading { percent } => percent.map(f32::from),
            embedder::ModelState::Idle => None,
        };
        Some((state.text()?, percent))
    }
}
