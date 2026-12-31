//! The agent panel's Within tab (DESIGN §5.4, §9.8, §11.14): the search of
//! the viewer's conversation. WP4.
//!
//! * Lexical and Exact run while you type, on the transcript the viewer shows
//!   ([`AgentPanelEvent::Find`] → [`crate::viewer::search`] →
//!   [`AgentPanel::set_found`]): every match, whatever its length, and files
//!   outside the history folders too.
//! * Semantic and Hybrid run on Enter / Search through core's `agent within`
//!   (Top, default 20, `[agent] within_top`). What the conversation has not
//!   embedded yet is embedded as part of the search: the rows show what is
//!   found so far and are updated until everything is. Cancel, another
//!   search, another conversation and closing the panel stop that; the last
//!   two only until the panel shows the conversation again. Their target is the viewer's
//!   conversation at the moment of the run and the result set keeps it
//!   (`SetInfo`), so a later viewer change shows the stale banner while the
//!   rows still reveal in their own conversation.
//!
//! The mode and the sort order are remembered (state.json). A position in the
//! results (F3 / Shift+F3, the buttons, Enter in the query) steps through the
//! matches in the order of the rows; a row is one message.
//!
//! The agent text of a Lexical or Exact result comes from core's `agent
//! within` as well, on demand (a *companion* run with Top and Budget).

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use claude_history_core::agent::{AgentRequest, AgentResponse, AgentResult};
use claude_history_core::browser::ListSortOrder;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Sizable as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Anchor, App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, Window, div, rems,
};

use crate::actions::{NextMatch, PrevMatch};
use crate::deep_search::controls::{Segment, segmented};
use crate::deep_search::form::{Defaults, ModeChoice, WithinForm, default_placeholder};
use crate::deep_search::outline::FormTab;
use crate::deep_search::panel::{AgentPanel, AgentPanelEvent, KeyState, TabRun, key_failed_text};
use crate::deep_search::results::{AgentNeed, Body, HitId, MatchModel};
use crate::deep_search::tips;
use crate::deep_search::worker::{AgentJob, AgentJobKind};
use crate::globals::{app_state, same_path, update_app_state};
use crate::keymap::CTX_WORKSPACE;
use crate::model::{AgentTab, HitOrigin};
use crate::notify;
use crate::persist::RememberedWithinMode;
use crate::qa_ext::QaExt as _;
use crate::services::services;
use crate::viewer::search::{FindRequest, Found, MatchRef};

/// Why Semantic and Hybrid are disabled for a file outside the history roots.
pub const OUT_OF_ROOT_SEMANTIC: &str =
    "Only for conversations inside the Claude, Codex, Copilot, Pi or OMP history folders";

/// The results of a Lexical or Exact search in the order of the rows.
struct LiveSet {
    model: Rc<MatchModel>,
    /// Matches in the rows before each row.
    before: Vec<usize>,
}

impl LiveSet {
    fn new(found: Arc<Found>, sort: ListSortOrder) -> Self {
        let model = MatchModel::new(found, sort);
        let mut sum = 0;
        let before = (0..model.rows())
            .map(|row| {
                let before = sum;
                sum += model.row(row).matches.len();
                before
            })
            .collect();
        LiveSet {
            model: Rc::new(model),
            before,
        }
    }

    fn total(&self) -> usize {
        self.model.found.total
    }

    fn target(&self, (row, nth): (usize, usize)) -> MatchRef {
        self.model.row(row).matches[nth]
    }

    /// The position after (before) `(row, nth)`, wrapping around.
    fn neighbor(&self, (row, nth): (usize, usize), forward: bool) -> (usize, usize) {
        let rows = self.model.rows();
        if forward {
            if nth + 1 < self.model.row(row).matches.len() {
                (row, nth + 1)
            } else {
                ((row + 1) % rows, 0)
            }
        } else if nth > 0 {
            (row, nth - 1)
        } else {
            let row = (row + rows - 1) % rows;
            (row, self.model.row(row).matches.len() - 1)
        }
    }
}

/// An `agent within` run that serves a Lexical or Exact result.
struct Companion {
    generation: u64,
    need: AgentNeed,
}

/// State of the Within tab.
pub struct WithinTab {
    /// The mode is the remembered one; [`AgentPanel::within_mode`] is the one
    /// that applies to the viewer's conversation.
    pub form: WithinForm,
    pub sort: ListSortOrder,
    pub options_open: bool,
    pub query: Entity<InputState>,
    pub top: Entity<InputState>,
    pub budget: Entity<InputState>,
    pub run: TabRun,
    live: Option<LiveSet>,
    /// The current position of a live set: `(row, match of the row)`.
    cursor: (usize, usize),
    /// The current match or row was shown in the transcript: the next step
    /// goes on from it instead of showing it, also while another search's hit
    /// covers it there ([`AgentPanel::is_position_shown`]).
    pub(super) placed: bool,
    /// The Semantic or Hybrid hit shown last.
    opened: Option<HitId>,
    /// The search hit whose highlights the viewer shows instead of a live
    /// search's matches.
    viewer_hit: Option<HitOrigin>,
    companion: Option<Companion>,
    /// The running semantic search has shown rows.
    pub(super) answered: bool,
    /// The conversation and query of a semantic search that closing the panel
    /// or leaving the conversation stopped.
    interrupted: Option<(PathBuf, String)>,
}

impl WithinTab {
    pub(super) fn new(window: &mut Window, cx: &mut Context<AgentPanel>) -> Self {
        let state = app_state(cx);
        let defaults = Defaults::resolve(&state.config.effective);
        let form = WithinForm {
            mode: state.ui.within_mode.map_or(ModeChoice::Lexical, mode_of),
            ..WithinForm::default()
        };
        let sort = state
            .ui
            .within_sort
            .map_or(ListSortOrder::Relevance, ListSortOrder::from);
        let run = TabRun::new("agent-within", cx);
        run.results
            .update(cx, |results, cx| results.set_sort(sort, cx));
        WithinTab {
            form,
            sort,
            options_open: false,
            query: cx.new(|cx| {
                InputState::new(window, cx).placeholder("Search within this conversation…")
            }),
            top: cx.new(|cx| {
                InputState::new(window, cx).placeholder(default_placeholder(defaults.within_top))
            }),
            budget: cx.new(|cx| {
                InputState::new(window, cx).placeholder(default_placeholder(defaults.budget))
            }),
            run,
            live: None,
            cursor: (0, 0),
            placed: false,
            opened: None,
            viewer_hit: None,
            companion: None,
            answered: false,
            interrupted: None,
        }
    }
}

fn mode_of(remembered: RememberedWithinMode) -> ModeChoice {
    match remembered {
        RememberedWithinMode::Lexical => ModeChoice::Lexical,
        RememberedWithinMode::Exact => ModeChoice::Exact,
        RememberedWithinMode::Semantic => ModeChoice::Semantic,
        RememberedWithinMode::Hybrid => ModeChoice::Hybrid,
    }
}

fn remembered_mode(mode: ModeChoice) -> RememberedWithinMode {
    match mode {
        ModeChoice::Default | ModeChoice::Lexical => RememberedWithinMode::Lexical,
        ModeChoice::Exact => RememberedWithinMode::Exact,
        ModeChoice::Semantic => RememberedWithinMode::Semantic,
        ModeChoice::Hybrid => RememberedWithinMode::Hybrid,
    }
}

impl AgentPanel {
    /// The mode a search of the viewer's conversation uses: the chosen one,
    /// but Lexical in place of Semantic and Hybrid for a file outside the
    /// history roots.
    pub fn within_mode(&self) -> ModeChoice {
        let chosen = self.within.form.mode;
        if chosen.is_semantic() && matches!(self.key, KeyState::Unavailable(_)) {
            ModeChoice::Lexical
        } else {
            chosen
        }
    }

    /// Whether the mode searches while typing; `Some(true)`: Exact.
    pub(super) fn live_mode(&self) -> Option<bool> {
        let mode = self.within_mode();
        (!mode.is_semantic()).then_some(mode == ModeChoice::Exact)
    }

    /// Whether the query is one a live search highlights.
    pub fn has_live_query(&self, cx: &App) -> bool {
        self.live_mode().is_some() && !self.within_text(cx).is_empty()
    }

    fn within_text(&self, cx: &App) -> String {
        self.within.query.read(cx).value().trim().to_string()
    }

    // ----- live searches (Lexical, Exact) ---------------------------------------------

    pub(super) fn on_within_query(
        &mut self,
        _: Entity<InputState>,
        event: &InputEvent,
        cx: &mut Context<Self>,
    ) {
        if let InputEvent::Change = event
            && (self.live_mode().is_some() || self.within_text(cx).is_empty())
        {
            self.stop_semantic_without_query(cx);
            self.refresh_find(true, cx);
        }
    }

    /// An empty query ends a semantic search that is still indexing.
    fn stop_semantic_without_query(&mut self, cx: &mut Context<Self>) {
        if self.within_text(cx).is_empty() {
            self.within.interrupted = None;
            self.cancel_tab(AgentTab::Within, cx);
        }
    }

    /// Nobody sees the semantic search any more (the panel closes, another
    /// conversation is shown): it stops, to go on where it was by
    /// [`Self::resume_semantic`].
    pub(super) fn interrupt_semantic(&mut self, cx: &mut Context<Self>) {
        let Some(running) = &self.within.run.running else {
            return;
        };
        let path = running.target.path.clone();
        let query = self.within_text(cx);
        self.cancel_tab(AgentTab::Within, cx);
        self.within.interrupted = Some((path, query));
    }

    /// Goes on with the search [`Self::interrupt_semantic`] stopped, when its
    /// conversation is shown again and the query is the same.
    pub(super) fn resume_semantic(&mut self, cx: &mut Context<Self>) {
        let same = |(path, query): &(PathBuf, String)| {
            self.live_mode().is_none()
                && *query == self.within_text(cx)
                && self
                    .viewer_target
                    .as_ref()
                    .is_some_and(|viewer| same_path(&viewer.path, path))
        };
        if self.visible
            && self.viewer_full_ref().is_some()
            && self.within.interrupted.as_ref().is_some_and(same)
        {
            self.run_within(cx);
        }
    }

    /// An answer of the running semantic search (`done`: the last one). The
    /// position stays on its hit while that is among the results.
    pub(super) fn on_semantic_answer(
        &mut self,
        response: AgentResponse,
        done: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let within = &mut self.within;
        if let Some(running) = &within.run.running {
            within.run.set = Some(running.clone());
        }
        if done {
            within.run.running = None;
        }
        let first = !std::mem::replace(&mut within.answered, true);
        if first {
            within.opened = None;
        }
        let placed = within.placed && !first;
        let kept = within
            .run
            .results
            .clone()
            .update(cx, |results, cx| match (first, done) {
                (true, true) => {
                    results.set_response(response, &Default::default(), window, cx);
                    true
                }
                (true, false) => {
                    results.set_first_partial(response, window, cx);
                    true
                }
                (false, _) => results.update_response(response, done, placed, window, cx),
            });
        self.within.placed = placed && kept;
        cx.notify();
    }

    /// Ask the viewer to search for the query as it is now, or to stop.
    /// Without a live search (another mode, no query, the panel is closed)
    /// its rows go.
    pub(super) fn refresh_find(&mut self, typed: bool, cx: &mut Context<Self>) {
        let text = self.within_text(cx);
        let request = self
            .live_mode()
            .filter(|_| self.visible && !text.is_empty() && self.viewer_target.is_some())
            .map(|exact| FindRequest { text, exact });
        if request.is_none() {
            self.clear_live(cx);
        }
        cx.emit(AgentPanelEvent::Find { request, typed });
        cx.notify();
    }

    fn clear_live(&mut self, cx: &mut Context<Self>) {
        if self.within.live.take().is_some() {
            self.cancel_companion();
            self.within.placed = false;
            self.within
                .run
                .results
                .update(cx, |results, cx| results.set_matches(None, cx));
        }
    }

    /// The viewer shows another conversation. It searches it for the same
    /// query as soon as it is loaded; the old rows are gone at once.
    pub(super) fn conversation_changed(&mut self, cx: &mut Context<Self>) {
        self.interrupt_semantic(cx);
        self.clear_live(cx);
        // The previous file was outside the history roots and searched in
        // Lexical mode; for this one the chosen mode applies again.
        if self.live_mode().is_none() {
            self.refresh_find(false, cx);
        }
    }

    /// The viewer's answer to [`AgentPanelEvent::Find`]. With `jump` (the
    /// query was typed) the result to go to: the first one, in the order of
    /// the rows, whose content is `shown` in the transcript right now, else
    /// none (F3, Enter or a click then shows the first one).
    pub fn set_found(
        &mut self,
        found: Arc<Found>,
        jump: bool,
        shown: &dyn Fn(u32) -> bool,
        cx: &mut Context<Self>,
    ) -> Option<MatchRef> {
        // Another mode was chosen while it ran.
        self.live_mode()?;
        self.cancel_companion();
        let live = LiveSet::new(found, self.within.sort);
        let first = jump
            .then(|| {
                (0..live.model.rows()).find_map(|row| {
                    let nth = live
                        .model
                        .row(row)
                        .matches
                        .iter()
                        .position(|m| shown(m.block))?;
                    Some((row, nth))
                })
            })
            .flatten();
        self.within.cursor = first.unwrap_or((0, 0));
        self.within.placed = first.is_some();
        let target = first.map(|at| live.target(at));
        let (model, row) = (live.model.clone(), self.within.cursor.0);
        self.within.live = Some(live);
        // A live set is always the viewer's conversation.
        self.within.run.set = None;
        self.within.run.error = None;
        self.within.run.selected = None;
        let full_ref = self.viewer_full_ref().map(str::to_string);
        self.within.run.results.update(cx, |results, cx| {
            results.set_matches_ref(full_ref);
            results.set_matches(Some((model, row)), cx);
        });
        cx.notify();
        target
    }

    /// Clear the query and its results (Esc).
    pub fn clear_within_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // `set_value` does not emit a change (gpui-kit 0.13.0).
        self.within
            .query
            .update(cx, |query, cx| query.set_value("", window, cx));
        self.stop_semantic_without_query(cx);
        self.refresh_find(true, cx);
    }

    /// The next (previous) match in the order of the rows, wrapping around;
    /// the current one if it was not shown yet. `false`: there is nothing to
    /// step through.
    pub fn step(&mut self, forward: bool, cx: &mut Context<Self>) -> bool {
        if !self.visible || self.within_text(cx).is_empty() {
            return false;
        }
        if let Some(live) = &self.within.live {
            if live.total() == 0 {
                return true;
            }
            if self.within.placed {
                self.within.cursor = live.neighbor(self.within.cursor, forward);
            }
            self.show_cursor(false, cx);
            return true;
        }
        if self.live_mode().is_some() {
            // The search still runs.
            return true;
        }
        let results = self.within.run.results.clone();
        let count = results.read(cx).selectable_count();
        if count == 0 {
            return false;
        }
        let current = results.read(cx).selected().unwrap_or(0);
        let next = match (self.within.placed, forward) {
            (false, _) => current,
            (true, true) => (current + 1) % count,
            (true, false) => (current + count - 1) % count,
        };
        results.update(cx, |results, cx| results.select(next, cx));
        self.within_hit_opened(cx);
        let reveal = results.read(cx).selected_reveal();
        if let Some(reveal) = reveal {
            let (target, reveal) = reveal.request();
            cx.emit(AgentPanelEvent::Reveal {
                target,
                reveal,
                focus: false,
            });
        }
        cx.notify();
        true
    }

    /// Show the match at the cursor in the transcript and select its row.
    fn show_cursor(&mut self, focus: bool, cx: &mut Context<Self>) {
        let Some(live) = &self.within.live else {
            return;
        };
        let target = live.target(self.within.cursor);
        self.within.placed = true;
        let row = self.within.cursor.0;
        self.within
            .run
            .results
            .update(cx, |results, cx| results.select(row, cx));
        cx.emit(AgentPanelEvent::ShowMatch { target, focus });
        cx.notify();
    }

    /// A row of the results was selected: the position follows it (F3 then
    /// shows its first match, or the hit).
    pub(super) fn within_row_selected(&mut self, cx: &mut Context<Self>) {
        let results = self.within.run.results.read(cx);
        let Some(row) = results.selected() else {
            return;
        };
        if self.within.live.is_none() {
            let hit = results.selected_hit().map(|hit| hit.id());
            self.within.placed = hit.is_some() && hit == self.within.opened;
            cx.notify();
        } else if self.within.cursor.0 != row {
            self.within.cursor = (row, 0);
            self.within.placed = false;
            cx.notify();
        }
    }

    /// The transcript goes to the selected Semantic or Hybrid hit.
    pub(super) fn within_hit_opened(&mut self, cx: &mut Context<Self>) {
        let hit = self.within.run.results.read(cx).selected_hit();
        self.within.opened = hit.map(|hit| hit.id());
        self.within.placed = true;
        cx.notify();
    }

    /// The viewer shows a search hit of `origin`, or none.
    pub fn set_viewer_hit(&mut self, origin: Option<HitOrigin>, cx: &mut Context<Self>) {
        if self.within.viewer_hit != origin {
            self.within.viewer_hit = origin;
            cx.notify();
        }
    }

    /// Whether the highlights in the transcript are the ones of the current
    /// position: a live search's while no hit covers them, a Semantic or
    /// Hybrid hit's while the viewer shows it.
    fn is_position_shown(&self) -> bool {
        let shown = match self.within.live {
            Some(_) => None,
            None => Some(HitOrigin::Within),
        };
        self.within.placed && self.within.viewer_hit == shown
    }

    /// A row was opened (a click, Enter): show its first match, or the
    /// current one of the row the position is in.
    pub(super) fn open_match_row(&mut self, row: usize, cx: &mut Context<Self>) {
        if self
            .within
            .live
            .as_ref()
            .is_none_or(|live| row >= live.model.rows())
        {
            return;
        }
        if self.within.cursor.0 != row {
            self.within.cursor = (row, 0);
        }
        self.show_cursor(true, cx);
    }

    /// `3/57` while the transcript shows the match gone to, else `57 matches`
    /// (`20 results` in the semantic modes); empty without a search.
    pub fn match_counter(&self) -> String {
        let counted = |at: Option<usize>, count: usize, one: &str, many: &str| match (at, count) {
            (_, 0) => format!("No {many}"),
            (Some(at), _) => format!("{at}/{count}"),
            (None, 1) => format!("1 {one}"),
            (None, _) => format!("{count} {many}"),
        };
        match &self.within.live {
            Some(live) => {
                let (row, nth) = self.within.cursor;
                let at = self.is_position_shown().then(|| live.before[row] + nth + 1);
                counted(at, live.total(), "match", "matches")
            }
            None => String::new(),
        }
    }

    /// [`Self::match_counter`], for agent results as well.
    pub(super) fn position_text(&self, cx: &App) -> String {
        let results = self.within.run.results.read(cx);
        match results.body() {
            Body::Search(_) => {
                let count = results.selectable_count();
                match results.selected() {
                    Some(row) if self.is_position_shown() => format!("{}/{count}", row + 1),
                    _ if count == 1 => "1 result".to_string(),
                    _ => format!("{count} results"),
                }
            }
            _ => self.match_counter(),
        }
    }

    // ----- the agent's own text of a live result ----------------------------------------

    fn cancel_companion(&mut self) {
        if self.within.companion.take().is_some() {
            self.client.cancel(AgentJobKind::Within);
        }
    }

    /// Whether an `agent within` run for a live result is on its way (tests).
    pub fn is_busy(&self) -> bool {
        self.within.companion.is_some()
    }

    /// Run `agent within` for the live query: its text (with Top and Budget),
    /// or a row's anchors or records (all hits, no budget).
    pub(super) fn run_companion(&mut self, need: AgentNeed, cx: &mut Context<Self>) {
        let Some(full_ref) = self.viewer_full_ref().map(str::to_string) else {
            return;
        };
        let query = self.within_text(cx);
        let mut form = WithinForm {
            mode: self.within_mode(),
            ..WithinForm::default()
        };
        if need == AgentNeed::Text {
            form.top = self.within.top.read(cx).value().to_string();
            form.budget = self.within.budget.read(cx).value().to_string();
            form.no_budget = self.within.form.no_budget;
        } else {
            form.top = usize::MAX.to_string();
            form.no_budget = true;
        }
        match form.to_args(&full_ref, &query) {
            Ok(args) => {
                self.within.run.error = None;
                let state = app_state(cx);
                let generation = self.client.submit(AgentJob {
                    kind: AgentJobKind::Within,
                    request: AgentRequest::Within(args),
                    env: state.env_with_workspace(),
                    config: state.config.effective.clone(),
                });
                self.within.companion = Some(Companion { generation, need });
            }
            Err(error) => self.within.run.error = Some(error),
        }
        cx.notify();
    }

    /// Run the shown agent text of a live result again (Top or Budget
    /// changed).
    pub(super) fn refresh_agent_text(&mut self, cx: &mut Context<Self>) {
        let shown = self.within.run.results.read(cx).text_view().is_shown();
        if shown && self.within.live.is_some() {
            self.run_companion(AgentNeed::Text, cx);
        }
    }

    /// The answer of a companion run; `false` for any other job's.
    pub(super) fn on_companion_reply(
        &mut self,
        generation: u64,
        response: &AgentResponse,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(companion) = self
            .within
            .companion
            .take_if(|companion| companion.generation == generation)
        else {
            return false;
        };
        let ordinal = match companion.need {
            AgentNeed::Text => {
                self.within.run.results.update(cx, |results, cx| {
                    results.set_agent_text(response, window, cx)
                });
                return true;
            }
            AgentNeed::Anchors(ordinal) | AgentNeed::Records(ordinal) => ordinal,
        };
        let model = match &response.result {
            Some(AgentResult::Within(result)) => Some(
                crate::deep_search::results::SearchModel::from_result(result),
            ),
            _ => None,
        };
        // The row is a message, and a Lexical or Exact `agent within` has one
        // hit per message, whatever its evidence.
        let hit = model.as_ref().and_then(|model| {
            (0..model.hits)
                .filter_map(|ix| model.hit(ix))
                .find(|hit| hit.focus == (ordinal, ordinal))
        });
        let copied = hit.and_then(|hit| match companion.need {
            AgentNeed::Records(_) => Some((hit.agent_records(response.text())?, "agent records")),
            _ => Some((hit.anchors.join(","), "anchors")),
        });
        match copied {
            Some((text, what)) => {
                services(cx).clipboard_write(text, cx);
                notify::info(window, cx, format!("Copied {what}"));
            }
            None => notify::warning(
                window,
                cx,
                format!("The agent search does not list message m{ordinal}"),
            ),
        }
        true
    }

    // ----- agent runs (Semantic, Hybrid) ------------------------------------------------

    /// Search the viewer's conversation for the query field now.
    pub fn run_within(&mut self, cx: &mut Context<Self>) {
        if self.live_mode().is_some() {
            self.refresh_find(true, cx);
            return;
        }
        let query = self.within_text(cx);
        if query.is_empty() {
            return;
        }
        if let KeyState::Failed(_, error) = &self.key {
            self.within.run.error = Some(key_failed_text(error));
            cx.notify();
            return;
        }
        let Some(full_ref) = self.viewer_full_ref().map(str::to_string) else {
            self.pending_run = Some(AgentTab::Within);
            return;
        };
        self.within.form.top = self.within.top.read(cx).value().to_string();
        self.within.form.budget = self.within.budget.read(cx).value().to_string();
        match self.within.form.to_args(&full_ref, &query) {
            Ok(args) => {
                self.within.run.error = None;
                self.within.answered = false;
                // The hit shown is of the rows this search replaces, unless a
                // stopped search goes on.
                if self.within.interrupted.take().is_none() {
                    cx.emit(AgentPanelEvent::Find {
                        request: None,
                        typed: true,
                    });
                }
                self.within
                    .run
                    .results
                    .update(cx, |results, _| results.set_needs_model(true));
                self.submit(
                    AgentTab::Within,
                    AgentJobKind::Within,
                    AgentRequest::Within(args),
                    "Searching…",
                    cx,
                );
            }
            Err(error) => {
                self.within.run.error = Some(error);
                cx.notify();
            }
        }
    }

    // ----- mode, order, options ---------------------------------------------------------

    /// Choose the mode (remembered). Lexical and Exact search at once;
    /// Semantic and Hybrid wait for Enter.
    pub fn set_within_mode(&mut self, mode: ModeChoice, cx: &mut Context<Self>) {
        if self.within.form.mode == mode {
            return;
        }
        self.cancel_tab(AgentTab::Within, cx);
        self.within.interrupted = None;
        self.pending_run = self.pending_run.filter(|tab| *tab != AgentTab::Within);
        self.within.form.mode = mode;
        self.within.run.error = None;
        self.within.run.set = None;
        self.within.live = None;
        self.within.placed = false;
        self.cancel_companion();
        self.within
            .run
            .results
            .update(cx, |results, cx| results.set_matches(None, cx));
        update_app_state(cx, |state, _| {
            state.ui.within_mode = Some(remembered_mode(mode))
        });
        crate::persist::schedule_save(cx);
        self.refresh_find(true, cx);
    }

    /// Choose the order of the rows (remembered). The current match stays
    /// current and the transcript stays where it is.
    pub fn set_within_sort(&mut self, sort: ListSortOrder, cx: &mut Context<Self>) {
        if self.within.sort == sort {
            return;
        }
        self.within.sort = sort;
        update_app_state(cx, |state, _| state.ui.within_sort = Some(sort.into()));
        crate::persist::schedule_save(cx);
        let results = self.within.run.results.clone();
        if let Some(live) = self.within.live.take() {
            let message = live.model.order[..].get(self.within.cursor.0).copied();
            let live = LiveSet::new(live.model.found.clone(), sort);
            let row = message
                .filter(|_| self.within.placed)
                .and_then(|message| live.model.order.iter().position(|m| *m == message));
            match row {
                Some(row) => self.within.cursor.0 = row,
                None => {
                    self.within.cursor = (0, 0);
                    self.within.placed = false;
                }
            }
            let (model, row) = (live.model.clone(), self.within.cursor.0);
            self.within.live = Some(live);
            results.update(cx, |results, cx| {
                results.set_matches(Some((model, row)), cx)
            });
        }
        results.update(cx, |results, cx| results.set_sort(sort, cx));
        cx.notify();
    }

    pub fn set_within_no_budget(&mut self, no_budget: bool, cx: &mut Context<Self>) {
        self.within.form.no_budget = no_budget;
        cx.notify();
    }

    pub fn toggle_within_options(&mut self, cx: &mut Context<Self>) {
        self.within.options_open = !self.within.options_open;
        cx.notify();
    }

    // ----- rendering --------------------------------------------------------------------

    /// The Within tab's controls.
    pub(super) fn render_within_controls(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let options_open = self.within.options_open;
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.within.query)
                                .small()
                                .aria_label("Search within"),
                        ),
                    )
                    .children(self.render_run_button(cx)),
            )
            .child(self.render_modes(cx))
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    // A panel at its minimum width.
                    .flex_wrap()
                    .child(self.render_steps(cx))
                    .child(div().flex_1())
                    .child(self.render_sort(cx))
                    .child(
                        div()
                            .id("within-options-toggle")
                            .qa_id("within:options")
                            .child(
                                Button::new("within-options")
                                    .label("Options")
                                    .icon(if options_open {
                                        IconName::ChevronDown
                                    } else {
                                        IconName::ChevronRight
                                    })
                                    .xsmall()
                                    .ghost()
                                    .on_click(move |_, _, cx| {
                                        view.update(cx, |this, cx| this.toggle_within_options(cx));
                                    }),
                            ),
                    ),
            )
            .when(options_open, |this| this.child(self.render_options(cx)))
    }

    /// Search / Cancel of the modes that do not search while typing.
    fn render_run_button(&self, cx: &mut Context<Self>) -> Option<Button> {
        let view = cx.entity();
        if self.live_mode().is_some() {
            return None;
        }
        Some(if self.within.run.results.read(cx).is_running() {
            Button::new("within-cancel")
                .label("Cancel")
                .small()
                .outline()
                .on_click(move |_, _, cx| {
                    view.update(cx, |this, cx| this.cancel_tab(AgentTab::Within, cx));
                })
        } else {
            Button::new("within-run")
                .label("Search")
                .small()
                .primary()
                .on_click(move |_, _, cx| {
                    view.update(cx, |this, cx| this.run_within(cx));
                })
        })
    }

    fn render_modes(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let defaults = Defaults::resolve(&app_state(cx).config.effective);
        let out_of_root = matches!(self.key, KeyState::Unavailable(_));
        let segments: Vec<Segment> = ModeChoice::WITHIN
            .iter()
            .map(|mode| {
                let off = out_of_root && mode.is_semantic();
                Segment::new(mode.label(&defaults))
                    .disabled(off)
                    .tooltip(if off {
                        OUT_OF_ROOT_SEMANTIC
                    } else {
                        mode.tooltip()
                    })
            })
            .collect();
        let mode = self.within_mode();
        let current = ModeChoice::WITHIN
            .iter()
            .position(|choice| *choice == mode)
            .unwrap_or(0);
        segmented(
            "within-mode",
            segments,
            current,
            Rc::new(move |ix, _, cx| {
                view.update(cx, |this, cx| {
                    this.set_within_mode(ModeChoice::WITHIN[ix], cx)
                });
            }),
            cx,
        )
    }

    /// Previous / next and the position.
    fn render_steps(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let muted = cx.theme().muted_foreground;
        let results = self.within.run.results.read(cx);
        let none = results.selectable_count() == 0;
        let step = |id: &'static str, icon, label: &'static str, forward: bool| {
            let view = cx.entity();
            let button = Button::new(id)
                .icon(icon)
                .xsmall()
                .ghost()
                .disabled(none)
                .accessibility_label(label);
            let button = if forward {
                button.tooltip_with_action(label, &NextMatch, Some(CTX_WORKSPACE))
            } else {
                button.tooltip_with_action(label, &PrevMatch, Some(CTX_WORKSPACE))
            };
            button.on_click(move |_, _, cx| {
                view.update(cx, |this, cx| {
                    this.step(forward, cx);
                });
            })
        };
        h_flex()
            .gap_0p5()
            .items_center()
            .child(step(
                "within-prev",
                IconName::ChevronUp,
                "Previous match",
                false,
            ))
            .child(step(
                "within-next",
                IconName::ChevronDown,
                "Next match",
                true,
            ))
            .child(
                div()
                    .id("within-position")
                    .qa_id("within:position")
                    .text_xs()
                    .text_color(muted)
                    .child(self.position_text(cx)),
            )
    }

    fn render_sort(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let view = cx.entity();
        let current = self.within.sort;
        Button::new("within-sort")
            .icon(match current {
                ListSortOrder::Oldest => IconName::SortAscending,
                ListSortOrder::Relevance | ListSortOrder::Newest => IconName::SortDescending,
            })
            .label(crate::list::toolbar::sort_button_label(current))
            .xsmall()
            .outline()
            .dropdown_caret(true)
            .tooltip(crate::list::toolbar::SORT_TOOLTIP)
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                ListSortOrder::ALL.into_iter().fold(menu, |menu, order| {
                    let view = view.clone();
                    menu.item(
                        PopupMenuItem::new(order.label())
                            .checked(order == current)
                            .on_click(move |_, _, cx| {
                                view.update(cx, |this, cx| this.set_within_sort(order, cx));
                            }),
                    )
                })
            })
    }

    /// Top and Budget: they limit the agent's results and text, never a
    /// Lexical or Exact search.
    fn render_options(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let budget = self.render_budget(
            &self.within.budget.clone(),
            self.within.form.no_budget,
            FormTab::Within,
            cx,
        );
        v_flex()
            .id("within-options-body")
            .gap_1()
            .child(
                h_flex()
                    .id("within-top")
                    .gap_1()
                    .items_center()
                    .tooltip(|window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(tips::WITHIN_TOP)
                            .build(window, cx)
                    })
                    .child(div().text_xs().text_color(muted).child("Top"))
                    .child(
                        div()
                            // Wide enough for the `Default (20)` placeholder.
                            .w(rems(6.0))
                            .child(Input::new(&self.within.top).small().aria_label("Top")),
                    ),
            )
            .child(budget)
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child("Top limits Semantic and Hybrid results. Both limit the agent text."),
            )
    }
}
