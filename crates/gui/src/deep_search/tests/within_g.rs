//! G tests of the Within tab: the live searches of the transcript (Lexical,
//! Exact), their rows, positions and agent text, the remembered mode and
//! order, and files outside the history folders (DESIGN §5.4, §9.8).

use std::sync::Arc;

use claude_history_core::agent::AgentResult;
use claude_history_core::browser::ListSortOrder;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, App, AppContext as _, Entity, TestAppContext};

use super::PanelFixture;
use crate::deep_search::form::ModeChoice;
use crate::deep_search::panel::{AgentPanel, KeyState};
use crate::deep_search::results::{Body, HitAction, MatchModel, hit_element_id};
use crate::globals::app_state;
use crate::model::AgentTab;
use crate::persist::{RememberedSortOrder, RememberedWithinMode};
use crate::test_support::fixtures_agent::{
    AgentEmbedderControl, SessionBuilder, agent_corpus, copy_outside_roots, install_agent_embedder,
    letter_case_session, outline_session, project_cwd,
};
use crate::test_support::fixtures_list::Gate;
use crate::test_support::fixtures_viewer::{single_file_viewer, wait_viewer_ready};
use crate::test_support::{TestWorld, open_single_file, recording};
use crate::viewer::ViewerPane;

fn viewer<'a>(f: &PanelFixture, cx: &'a App) -> &'a ViewerPane {
    f.ws.read(cx).viewer().read(cx)
}

/// Ctrl+F, then `query` typed.
fn search(f: &PanelFixture, cx: &mut TestAppContext, query: &str) {
    cx.simulate_keystrokes(f.handle, "secondary-f");
    cx.simulate_input(f.handle, query);
    f.wait_idle(cx);
    f.render(cx);
}

fn matches(cx: &TestAppContext, panel: &Entity<AgentPanel>) -> MatchModel {
    cx.read(
        |cx| match panel.read(cx).results_of(AgentTab::Within).read(cx).body() {
            Body::Matches(model) => (**model).clone(),
            other => panic!("a live result, not {other:?}"),
        },
    )
}

fn focus(f: &PanelFixture, cx: &mut TestAppContext) -> String {
    cx.update_window(f.handle, |_, window, cx| {
        f.ws.update(cx, |ws, cx| ws.qa_probe("focus", window, cx))
    })
    .unwrap()
    .unwrap()
}

/// First launch: Lexical by relevance, searching while typing; the tabs are
/// Within, Outline, Read. A click on a row shows its first match and moves
/// the focus to the transcript; j / k move the position with the row.
#[gpui_kit::test]
fn within_searches_while_typing(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    let corpus = agent_corpus(&world);
    let f = PanelFixture::open(cx, &world, &[], &corpus.retry, AgentTab::Outline);
    assert_eq!(
        AgentTab::ALL.map(AgentTab::label),
        ["Within", "Outline", "Read"]
    );
    search(&f, cx, "retry");
    assert_eq!(f.probe(cx, "agent.tab"), "within");
    assert_eq!(f.probe(cx, "agent.within_mode"), "lexical");
    assert_eq!(f.probe(cx, "agent.within_sort"), "relevance");
    let model = matches(cx, &f.panel);
    let total = model.found.total;
    assert!(model.rows() >= 2 && total > model.rows(), "{model:?}");
    assert_eq!(f.probe(cx, "agent.counter"), format!("1/{total}"));
    assert_eq!(focus(&f, cx), "agent", "typing goes on");

    // The rows of the list.
    let results = f.results(cx, AgentTab::Within);
    cx.update_window(f.handle, |_, window, cx| {
        results.update(cx, |results, cx| results.focus_rows(window, cx))
    })
    .unwrap();
    f.render(cx);
    cx.simulate_keystrokes(f.handle, "j");
    f.wait_idle(cx);
    assert_eq!(f.probe(cx, "agent.selected"), "1");
    assert_eq!(
        f.probe(cx, "agent.counter"),
        format!("{total} matches"),
        "the row is selected, not shown yet"
    );
    let row = model.row(0).matches.len();
    cx.simulate_keystrokes(f.handle, "enter");
    f.wait_idle(cx);
    assert_eq!(
        f.probe(cx, "agent.counter"),
        format!("{}/{total}", row + 1),
        "the first match of the second row"
    );
    assert_eq!(focus(&f, cx), "viewer");

    cx.update_window(f.handle, |_, window, cx| {
        window.click("agent-within-match-0", cx)
    })
    .unwrap();
    f.wait_idle(cx);
    assert_eq!(f.probe(cx, "agent.counter"), format!("1/{total}"));
    let text = cx.read(|cx| viewer(&f, cx).current_match_text());
    assert_eq!(text.map(|t| t.to_lowercase()).as_deref(), Some("retry"));
}

/// The agent text, anchors, records and commands of a live result come from
/// core's `agent within`, on demand.
#[gpui_kit::test]
fn live_results_have_agent_text_on_demand(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    let corpus = agent_corpus(&world);
    let f = PanelFixture::open(cx, &world, &[], &corpus.retry, AgentTab::Within);
    search(&f, cx, "retry");
    let full_ref = f.probe(cx, "agent.ref");
    let ordinal = matches(cx, &f.panel).row(0).ordinal.unwrap();
    let results = f.results(cx, AgentTab::Within);
    let act = |cx: &mut TestAppContext, action: HitAction| {
        cx.update_window(f.handle, |_, window, cx| {
            results.update(cx, |results, cx| {
                results.match_action(0, action, window, cx)
            })
        })
        .unwrap();
        f.wait_idle(cx);
        recording(cx).clipboard().unwrap_or_default()
    };
    assert_eq!(act(cx, HitAction::CopyRef), full_ref);
    assert!(
        act(cx, HitAction::CopyReadCommand)
            .starts_with(&format!("claude-history agent read {full_ref}:m"))
    );
    let anchors = act(cx, HitAction::CopyAnchors);
    assert!(anchors.starts_with("ma_"), "{anchors}");
    let records = act(cx, HitAction::CopyAgentRecords);
    assert!(
        records.starts_with("hit ") && records.contains(&format!("focus=m{ordinal}..m{ordinal}")),
        "{records}"
    );

    cx.update_window(f.handle, |_, window, cx| {
        results.update(cx, |results, cx| results.set_text_shown(true, window, cx))
    })
    .unwrap();
    f.wait_idle(cx);
    f.render(cx);
    let text = f.probe(cx, "agent.text");
    assert!(text.contains("agent-within"), "{text}");
    assert!(text.contains(&anchors), "{text}");
    // Top and Budget apply to it.
    f.with(cx, |panel, window, cx| {
        panel.toggle_within_options(cx);
        let budget = panel.within.budget.clone();
        budget.update(cx, |budget, cx| budget.set_value("200", window, cx));
        panel.refresh_agent_text(cx);
    });
    f.wait_idle(cx);
    f.render(cx);
    let text = f.probe(cx, "agent.text");
    assert!(text.contains("cut="), "{text}");
    // Another query shows its rows again.
    search(&f, cx, "token");
    assert_eq!(f.probe(cx, "agent.text_shown"), "false");
}

/// (fork) Letter case never matters: every mode finds the `_` word and the
/// phrase written in another case, the transcript highlights them, and the
/// agent text of a live result has the same message.
#[gpui_kit::test]
fn literals_in_another_letter_case_are_found_and_highlighted(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    let corpus = agent_corpus(&world);
    let path = letter_case_session(&world);
    let f = PanelFixture::open(cx, &world, &[], &corpus.login, AgentTab::Within);
    install_agent_embedder(cx);
    f.open_conversation(cx, &path, Some(AgentTab::Within));
    for (mode, query, written, ordinal) in [
        (ModeChoice::Lexical, "MAX_TOKENS", "max_tokens", 1),
        (
            ModeChoice::Lexical,
            "\"Проверка Поиска\"",
            "ПРОВЕРКА поиска",
            3,
        ),
        (
            ModeChoice::Exact,
            "The Max_Tokens Limit",
            "the max_tokens limit",
            1,
        ),
        (ModeChoice::Exact, "Проверка Поиска", "ПРОВЕРКА поиска", 3),
    ] {
        f.with(cx, |panel, _, cx| panel.set_within_mode(mode, cx));
        search(&f, cx, "");
        cx.simulate_keystrokes(f.handle, "secondary-a backspace");
        search(&f, cx, query);
        let model = matches(cx, &f.panel);
        assert_eq!((model.rows(), model.found.total), (1, 1), "{query}");
        assert_eq!(model.row(0).ordinal, Some(ordinal));
        let current = cx.read(|cx| viewer(&f, cx).current_match_text());
        assert_eq!(current.as_deref(), Some(written));
        let results = f.results(cx, AgentTab::Within);
        cx.update_window(f.handle, |_, window, cx| {
            results.update(cx, |results, cx| results.set_text_shown(true, window, cx))
        })
        .unwrap();
        f.wait_idle(cx);
        f.render(cx);
        let text = f.probe(cx, "agent.text");
        assert!(
            text.contains("hits=1") && text.contains(&format!("focus=m{ordinal}..m{ordinal}")),
            "{query}: {text}"
        );
    }
    for mode in [ModeChoice::Semantic, ModeChoice::Hybrid] {
        for (query, ordinal) in [
            ("limit \"MAX_TOKENS\"", 1),
            ("тексте \"Проверка Поиска\"", 3),
        ] {
            start(&f, cx, mode, query);
            f.wait_idle(cx);
            let hits = hits(&f, cx);
            assert!(!hits.is_empty(), "{mode:?} {query}");
            assert!(
                hits.iter()
                    .all(|&(start, end)| (start..=end).contains(&ordinal)),
                "{mode:?} {query}: {hits:?}"
            );
        }
    }
}

/// The mode and the order are remembered for the next panel; an agent result
/// follows the order too.
#[gpui_kit::test]
fn the_mode_and_the_order_are_remembered(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    let corpus = agent_corpus(&world);
    let f = PanelFixture::open(cx, &world, &[], &corpus.retry, AgentTab::Within);
    install_agent_embedder(cx);
    search(&f, cx, "retry");
    let current = |cx: &TestAppContext| {
        let model = matches(cx, &f.panel);
        let row: usize = f.probe(cx, "agent.selected").parse().unwrap();
        model.row(row).ordinal
    };
    let ordinals = |cx: &TestAppContext| -> Vec<usize> {
        let model = matches(cx, &f.panel);
        (0..model.rows())
            .map(|row| model.row(row).ordinal.unwrap())
            .collect()
    };
    let before = current(cx);
    f.with(cx, |panel, _, cx| {
        panel.set_within_sort(ListSortOrder::Newest, cx)
    });
    let newest = ordinals(cx);
    assert!(
        newest.windows(2).all(|pair| pair[0] > pair[1]),
        "{newest:?}"
    );
    assert_eq!(current(cx), before, "the current match stays current");
    f.with(cx, |panel, _, cx| {
        panel.set_within_sort(ListSortOrder::Oldest, cx)
    });
    let oldest = ordinals(cx);
    assert!(
        oldest.windows(2).all(|pair| pair[0] < pair[1]),
        "{oldest:?}"
    );

    f.with(cx, |panel, _, cx| {
        panel.set_within_mode(ModeChoice::Hybrid, cx)
    });
    f.wait_idle(cx);
    assert!(cx.read(|cx| viewer(&f, cx).found().is_none()));
    assert_eq!(f.probe(cx, "agent.rows"), "0", "waits for Enter");
    cx.simulate_keystrokes(f.handle, "enter");
    f.wait_idle(cx);
    let hits = |cx: &TestAppContext| -> Vec<usize> {
        cx.read(|cx| {
            match f
                .panel
                .read(cx)
                .results_of(AgentTab::Within)
                .read(cx)
                .body()
            {
                Body::Search(model) => (0..model.hits)
                    .map(|ix| model.hit(ix).unwrap().focus.0)
                    .collect(),
                other => panic!("{other:?}"),
            }
        })
    };
    let rows = hits(cx);
    assert!(rows.len() >= 2 && rows.is_sorted(), "{rows:?}");
    // F3 steps through agent results too, without moving the focus.
    let next = if cfg!(target_os = "macos") {
        "cmd-g"
    } else {
        "f3"
    };
    cx.simulate_keystrokes(f.handle, next);
    f.wait_idle(cx);
    assert_eq!(f.probe(cx, "agent.selected"), "0");
    cx.simulate_keystrokes(f.handle, next);
    f.wait_idle(cx);
    assert_eq!(f.probe(cx, "agent.selected"), "1");
    assert_eq!(focus(&f, cx), "agent");

    cx.read(|cx| {
        let ui = &app_state(cx).ui;
        assert_eq!(ui.within_mode, Some(RememberedWithinMode::Hybrid));
        assert_eq!(ui.within_sort, Some(RememberedSortOrder::Oldest));
    });
    let again = open_single_file(cx, &world, &corpus.retry);
    let panel = single_panel(cx, again);
    cx.read(|cx| {
        let panel = panel.read(cx);
        assert_eq!(panel.within_mode(), ModeChoice::Hybrid);
        assert_eq!(panel.within.sort, ListSortOrder::Oldest);
    });
    // Its first agent search has the remembered order, not only the control.
    cx.update_window(again, |_, window, cx| {
        panel.update(cx, |panel, cx| {
            panel.show_tab(AgentTab::Within, window, cx);
            let query = panel.within.query.clone();
            query.update(cx, |query, cx| query.set_value("retry", window, cx));
            panel.run_within(cx);
        })
    })
    .unwrap();
    let probe = |cx: &TestAppContext, key: &str| cx.read(|cx| panel.read(cx).qa_probe(key, cx));
    let deadline = std::time::Instant::now() + super::WAIT;
    while probe(cx, "agent.rows") == Some("0".into())
        || probe(cx, "agent.status") != Some(String::new())
    {
        cx.executor().allow_parking();
        cx.run_until_parked();
        assert!(std::time::Instant::now() < deadline, "no results");
        std::thread::sleep(std::time::Duration::from_millis(3));
    }
    let results = cx.read(|cx| panel.read(cx).results_of(AgentTab::Within).clone());
    assert_eq!(
        cx.read(|cx| match results.read(cx).body() {
            Body::Search(model) => (0..model.hits)
                .map(|ix| model.hit(ix).unwrap().focus.0)
                .collect::<Vec<_>>(),
            other => panic!("{other:?}"),
        }),
        rows
    );
}

fn single_panel(cx: &mut TestAppContext, handle: AnyWindowHandle) -> Entity<AgentPanel> {
    let viewer = single_file_viewer(cx, handle);
    cx.read(|cx| viewer.read(cx).agent_panel().clone())
}

/// A file outside the history folders, in its own window: Ctrl+F searches it;
/// the modes that need the agent fall back to Lexical and Outline says why it
/// is empty.
#[gpui_kit::test]
fn within_works_outside_the_history_folders(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    let corpus = agent_corpus(&world);
    let outside = copy_outside_roots(&world, &corpus.retry);
    let handle = open_single_file(cx, &world, &outside);
    let viewer = single_file_viewer(cx, handle);
    wait_viewer_ready(cx, handle, &viewer);
    cx.update(|cx| {
        crate::globals::update_app_state(cx, |state, _| {
            state.ui.within_mode = Some(RememberedWithinMode::Semantic)
        })
    });
    let handle = {
        // A window opened with Semantic remembered.
        cx.update_window(handle, |_, window, _| window.remove_window())
            .unwrap();
        open_single_file(cx, &world, &outside)
    };
    let viewer = single_file_viewer(cx, handle);
    wait_viewer_ready(cx, handle, &viewer);
    let panel = cx.read(|cx| viewer.read(cx).agent_panel().clone());
    cx.simulate_keystrokes(handle, "secondary-f");
    let deadline = std::time::Instant::now() + super::WAIT;
    while !cx.read(|cx| matches!(panel.read(cx).key_state(), KeyState::Unavailable(_))) {
        cx.executor().allow_parking();
        cx.run_until_parked();
        assert!(std::time::Instant::now() < deadline, "no key lookup");
        std::thread::sleep(std::time::Duration::from_millis(3));
    }
    assert_eq!(
        cx.read(|cx| panel.read(cx).within_mode()),
        ModeChoice::Lexical
    );
    cx.simulate_input(handle, "retry");
    wait_viewer_ready(cx, handle, &viewer);
    let model = matches(cx, &panel);
    assert!(model.found.total > 1);
    assert_eq!(
        cx.read(|cx| panel.read(cx).match_counter()),
        format!("1/{}", model.found.total)
    );
    assert!(cx.read(|cx| viewer.read(cx).current_match().is_some()));
    // The choice itself is kept.
    assert_eq!(
        cx.read(|cx| app_state(cx).ui.within_mode),
        Some(RememberedWithinMode::Semantic)
    );
    // No agent text and no refs without an agent key.
    let results = cx.read(|cx| panel.read(cx).results_of(AgentTab::Within).clone());
    cx.update_window(handle, |_, window, cx| {
        results.update(cx, |results, cx| results.set_text_shown(true, window, cx))
    })
    .unwrap();
    assert!(!cx.read(|cx| results.read(cx).text_view().is_shown()));
}

/// Enter in a single-file window's Outline shows the message there (the
/// window has no workspace to open it).
#[gpui_kit::test]
fn a_single_file_window_reveals_its_own_rows(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    let corpus = agent_corpus(&world);
    let handle = open_single_file(cx, &world, &corpus.outline12);
    let viewer = single_file_viewer(cx, handle);
    wait_viewer_ready(cx, handle, &viewer);
    let panel = cx.read(|cx| viewer.read(cx).agent_panel().clone());
    cx.simulate_keystrokes(handle, "o");
    let deadline = std::time::Instant::now() + super::WAIT;
    while cx.read(|cx| panel.read(cx).qa_probe("agent.rows", cx)) == Some("0".into()) {
        cx.executor().allow_parking();
        cx.run_until_parked();
        assert!(std::time::Instant::now() < deadline, "no outline");
        std::thread::sleep(std::time::Duration::from_millis(3));
    }
    cx.simulate_keystrokes(handle, "j j enter");
    wait_viewer_ready(cx, handle, &viewer);
    assert_eq!(cx.read(|cx| viewer.read(cx).nav().focused()), Some(2));
}

/// Ctrl+F in Deep search with no hit selected, and in the panel's other
/// tabs, searches the conversation the viewer shows.
#[gpui_kit::test]
fn ctrl_f_works_from_every_region(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    let corpus = agent_corpus(&world);
    let f = PanelFixture::open(cx, &world, &[], &corpus.retry, AgentTab::Read);
    let shown = |cx: &mut TestAppContext| {
        f.wait_idle(cx);
        f.render(cx);
        assert_eq!(focus(&f, cx), "agent");
        assert_eq!(f.probe(cx, "agent.tab"), "within");
        cx.read(|cx| viewer(&f, cx).target().map(|target| target.path.clone()))
    };
    f.render(cx);
    cx.simulate_keystrokes(f.handle, "secondary-f");
    assert_eq!(shown(cx), Some(corpus.retry.clone()));
    f.with(cx, |panel, _, cx| panel.hide(cx));
    cx.simulate_keystrokes(f.handle, "secondary-2");
    f.render(cx);
    assert_eq!(focus(&f, cx), "deep");
    cx.simulate_keystrokes(f.handle, "secondary-f");
    assert_eq!(shown(cx), Some(corpus.retry.clone()));
}

// ----- Semantic and Hybrid: indexing as part of the search -----------------------------

/// A conversation of 120 messages, a passage each: every tenth one says
/// `beta`, every tenth one `retry`, which the fake embedder takes for the same
/// topic.
fn long_session(world: &TestWorld) -> std::path::PathBuf {
    let filler = "some other words ".repeat(150);
    let mut builder = SessionBuilder::new(70, project_cwd("api")).summary("A long one");
    for n in 1..=120 {
        let topic = match n % 10 {
            2 => "beta",
            7 => "retry",
            _ => "nothing",
        };
        builder = builder.user(&format!("{topic} in message {n} {filler}"));
    }
    builder.write(world)
}

/// The panel on a [`long_session`] whose passages all wait at the returned
/// gate.
fn gated_semantic(
    cx: &mut TestAppContext,
    world: &TestWorld,
) -> (PanelFixture, Arc<AgentEmbedderControl>, Arc<Gate>) {
    let corpus = agent_corpus(world);
    let long = long_session(world);
    let f = PanelFixture::open(cx, world, &[], &corpus.login, AgentTab::Within);
    let control = install_agent_embedder(cx);
    let gate = Gate::closed();
    *control.gate.lock().unwrap() = Some(gate.clone());
    f.open_conversation(cx, &long, Some(AgentTab::Within));
    (f, control, gate)
}

fn start(f: &PanelFixture, cx: &mut TestAppContext, mode: ModeChoice, query: &str) {
    f.with(cx, |panel, window, cx| {
        panel.set_within_mode(mode, cx);
        let input = panel.within.query.clone();
        input.update(cx, |input, cx| input.set_value(query, window, cx));
        panel.run_within(cx);
    });
}

/// Polls until `done`, in real time.
fn wait_for(f: &PanelFixture, cx: &mut TestAppContext, what: &str, done: impl Fn(&str) -> bool) {
    cx.executor().allow_parking();
    let deadline = std::time::Instant::now() + super::WAIT;
    loop {
        cx.run_until_parked();
        let status = f.probe(cx, "agent.status");
        if done(&status) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {what}: {status:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(3));
    }
}

fn hits(f: &PanelFixture, cx: &TestAppContext) -> Vec<(usize, usize)> {
    let results = f.results(cx, AgentTab::Within);
    cx.read(|cx| match results.read(cx).body() {
        Body::Search(model) => (0..model.hits)
            .map(|ix| model.hit(ix).unwrap().focus)
            .collect(),
        other => panic!("search rows, not {other:?}"),
    })
}

/// Enter once: the rows found so far show at once, F3 works in them, and they
/// are updated when the conversation is indexed, whatever its length; the hit
/// gone to stays selected. Nothing asks for another run.
#[gpui_kit::test]
fn a_semantic_search_indexes_the_conversation_and_updates_its_rows(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    let (f, control, gate) = gated_semantic(cx, &world);
    start(&f, cx, ModeChoice::Hybrid, "beta");
    wait_for(&f, cx, "the first rows", |status| {
        status.starts_with("Results so far · 0/")
    });
    let status = f.probe(cx, "agent.status");
    let total: usize = status
        .trim_start_matches("Results so far · 0/")
        .trim_end_matches(" passages indexed")
        .parse()
        .unwrap();
    assert!(total > 100, "far more than the CLI's limit of 32: {status}");
    let first = hits(&f, cx);
    assert!(first.len() > 2, "the lexical matches: {first:?}");
    f.with(cx, |panel, _, cx| {
        for _ in 0..3 {
            assert!(panel.step(true, cx));
        }
    });
    assert_eq!(f.probe(cx, "agent.selected"), "2");
    f.render(cx);

    gate.open();
    f.wait_idle(cx);
    assert_eq!(f.probe(cx, "agent.status"), "");
    assert_eq!(
        control.passages.load(std::sync::atomic::Ordering::SeqCst),
        total
    );
    let done = hits(&f, cx);
    assert!(
        done.iter().any(|(start, _)| start % 10 == 7),
        "found by meaning as well: {done:?}"
    );
    let selected: usize = f.probe(cx, "agent.selected").parse().unwrap();
    assert_eq!(done[selected], first[2], "the hit gone to stays selected");
    let results = f.results(cx, AgentTab::Within);
    assert_eq!(
        cx.read(|cx| results.read(cx).uncached_text().map(str::to_string)),
        None
    );

    // Again: everything is indexed.
    f.with(cx, |panel, _, cx| panel.run_within(cx));
    f.wait_idle(cx);
    assert_eq!(hits(&f, cx), done);
    assert_eq!(
        control.passages.load(std::sync::atomic::Ordering::SeqCst),
        total
    );
}

/// Cancel, an emptied query, another conversation and closing the panel stop
/// the indexing; the last two only while the conversation is not shown.
#[gpui_kit::test]
fn a_semantic_search_stops_when_nobody_needs_it(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    let (f, control, gate) = gated_semantic(cx, &world);
    let long = cx.read(|cx| f.panel.read(cx).viewer_full_ref().unwrap().to_string());
    let running = |status: &str| status.starts_with("Results so far");
    let worker = cx.update(crate::deep_search::worker::AgentWorkerHandle::global);

    start(&f, cx, ModeChoice::Hybrid, "beta");
    wait_for(&f, cx, "rows", running);
    let rows = hits(&f, cx);
    f.with(cx, |panel, _, cx| panel.cancel_tab(AgentTab::Within, cx));
    assert_eq!(f.probe(cx, "agent.status"), "Search cancelled");
    assert_eq!(hits(&f, cx), rows, "what was found stays");

    start(&f, cx, ModeChoice::Hybrid, "beta");
    wait_for(&f, cx, "rows", running);
    f.with(cx, |panel, window, cx| panel.clear_within_query(window, cx));
    assert_eq!(f.probe(cx, "agent.status"), "Search cancelled");

    // Closed and opened again: the search goes on by itself.
    start(&f, cx, ModeChoice::Hybrid, "beta");
    wait_for(&f, cx, "rows", running);
    f.with(cx, |panel, _, cx| panel.hide(cx));
    assert_eq!(f.probe(cx, "agent.status"), "Search cancelled");
    f.with(cx, |panel, window, cx| {
        panel.show_tab(AgentTab::Within, window, cx)
    });
    wait_for(&f, cx, "rows", running);

    // Another conversation: it stops, and nothing runs for that one.
    let other = outline_session(&world, 71, "Another", 4);
    f.open_conversation(cx, &other, Some(AgentTab::Within));
    assert_eq!(f.probe(cx, "agent.status"), "Search cancelled");
    assert_eq!(f.probe(cx, "agent.stale"), "true");
    gate.open();
    cx.executor().allow_parking();
    worker.wait_semantic_ended();

    // Back again: it ends with everything indexed.
    let target = f.probe(cx, "agent.ref");
    assert_ne!(target, long);
    let path = cx.read(|cx| {
        let set = f.panel.read(cx).set_of(AgentTab::Within).unwrap().clone();
        assert_eq!(set.full_ref, long);
        set.target.path
    });
    f.open_conversation(cx, &path, Some(AgentTab::Within));
    f.wait_idle(cx);
    assert_eq!(f.probe(cx, "agent.status"), "");
    assert_eq!(f.probe(cx, "agent.stale"), "false");
    assert!(control.passages.load(std::sync::atomic::Ordering::SeqCst) > 100);
}

/// While the model is downloaded, the search says so.
#[gpui_kit::test]
fn a_semantic_search_shows_the_model_download(cx: &mut TestAppContext) {
    use claude_history_core::semantic::fastembed::ModelDownload;
    let world = TestWorld::new();
    let (f, control, gate) = gated_semantic(cx, &world);
    let status = cx.update(|cx| crate::embedder::shared(cx).status().clone());
    start(&f, cx, ModeChoice::Semantic, "beta");
    // The fake model is loaded (which ends a download) and embeds.
    wait_for(&f, cx, "the search", |status| {
        control.entered.load(std::sync::atomic::Ordering::SeqCst) > 0
            && status.ends_with("passages indexed")
    });
    status.downloading(ModelDownload {
        done: 45,
        total: 100,
    });
    wait_for(&f, cx, "the download", |status| {
        status.ends_with("Downloading search model… 45%")
    });
    gate.open();
    f.wait_idle(cx);
}

// ----- Two hits of one message ---------------------------------------------------------

/// Semantic results for a message whose text and tool call are both about the
/// query: two hits of the same messages, the text's (row 0) and the tool
/// call's (row 2).
fn sibling_hits(cx: &mut TestAppContext, world: &TestWorld) -> PanelFixture {
    let path = SessionBuilder::new(72, project_cwd("api"))
        .summary("Siblings")
        // Long enough for a passage of its own.
        .user(&"some other words ".repeat(150))
        .assistant_tool(
            "The retry loop is here.",
            "Bash",
            r#"{"command":"grep retry src/auth.rs"}"#,
            "toolu_01",
        )
        .write(world);
    let corpus = agent_corpus(world);
    let f = PanelFixture::open(cx, world, &[], &corpus.login, AgentTab::Within);
    install_agent_embedder(cx);
    f.open_conversation(cx, &path, Some(AgentTab::Within));
    start(&f, cx, ModeChoice::Semantic, "retry");
    f.wait_idle(cx);
    f.render(cx);
    assert_eq!(hits(&f, cx), [(2, 2), (1, 1), (2, 2)]);
    assert_eq!(selected_source(&f, cx), "semantic");
    f
}

fn selected_source(f: &PanelFixture, cx: &TestAppContext) -> &'static str {
    let results = f.results(cx, AgentTab::Within);
    cx.read(|cx| results.read(cx).selected_hit().expect("a hit").source)
}

fn select(f: &PanelFixture, cx: &mut TestAppContext, row: usize) {
    let results = f.results(cx, AgentTab::Within);
    cx.update(|cx| results.update(cx, |results, cx| results.select(row, cx)));
    cx.run_until_parked();
}

/// The selection stays on the hit, not on its messages, in another order and
/// when the rows are updated.
#[gpui_kit::test]
fn the_selection_tells_the_hits_of_a_message_apart(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    let f = sibling_hits(cx, &world);
    let sort = |cx: &mut TestAppContext, sort| {
        f.with(cx, |panel, _, cx| panel.set_within_sort(sort, cx));
        cx.run_until_parked();
    };
    sort(cx, ListSortOrder::Newest);
    assert_eq!(selected_source(&f, cx), "semantic");
    sort(cx, ListSortOrder::Relevance);
    select(&f, cx, 2);
    assert_eq!(selected_source(&f, cx), "tool");
    sort(cx, ListSortOrder::Oldest);
    assert_eq!(selected_source(&f, cx), "tool");
    sort(cx, ListSortOrder::Relevance);

    let results = f.results(cx, AgentTab::Within);
    let response = cx.read(|cx| results.read(cx).response().unwrap().clone());
    let update = |cx: &mut TestAppContext, response| {
        cx.update_window(f.handle, |_, window, cx| {
            results.update(cx, |results, cx| {
                results.update_response(response, true, true, window, cx)
            })
        })
        .unwrap()
    };
    assert!(update(cx, response.clone()));
    assert_eq!(selected_source(&f, cx), "tool");
    // The hit is gone: the other one of its messages is selected, as a hit
    // that was not shown yet.
    let mut without = response;
    let Some(AgentResult::Within(result)) = &mut without.result else {
        panic!("a within result");
    };
    result.output.hits.remove(2);
    assert!(!update(cx, without));
    assert_eq!(selected_source(&f, cx), "semantic");
}

/// F3 shows a selected hit even when the other hit of its message was shown.
#[gpui_kit::test]
fn f3_shows_the_other_hit_of_a_shown_message(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    let f = sibling_hits(cx, &world);
    let step = |cx: &mut TestAppContext| {
        f.with(cx, |panel, _, cx| assert!(panel.step(true, cx)));
        f.wait_idle(cx);
        f.probe(cx, "agent.counter")
    };
    assert_eq!(step(cx), "1/3");
    select(&f, cx, 2);
    assert_eq!(f.probe(cx, "agent.counter"), "3 results");
    assert_eq!(step(cx), "3/3");
    assert_eq!(selected_source(&f, cx), "tool");
    // Back on the hit that is shown.
    select(&f, cx, 0);
    select(&f, cx, 2);
    assert_eq!(f.probe(cx, "agent.counter"), "3/3");
}

/// Each hit has its own element and its own agent records.
#[gpui_kit::test]
fn the_hits_of_a_message_have_their_own_rows_and_records(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    let f = sibling_hits(cx, &world);
    let results = f.results(cx, AgentTab::Within);
    let ids = cx.read(|cx| match results.read(cx).body() {
        Body::Search(model) => {
            [0, 2].map(|ix| hit_element_id("agent-within", model.hit(ix).unwrap()))
        }
        other => panic!("search rows, not {other:?}"),
    });
    assert_ne!(ids[0], ids[1]);
    for (hit, source) in [(0, " source=semantic "), (2, " source=tool ")] {
        cx.update_window(f.handle, |_, window, cx| {
            results.update(cx, |results, cx| {
                results.hit_action(hit, HitAction::CopyAgentRecords, window, cx)
            })
        })
        .unwrap();
        let records = recording(cx).clipboard().unwrap();
        assert!(records.contains(source), "{source}: {records}");
    }
}
