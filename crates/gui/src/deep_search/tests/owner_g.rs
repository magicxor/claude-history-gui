//! G tests of who owns the transcript (DESIGN §9.8a): the Within search or
//! one search hit (the list's, Deep search's, a Semantic or Hybrid row's).
//! The highlights, the status bar, the panel's counter and F3 agree in every
//! transition.

use std::path::Path;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, TestAppContext};

use super::PanelFixture;
use crate::deep_search::form::ModeChoice;
use crate::deep_search::results::HitAction;
use crate::keymap::{NEXT_MATCH_KEY, PREV_MATCH_KEY};
use crate::model::AgentTab;
use crate::test_support::TestWorld;
use crate::test_support::fixtures_agent::{agent_corpus, install_agent_embedder};
use crate::test_support::fixtures_viewer::wait_viewer_ready;

/// The query highlighted, the match of a Within search highlighted as the
/// current one, the status bar's counter, the panel's and its selected row.
#[derive(Debug, PartialEq)]
struct Shown {
    hit: String,
    current: String,
    status: String,
    panel: String,
    row: String,
}

fn shown(f: &PanelFixture, cx: &mut TestAppContext) -> Shown {
    f.wait_idle(cx);
    f.render(cx);
    let viewer = cx.read(|cx| f.ws.read(cx).viewer().clone());
    let hints = cx
        .update_window(f.handle, |_, window, cx| {
            viewer.read(cx).status_hint_texts(window, cx).join("  ")
        })
        .unwrap();
    let probe = |key| cx.read(|cx| viewer.read(cx).qa_probe(key, cx)).unwrap();
    let status = probe("viewer.search.counter");
    assert_eq!(
        hints.contains("next"),
        !status.is_empty(),
        "the search strip goes with its counter: {hints}"
    );
    assert!(hints.contains(&status), "{hints}");
    Shown {
        hit: cx.read(|cx| {
            let hit = viewer.read(cx).list_hit();
            hit.map(|hit| hit.query.clone()).unwrap_or_default()
        }),
        current: probe("viewer.search.current_text").to_lowercase(),
        status,
        panel: f.probe(cx, "agent.counter"),
        row: f.probe(cx, "agent.selected"),
    }
}

/// `hit` is highlighted (`""`: none), nothing of the Within search is.
fn hit(query: &str, panel: &str, row: &str) -> Shown {
    Shown {
        hit: query.into(),
        current: String::new(),
        status: String::new(),
        panel: panel.into(),
        row: row.into(),
    }
}

/// The live search's match `counter` is the current one.
fn within(text: &str, counter: &str, row: &str) -> Shown {
    Shown {
        hit: String::new(),
        current: text.into(),
        status: counter.into(),
        panel: counter.into(),
        row: row.into(),
    }
}

fn key(f: &PanelFixture, cx: &mut TestAppContext, keys: &str) {
    cx.simulate_keystrokes(f.handle, keys);
    f.wait_idle(cx);
}

/// Deep search for `query`, then its hit in the conversation `path` opened;
/// `path` stays shown when it is.
fn open_deep_hit(f: &PanelFixture, cx: &mut TestAppContext, query: &str, path: &Path) {
    let deep = cx.read(|cx| f.ws.read(cx).deep().clone());
    cx.update_window(f.handle, |_, window, cx| {
        deep.update(cx, |deep, cx| {
            deep.set_query(query, window, cx);
            deep.run(cx);
        })
    })
    .unwrap();
    cx.executor().allow_parking();
    let deadline = std::time::Instant::now() + super::WAIT;
    loop {
        cx.run_until_parked();
        if !cx.read(|cx| deep.read(cx).is_running(cx)) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "the search ends");
        std::thread::sleep(std::time::Duration::from_millis(3));
    }
    let results = cx.read(|cx| deep.read(cx).results().clone());
    let hit = cx.read(|cx| {
        let crate::deep_search::results::Body::Search(model) = results.read(cx).body() else {
            panic!("search rows");
        };
        (0..model.hits)
            .find(|ix| {
                let info = model.hit(*ix).unwrap().info.as_ref();
                info.is_some_and(|info| info.path == path)
            })
            .expect("a hit in the conversation")
    });
    cx.update_window(f.handle, |_, window, cx| {
        results.update(cx, |results, cx| {
            results.hit_action(hit, HitAction::Open, window, cx)
        })
    })
    .unwrap();
    cx.run_until_parked();
    let viewer = cx.read(|cx| f.ws.read(cx).viewer().clone());
    wait_viewer_ready(cx, f.handle, &viewer);
    f.wait_idle(cx);
}

fn erase_deep_query(f: &PanelFixture, cx: &mut TestAppContext) {
    cx.dispatch_action(f.handle, crate::actions::FocusDeepSearch);
    f.render(cx);
    let deep = cx.read(|cx| f.ws.read(cx).deep().clone());
    cx.update_window(f.handle, |_, window, cx| {
        deep.update(cx, |deep, cx| deep.focus_query(window, cx))
    })
    .unwrap();
    key(f, cx, "secondary-a backspace");
}

fn focus_viewer(f: &PanelFixture, cx: &mut TestAppContext) {
    let viewer = cx.read(|cx| f.ws.read(cx).viewer().clone());
    cx.update_window(f.handle, |_, window, cx| {
        viewer.update(cx, |viewer, cx| viewer.focus(window, cx))
    })
    .unwrap();
}

fn agent_query(f: &PanelFixture, cx: &TestAppContext) -> String {
    f.probe(cx, "agent.query")
}

/// A Deep search hit in the conversation searched within covers the search's
/// highlights and with them its counter, in the status bar and in the panel;
/// F3, a click on a row, erasing the Deep search query and Ctrl+F bring both
/// back, at the position they had.
#[gpui_kit::test]
fn a_deep_search_hit_covers_the_counter_with_the_matches(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    let corpus = agent_corpus(&world);
    let f = PanelFixture::open(cx, &world, &[], &corpus.retry, AgentTab::Within);
    cx.simulate_input(f.handle, "retry");
    // By relevance: the answer's four matches or the question's one first.
    let total = 4;
    let at = |n: usize| format!("{n}/{total}");
    let all = format!("{total} matches");
    let first = shown(&f, cx);
    assert_eq!(first, within("retry", &at(1), "0"));
    key(&f, cx, NEXT_MATCH_KEY);
    let second = shown(&f, cx);
    assert_eq!(second, within("retry", &at(2), &second.row));
    let row = second.row.clone();

    open_deep_hit(&f, cx, "refresh", &corpus.retry);
    assert_eq!(shown(&f, cx), hit("refresh", &all, &row));

    // F3 goes on from the second match, Shift+F3 back.
    key(&f, cx, NEXT_MATCH_KEY);
    let third = shown(&f, cx);
    assert_eq!(third, within("retry", &at(3), &third.row));
    key(&f, cx, PREV_MATCH_KEY);
    assert_eq!(shown(&f, cx), second);
    open_deep_hit(&f, cx, "refresh", &corpus.retry);
    key(&f, cx, PREV_MATCH_KEY);
    assert_eq!(shown(&f, cx), first);

    // A click on the selected row shows its current match.
    open_deep_hit(&f, cx, "refresh", &corpus.retry);
    assert_eq!(shown(&f, cx), hit("refresh", &all, "0"));
    cx.update_window(f.handle, |_, window, cx| {
        window.click("agent-within-match-0", cx)
    })
    .unwrap();
    assert_eq!(shown(&f, cx), first);

    // The Deep search query erased, or Ctrl+F: the matches are seen again.
    open_deep_hit(&f, cx, "refresh", &corpus.retry);
    erase_deep_query(&f, cx);
    assert_eq!(shown(&f, cx), first);
    open_deep_hit(&f, cx, "refresh", &corpus.retry);
    key(&f, cx, "secondary-f");
    assert_eq!(shown(&f, cx), first);

    // Typing in Within replaces the hit.
    open_deep_hit(&f, cx, "refresh", &corpus.retry);
    key(&f, cx, "secondary-f");
    cx.simulate_input(f.handle, "backoff");
    assert_eq!(shown(&f, cx), within("backoff", "1/1", "0"));
}

/// Esc and closing the panel act on what is seen: the query of a covered
/// search stays, and a Deep search hit stays when Within's query goes.
#[gpui_kit::test]
fn ending_the_search_leaves_a_deep_search_hit(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    let corpus = agent_corpus(&world);
    let f = PanelFixture::open(cx, &world, &[], &corpus.retry, AgentTab::Within);
    cx.simulate_input(f.handle, "retry");
    f.wait_idle(cx);
    open_deep_hit(&f, cx, "refresh", &corpus.retry);

    // Esc in the transcript: message navigation, then back to the list.
    focus_viewer(&f, cx);
    key(&f, cx, "escape");
    assert_eq!(agent_query(&f, cx), "retry");
    key(&f, cx, "escape");
    assert_eq!(agent_query(&f, cx), "retry", "nothing of it was seen");
    let focus = cx
        .update_window(f.handle, |_, window, cx| {
            f.ws.update(cx, |ws, cx| ws.qa_probe("focus", window, cx))
        })
        .unwrap();
    assert_eq!(focus.as_deref(), Some("list"));
    assert_eq!(shown(&f, cx), hit("refresh", "4 matches", "0"));

    // The matches shown: Esc clears them.
    key(&f, cx, NEXT_MATCH_KEY);
    focus_viewer(&f, cx);
    key(&f, cx, "escape");
    key(&f, cx, "escape");
    assert_eq!(shown(&f, cx), hit("", "", "none"));
    assert_eq!(agent_query(&f, cx), "");

    // Esc in the panel clears its query only.
    key(&f, cx, "secondary-f");
    cx.simulate_input(f.handle, "retry");
    f.wait_idle(cx);
    open_deep_hit(&f, cx, "refresh", &corpus.retry);
    f.with(cx, |panel, window, cx| panel.clear_within_query(window, cx));
    assert_eq!(shown(&f, cx), hit("refresh", "", "none"));

    // Closing the panel ends its search only.
    key(&f, cx, "secondary-f");
    cx.simulate_input(f.handle, "retry");
    f.wait_idle(cx);
    open_deep_hit(&f, cx, "refresh", &corpus.retry);
    f.with(cx, |panel, _, cx| panel.hide(cx));
    assert_eq!(shown(&f, cx), hit("refresh", "", "none"));
    // F3 opens it again on the matches, the next one shows the first.
    key(&f, cx, NEXT_MATCH_KEY);
    let back = shown(&f, cx);
    assert_eq!((back.hit.as_str(), back.status.as_str()), ("", "4 matches"));
    assert_eq!(back.panel, back.status);
    key(&f, cx, NEXT_MATCH_KEY);
    assert_eq!(shown(&f, cx), within("retry", "1/4", "0"));
}

/// A Deep search hit in another conversation: the query is searched there,
/// under the hit; F3 shows its first match.
#[gpui_kit::test]
fn a_deep_search_hit_in_another_conversation_covers_the_search_there(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    let corpus = agent_corpus(&world);
    let f = PanelFixture::open(cx, &world, &[], &corpus.retry, AgentTab::Within);
    cx.simulate_input(f.handle, "the");
    f.wait_idle(cx);
    key(&f, cx, NEXT_MATCH_KEY);
    open_deep_hit(&f, cx, "session", &corpus.login);
    let covered = shown(&f, cx);
    assert!(covered.panel.ends_with(" matches"), "{covered:?}");
    assert_eq!(covered, hit("session", &covered.panel, "0"));
    let total = covered.panel.trim_end_matches(" matches");
    key(&f, cx, NEXT_MATCH_KEY);
    assert_eq!(shown(&f, cx), within("the", &format!("1/{total}"), "0"));
}

/// Semantic and Hybrid: their hit is one like Deep search's. The panel's
/// position is there while the viewer shows their hit, and that goes with
/// their own query, not with Deep search's.
#[gpui_kit::test]
fn a_hybrid_hit_and_a_deep_search_hit_replace_each_other(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    let corpus = agent_corpus(&world);
    let f = PanelFixture::open(cx, &world, &[], &corpus.retry, AgentTab::Within);
    install_agent_embedder(cx);
    let run = |cx: &mut TestAppContext, query: &str| {
        f.with(cx, |panel, window, cx| {
            panel.set_within_mode(ModeChoice::Hybrid, cx);
            let input = panel.within.query.clone();
            input.update(cx, |input, cx| input.set_value(query, window, cx));
            panel.run_within(cx);
        });
        f.wait_idle(cx);
    };
    run(cx, "retry");
    let count: usize = f.probe(cx, "agent.rows").parse().unwrap();
    assert!(count >= 3, "{count} rows");
    let all = format!("{count} results");
    let at = |n: usize| format!("{n}/{count}");
    assert_eq!(shown(&f, cx), hit("", &all, "0"));
    key(&f, cx, NEXT_MATCH_KEY);
    assert_eq!(shown(&f, cx), hit("retry", &at(1), "0"));
    key(&f, cx, NEXT_MATCH_KEY);
    assert_eq!(shown(&f, cx), hit("retry", &at(2), "1"));

    // Deep search's hit takes the place, F3 goes on.
    open_deep_hit(&f, cx, "refresh", &corpus.retry);
    assert_eq!(shown(&f, cx), hit("refresh", &all, "1"));
    key(&f, cx, NEXT_MATCH_KEY);
    assert_eq!(shown(&f, cx), hit("retry", &at(3), "2"));

    // Erasing Deep search's query leaves the hit of Within.
    erase_deep_query(&f, cx);
    assert_eq!(shown(&f, cx), hit("retry", &at(3), "2"));

    // A selected row is not shown yet: F3 shows it.
    let results = f.results(cx, AgentTab::Within);
    results.update(cx, |results, cx| results.select(0, cx));
    assert_eq!(shown(&f, cx), hit("retry", &all, "0"));
    key(&f, cx, NEXT_MATCH_KEY);
    assert_eq!(shown(&f, cx), hit("retry", &at(1), "0"));

    // Another search replaces the rows and the hit of the old ones.
    run(cx, "refresh");
    let rows = f.probe(cx, "agent.rows");
    assert_eq!(shown(&f, cx), hit("", &format!("{rows} results"), "0"));
    key(&f, cx, NEXT_MATCH_KEY);
    assert_eq!(shown(&f, cx), hit("refresh", &format!("1/{rows}"), "0"));

    // Closing the panel ends the highlights; Deep search's hit stays.
    f.with(cx, |panel, _, cx| panel.hide(cx));
    assert_eq!(shown(&f, cx).hit, "");
    f.with(cx, |panel, window, cx| {
        panel.show_tab(AgentTab::Within, window, cx)
    });
    open_deep_hit(&f, cx, "backoff", &corpus.retry);
    f.with(cx, |panel, _, cx| panel.hide(cx));
    assert_eq!(shown(&f, cx).hit, "backoff");

    // A row of these results, clicked while another conversation is shown.
    f.with(cx, |panel, window, cx| {
        panel.show_tab(AgentTab::Within, window, cx)
    });
    f.open_conversation(cx, &corpus.login, Some(AgentTab::Within));
    assert_eq!(shown(&f, cx), hit("", &format!("{rows} results"), "0"));
    results.update(cx, |results, cx| results.open_index(0, false, None, cx));
    assert_eq!(shown(&f, cx), hit("refresh", &format!("1/{rows}"), "0"));

    // The mode changed: the live search takes over.
    f.with(cx, |panel, _, cx| {
        panel.set_within_mode(ModeChoice::Lexical, cx)
    });
    let live = shown(&f, cx);
    assert_eq!((live.hit.as_str(), live.row.as_str()), ("", "0"));
    assert!(live.status.starts_with("1/"), "{live:?}");
    assert_eq!(live.status, live.panel);
}
