//! The Within search of the open conversation (DESIGN §9.8): the viewer runs
//! the Lexical and Exact searches the agent panel asks for over the
//! transcript it shows ([`super::search`]), highlights their matches and
//! goes to them. The panel owns the query, the order of the results and the
//! position in them; it asks with [`AgentPanelEvent`]s.
//!
//! The search runs on a background task, so typing never waits for it: the
//! highlights of the previous query stay until the new ones are there, and a
//! newer query cancels the one that runs. Every rebuild of the items brings
//! the matches' new places along (`BuildJob::Rebuild`).
//!
//! Going to a match always ends at it. A match in the hidden lines, or the
//! clipped end of a line, of a collapsed output expands the output. A match in content the display
//! toggles hide right now (a tool call in Summary mode, thinking) switches
//! this view, and only it, to show that content, like every reveal of an
//! agent row (§9.9). Typing alone never does the latter: it goes to the
//! first result that is shown, and to none when all are hidden.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use claude_history_core::view::ToolDisplayMode;
use gpui_kit::{AppContext as _, Context, Entity, ListOffset, Task, Window, px};

use super::items::ViewerItem;
use super::search::{self, FindRequest, Found, IndexSlot, Located, MatchPlace, MatchRef};
use super::{AfterRebuild, PendingBuild, PendingKind, RevealTarget, ViewerPane, nav};
use crate::deep_search::panel::{AgentPanel, AgentPanelEvent};
use crate::globals::same_path;
use crate::model::{HitOrigin, OpenRequest, ViewerMode};

/// Rebuilds one step may take to show its match (switch the view, expand the
/// output) before it settles for the match's block.
const MAX_REVEAL_REBUILDS: usize = 3;

/// The running search.
pub(super) struct FindState {
    request: FindRequest,
    found: Option<Arc<Found>>,
    /// The matches in the installed items; `None` until they are found there.
    located: Option<Located>,
    current: Option<MatchRef>,
    /// The panel has not got the results of `request` yet.
    deliver: bool,
    /// Go to the first result once they are there (the query was typed).
    jump: bool,
    /// The current match waits for `located`: rebuilds taken so far.
    resume: Option<usize>,
    cancel: Arc<AtomicBool>,
    _task: Task<()>,
}

impl FindState {
    /// Forget what was found (another transcript or no items); the request
    /// stays and is searched again once there are items.
    pub(super) fn forget_found(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
        self.found = None;
        self.located = None;
        self.current = None;
        self.resume = None;
        self.deliver = true;
    }

    /// The conversation changes: its results do not move the transcript.
    pub(super) fn conversation_changed(&mut self) {
        self.forget_found();
        self.jump = false;
    }

    pub(super) fn found(&self) -> Option<&Arc<Found>> {
        self.found.as_ref()
    }

    pub(super) fn located(&self) -> Option<&Located> {
        self.located.as_ref()
    }

    /// Where the current match is highlighted: `(item, segment, range)`.
    pub(super) fn current_place(&self) -> Option<(usize, usize, std::ops::Range<usize>)> {
        match self.located.as_ref()?.place(self.current?) {
            MatchPlace::At {
                item,
                segment,
                range,
            } => Some((item, segment, range)),
            _ => None,
        }
    }
}

impl Drop for FindState {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
}

impl ViewerPane {
    /// The agent panel asks for a search, a match or a message.
    pub(super) fn on_panel_event(
        &mut self,
        _: &Entity<AgentPanel>,
        event: &AgentPanelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            AgentPanelEvent::Find { request, typed } => self.set_find(request.clone(), *typed, cx),
            AgentPanelEvent::ShowMatch { target, focus } => {
                if *focus {
                    self.focus(window, cx);
                }
                self.show_match(*target, cx);
            }
            // The main window's workspace opens the conversation of a reveal;
            // a single-file window shows its own file only.
            AgentPanelEvent::Reveal {
                target,
                reveal,
                focus,
            } => {
                let own = self
                    .target()
                    .is_some_and(|own| same_path(&own.path, &target.path));
                if self.mode == ViewerMode::SingleFile && own {
                    let req = OpenRequest::new(target.clone(), *focus).with_reveal(reveal.clone());
                    self.open(req, window, cx);
                }
            }
        }
    }

    /// Search the transcript for `request` (`None`: no search). `typed`: the
    /// user is searching now, so the search replaces the list's hit (§9.8a)
    /// and goes to its first result; otherwise (the panel was shown again)
    /// the transcript stays where it is.
    fn set_find(&mut self, request: Option<FindRequest>, typed: bool, cx: &mut Context<Self>) {
        let started = Instant::now();
        let previous = self.find.take();
        match request {
            Some(request) => {
                if typed {
                    self.forget_hit(cx);
                }
                // The old matches stay highlighted until the new ones are
                // there.
                let (found, located) = previous
                    .map(|mut find| (find.found.take(), find.located.take()))
                    .unwrap_or_default();
                self.find = Some(FindState {
                    request,
                    found,
                    located,
                    current: None,
                    deliver: true,
                    jump: typed,
                    resume: None,
                    cancel: Arc::default(),
                    _task: Task::ready(()),
                });
                self.run_find(cx);
            }
            None => {
                // The query was erased or the panel closed: the highlights of
                // its Semantic or Hybrid hit go too, no other search's.
                if typed || !self.agent_panel.read(cx).is_visible() {
                    self.drop_hit_of(HitOrigin::Within, cx);
                }
                // Not searching any more: nothing needs the index now.
                if !typed {
                    self.drop_find_index();
                }
            }
        }
        self.perf.last_search_ms = started.elapsed().as_secs_f64() * 1000.0;
        cx.notify();
    }

    /// Whether an open is in flight (`loaded` is then the previous
    /// conversation, or none).
    fn is_opening(&self) -> bool {
        matches!(
            self.pending,
            Some(PendingBuild {
                kind: PendingKind::Open { .. },
                ..
            })
        )
    }

    /// Search (or, with the results already there, find them in the new
    /// items) in the background.
    pub(super) fn run_find(&mut self, cx: &mut Context<Self>) {
        // Installing the opened conversation searches it.
        if self.is_opening() {
            return;
        }
        let (Some(loaded), Some(find)) = (self.loaded.as_ref(), self.find.as_mut()) else {
            return;
        };
        find.cancel.store(true, Ordering::SeqCst);
        let cancel = Arc::new(AtomicBool::new(false));
        find.cancel = cancel.clone();
        let request = find.request.clone();
        let known = find.found.clone().filter(|_| !find.deliver);
        let index = self.find_index.clone();
        let model = loaded.model.clone();
        let items = loaded.items.clone();
        find._task = cx.spawn(async move |this, cx| {
            let done = cx
                .background_spawn(async move {
                    let started = Instant::now();
                    let cancelled = || cancel.load(Ordering::SeqCst);
                    let found = match known {
                        Some(found) => found,
                        None => {
                            let index = index.get_or_build(&model)?;
                            Arc::new(search::find(&index, &request, &cancelled)?)
                        }
                    };
                    let located = search::locate(&items, &found);
                    let ms = started.elapsed().as_secs_f64() * 1000.0;
                    Some((found, located, items, ms))
                })
                .await;
            if let Some((found, located, items, ms)) = done {
                this.update(cx, |this, cx| {
                    this.perf.search_background_ms = ms;
                    this.install_found(found, located, &items, cx)
                })
                .ok();
            }
        });
    }

    fn install_found(
        &mut self,
        found: Arc<Found>,
        located: Located,
        items: &Arc<Vec<ViewerItem>>,
        cx: &mut Context<Self>,
    ) {
        let started = Instant::now();
        let Some(find) = self.find.as_mut() else {
            return;
        };
        if find.request != found.request {
            return;
        }
        // The items were rebuilt meanwhile: look in the new ones.
        let current = self
            .loaded
            .as_ref()
            .is_some_and(|loaded| Arc::ptr_eq(&loaded.items, items));
        if !current {
            self.run_find(cx);
            return;
        }
        let deliver = std::mem::take(&mut find.deliver);
        let jump = std::mem::take(&mut find.jump);
        let resume = find.resume.take();
        find.found = Some(found.clone());
        let first = deliver.then(|| {
            self.agent_panel.update(cx, |panel, cx| {
                panel.set_found(found, jump, &|block| located.is_shown(block), cx)
            })
        });
        find.located = Some(located);
        if let Some(Some(first)) = first {
            self.show_match(first, cx);
        } else if let Some(rebuilds) = resume {
            self.reveal_current(rebuilds, cx);
        }
        self.perf.last_search_ms += started.elapsed().as_secs_f64() * 1000.0;
        cx.notify();
    }

    /// A rebuild installed new items; `located` holds the matches in them
    /// when it was told what was found.
    pub(super) fn find_rebuilt(
        &mut self,
        located: Option<(Arc<Found>, Located)>,
        cx: &mut Context<Self>,
    ) {
        let Some(find) = self.find.as_mut() else {
            return;
        };
        find.located = None;
        match located {
            Some((found, located))
                if !find.deliver
                    && find
                        .found
                        .as_ref()
                        .is_some_and(|known| Arc::ptr_eq(known, &found)) =>
            {
                find.located = Some(located);
            }
            _ => self.run_find(cx),
        }
    }

    /// Make `target` the current match and go to it.
    fn show_match(&mut self, target: MatchRef, cx: &mut Context<Self>) {
        // The search replaces the hit's overlay (§9.8a).
        self.forget_hit(cx);
        let Some(find) = self.find.as_mut() else {
            return;
        };
        find.current = Some(target);
        self.reveal_current(0, cx);
    }

    /// Bring the current match into view: focus its message and scroll it
    /// exactly (two frames), after showing its content if that is hidden
    /// (`rebuilds` were already made for it).
    pub(super) fn reveal_current(&mut self, rebuilds: usize, cx: &mut Context<Self>) {
        cx.notify();
        let (Some(loaded), Some(find)) = (self.loaded.as_mut(), self.find.as_mut()) else {
            return;
        };
        let (Some(current), Some(found)) = (find.current, find.found.clone()) else {
            return;
        };
        let Some(located) = &find.located else {
            find.resume = Some(rebuilds);
            return;
        };
        let block = found.index.block(current.block);
        let may_rebuild = rebuilds < MAX_REVEAL_REBUILDS;
        let then = AfterRebuild::RevealFound {
            rebuilds: rebuilds + 1,
        };
        match located.place(current) {
            MatchPlace::At {
                item,
                segment,
                range,
            } => {
                self.reveal_item(item, rebuilds > 0);
                // A position reported for an earlier target must not move
                // this one.
                self.reveal_y.set(None);
                self.reveal = Some(RevealTarget {
                    item,
                    segment,
                    byte: range.start,
                });
            }
            MatchPlace::Hidden { item } => match block.output() {
                Some(id) if may_rebuild && loaded.model.expanded.insert(id.clone()) => {
                    self.rebuild(then, cx);
                }
                _ => self.reveal_item(item, true),
            },
            MatchPlace::Absent if may_rebuild => {
                // This view only; not remembered as a default.
                if block.output().is_some() && !self.prefs.tool_display.shows_details() {
                    self.prefs.tool_display = ToolDisplayMode::Truncated;
                }
                if block.needs_thinking() {
                    self.prefs.show_thinking = true;
                }
                self.rebuild(then, cx);
            }
            MatchPlace::Absent => {}
        }
    }

    /// Focus the message of `item`; scroll the item to the top when it is
    /// not in view, or always.
    fn reveal_item(&mut self, item: usize, always_scroll: bool) {
        let Some(loaded) = &self.loaded else {
            return;
        };
        if let Some(position) = nav::position_at(&loaded.items, &loaded.info, item) {
            self.nav.focus(position);
            self.nav_marker = false;
        }
        let visible = self.list.item_is_above_viewport(item) == Some(false)
            && self.list.item_is_below_viewport(item) == Some(false);
        if always_scroll || !visible {
            self.list.scroll_to(ListOffset {
                item_ix: item,
                offset_in_item: px(0.),
            });
        }
    }

    /// F3 / Shift+F3 and the panel's buttons: the next or previous match in
    /// the order of the Within results. Without results to step through, the
    /// Within tab opens.
    pub(super) fn step_match(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let stepped = self
            .agent_panel
            .update(cx, |panel, cx| panel.step(forward, cx));
        if !stepped {
            self.open_agent_panel(crate::model::AgentTab::Within, window, cx);
        }
    }

    /// The transcript that is searched changes: a new index is built when
    /// the next search needs one.
    pub(super) fn drop_find_index(&mut self) {
        self.find_index.drop_index();
        self.find_index = Arc::new(IndexSlot::default());
    }

    /// What the search found (`None`: no search, or it runs).
    pub fn found(&self) -> Option<&Arc<Found>> {
        self.find.as_ref().and_then(FindState::found)
    }

    /// Whether the transcript belongs to the search: it runs and no hit of
    /// another one covers its matches (§9.8a). The highlights, the counter
    /// and Esc go by it.
    pub(super) fn is_find_shown(&self) -> bool {
        self.find.is_some() && self.list_hit.is_none()
    }

    /// Where the current match is highlighted: `(item, segment, range)`.
    pub fn current_match(&self) -> Option<(usize, usize, std::ops::Range<usize>)> {
        self.find
            .as_ref()
            .filter(|_| self.is_find_shown())
            .and_then(FindState::current_place)
    }

    /// Whether the lazy search index exists (V-102).
    pub fn has_search_index(&self) -> bool {
        self.find_index.is_built()
    }

    /// Whether the search is still running (tests, QA).
    pub fn is_finding(&self) -> bool {
        self.find
            .as_ref()
            .is_some_and(|find| find.deliver || find.located.is_none())
    }
}
