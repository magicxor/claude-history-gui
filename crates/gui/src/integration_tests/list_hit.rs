//! The list's search hit in the previewed conversation (upstream 411e227
//! list preview; L-109, DESIGN §9.8a): the debounced preview of a search
//! result opens at its hit, a refined query re-anchors it without a new
//! build, a cleared query or a search within it drops the hit's highlights.

use std::path::PathBuf;
use std::time::Duration;

use claude_history_core::browser::ListHit;
use claude_history_core::display_format::HighlightQuery;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext, px};

use super::{probe, render, viewer_of};
use crate::keymap::NEXT_MATCH_KEY;
use crate::list::rows::{RowContext, build_row_model, literal_mode};
use crate::model::{HitOrigin, OpenRequest, RevealHit, RevealKind, RevealRequest};
use crate::test_support::TestWorld;
use crate::test_support::fixtures_list::{ListFixture, SessionSpec, install_fake_embedder};
use crate::test_support::fixtures_viewer::wait_viewer_ready;
use crate::viewer::ViewerPane;
use crate::viewer::nav;
use crate::viewer::search::Emphasis;

/// `n` alternating filler messages of three paragraphs each.
fn filler(n: usize) -> Vec<(&'static str, String)> {
    (0..n)
        .map(|ix| {
            let role = if ix % 2 == 0 { "user" } else { "assistant" };
            let text = format!(
                "Filler message {ix} body.\n\nSecond paragraph of filler {ix}.\n\nThird paragraph."
            );
            (role, text)
        })
        .collect()
}

/// Write a session of `messages`, its last message `hours_ago` hours ago.
fn session(
    world: &TestWorld,
    number: u32,
    messages: &[(&'static str, String)],
    hours_ago: i64,
) -> PathBuf {
    let refs: Vec<(&str, &str)> = messages
        .iter()
        .map(|(role, text)| (*role, text.as_str()))
        .collect();
    let start = chrono::Utc::now()
        - chrono::Duration::hours(hours_ago)
        - chrono::Duration::minutes(messages.len() as i64);
    SessionSpec::new("proj", number)
        .messages(&refs)
        .start(start)
        .write(world)
}

/// The dialogue of upstream's `list_preview_anchors_on_the_first_match`
/// between `fillers` filler messages before and 20 after, newest; and an
/// older session without it.
fn dialogue_world(fillers: usize) -> (TestWorld, PathBuf) {
    let world = TestWorld::new();
    let mut messages = filler(fillers);
    for (role, text) in [
        ("user", "set up the tunnel"),
        ("assistant", "the tunnel is up"),
        ("user", "now rotate the token"),
        ("assistant", "rotated the token and restarted"),
    ] {
        messages.push((role, text.to_string()));
    }
    messages.extend(filler(20));
    let path = session(&world, 1, &messages, 1);
    session(&world, 2, &filler(4), 48);
    (world, path)
}

/// Draw frames until the hit is in place.
fn place(cx: &mut TestAppContext, handle: AnyWindowHandle, viewer: &Entity<ViewerPane>) {
    for _ in 0..6 {
        render(cx, handle);
    }
    assert!(
        !cx.read(|cx| viewer.read(cx).hit_placing()),
        "the hit was placed"
    );
}

/// Let the debounced preview (or hit) land, then place it.
fn preview(cx: &mut TestAppContext, f: &ListFixture) -> Entity<ViewerPane> {
    f.wait_idle(cx);
    cx.executor().advance_clock(Duration::from_millis(200));
    cx.run_until_parked();
    let viewer = viewer_of(cx, &f.ws);
    wait_viewer_ready(cx, f.handle, &viewer);
    place(cx, f.handle, &viewer);
    viewer
}

/// The text of the line the viewer's list hit is at.
fn hit_line(cx: &TestAppContext, viewer: &Entity<ViewerPane>) -> Option<String> {
    cx.read(|cx| {
        let viewer = viewer.read(cx);
        let anchor = viewer.hit_anchor()?;
        let items = viewer.items()?;
        let text = &items[anchor.item].segments[anchor.segment].text;
        Some(text[anchor.line.clone()].to_string())
    })
}

/// L-109 (upstream `list_preview_anchors_on_the_first_match`): the
/// previewed result opens at the first line matching the query, its
/// message on top and focused; the list keeps the focus.
#[gpui_kit::test]
fn l109_the_previewed_result_opens_at_its_hit(cx: &mut TestAppContext) {
    let (world, path) = dialogue_world(30);
    let f = ListFixture::open_loaded(cx, &world, &[]);
    f.type_text(cx, "token");
    let viewer = preview(cx, &f);

    assert_eq!(
        cx.read(|cx| viewer.read(cx).target().map(|t| t.path.clone())),
        Some(path)
    );
    assert_eq!(
        cx.read(|cx| viewer.read(cx).list_hit().map(|hit| hit.query.clone())),
        Some("token".to_string())
    );
    assert_eq!(
        hit_line(cx, &viewer).as_deref(),
        Some("now rotate the token")
    );
    cx.read(|cx| {
        let viewer = viewer.read(cx);
        let anchor = viewer.hit_anchor().unwrap();
        assert_eq!(
            viewer.nav().highlighted(),
            anchor.position,
            "its message is focused"
        );
        let info = viewer.build_info().unwrap();
        let first = nav::first_item_of(&info, anchor.position.unwrap()).unwrap();
        let list = viewer.list_state();
        let viewport = list.viewport_bounds();
        let top = list
            .bounds_for_item(first)
            .expect("the message is drawn")
            .top();
        assert!(
            (top - viewport.top()).abs() < px(1.),
            "the message starts at the top: {top:?} vs {viewport:?}"
        );
        assert!(list.logical_scroll_top().item_ix > 0, "not at the top");
        let matches = viewer.hit_matches().expect("highlighted");
        let emphases: Vec<Emphasis> = matches.values().flatten().map(|m| m.2).collect();
        assert_eq!(emphases.len(), 2, "both matches are highlighted");
        assert_eq!(
            emphases.iter().filter(|e| **e == Emphasis::Hit).count(),
            1,
            "the hit message's match is the hit, the other one secondary"
        );
    });
    assert_eq!(
        probe(cx, f.handle, &f.ws, "focus"),
        "list",
        "the list keeps focus"
    );
    let hit = cx
        .read(|cx| viewer.read(cx).qa_probe("viewer.hit_line", cx))
        .unwrap();
    assert_eq!(hit, "now rotate the token");
}

/// L-109: a hit deep inside a long message sits a third of the way down
/// the viewport (upstream `ListPreview::scroll_offset`).
#[gpui_kit::test]
fn l109_a_hit_deep_in_its_message_sits_a_third_of_the_way_down(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    let mut paragraphs: Vec<String> = (0..200)
        .map(|ix| format!("Filler paragraph {ix} of the long message."))
        .collect();
    paragraphs.push("now rotate the token".to_string());
    paragraphs.extend((0..60).map(|ix| format!("Closing paragraph {ix}.")));
    let messages = vec![
        ("user", "a long question".to_string()),
        ("assistant", paragraphs.join("\n\n")),
    ];
    session(&world, 1, &messages, 1);
    session(&world, 2, &filler(4), 48);
    let f = ListFixture::open_loaded(cx, &world, &[]);
    f.type_text(cx, "token");
    let viewer = preview(cx, &f);
    assert_eq!(
        hit_line(cx, &viewer).as_deref(),
        Some("now rotate the token")
    );

    let (item, segment, byte) = cx.read(|cx| {
        let anchor = viewer.read(cx).hit_anchor().unwrap().clone();
        (anchor.item, anchor.segment, anchor.byte)
    });
    viewer.update(cx, |viewer, cx| {
        viewer.request_text_probe(item, segment, byte, cx)
    });
    render(cx, f.handle);
    cx.read(|cx| {
        let viewer = viewer.read(cx);
        let y = viewer.text_probe().expect("the hit is drawn").y;
        let viewport = viewer.list_state().viewport_bounds();
        let third = viewport.size.height / 3.;
        let below_top = y - viewport.top();
        assert!(
            (below_top - third).abs() < px(30.),
            "the hit sits a third of the way down: {below_top:?} vs {third:?}"
        );
        let anchor = viewer.hit_anchor().unwrap();
        assert_eq!(viewer.nav().highlighted(), anchor.position);
    });
}

/// L-109 (upstream `list_preview_needs_a_query`): with a blank query the
/// selected row previews at the top, with nothing highlighted.
#[gpui_kit::test]
fn l109_a_blank_query_previews_at_the_top(cx: &mut TestAppContext) {
    let (world, path) = dialogue_world(30);
    let f = ListFixture::open_loaded(cx, &world, &[]);
    f.type_text(cx, " ");
    let viewer = preview(cx, &f);
    assert_eq!(
        cx.read(|cx| viewer.read(cx).target().map(|t| t.path.clone())),
        Some(path)
    );
    cx.read(|cx| {
        let viewer = viewer.read(cx);
        assert!(viewer.list_hit().is_none());
        assert!(viewer.hit_anchor().is_none());
        assert!(viewer.hit_matches().is_none());
        assert!(!viewer.nav().is_active());
        assert_eq!(viewer.list_state().logical_scroll_top().item_ix, 0);
    });
}

/// L-109 (upstream 917758a `list_preview_keeps_showing_the_conversation_while_the_
/// query_changes`): typing more of the query re-anchors the conversation
/// shown without building it again.
#[gpui_kit::test]
fn l109_typing_more_re_anchors_without_a_rebuild(cx: &mut TestAppContext) {
    let (world, path) = dialogue_world(30);
    let f = ListFixture::open_loaded(cx, &world, &[]);
    f.type_text(cx, "rotate");
    let viewer = preview(cx, &f);
    assert_eq!(
        hit_line(cx, &viewer).as_deref(),
        Some("now rotate the token")
    );
    let builds = cx.read(|cx| viewer.read(cx).completed_builds());

    f.type_text(cx, "d");
    f.wait_idle(cx);
    assert!(
        cx.read(|cx| f.ws.read(cx).has_pending_hit()),
        "debounced like a preview"
    );
    assert_eq!(
        cx.read(|cx| viewer.read(cx).list_hit().map(|hit| hit.query.clone())),
        Some("rotate".to_string())
    );
    let viewer = preview(cx, &f);
    assert_eq!(
        cx.read(|cx| viewer.read(cx).target().map(|t| t.path.clone())),
        Some(path)
    );
    assert_eq!(
        cx.read(|cx| viewer.read(cx).list_hit().map(|hit| hit.query.clone())),
        Some("rotated".to_string())
    );
    assert_eq!(
        hit_line(cx, &viewer).as_deref(),
        Some("rotated the token and restarted")
    );
    assert_eq!(
        cx.read(|cx| viewer.read(cx).completed_builds()),
        builds,
        "re-anchored, not rebuilt"
    );
    cx.read(|cx| {
        let viewer = viewer.read(cx);
        assert_eq!(
            viewer.nav().highlighted(),
            viewer.hit_anchor().unwrap().position
        );
    });
}

/// L-109: a search within the conversation replaces the hit's highlights; clearing the list's
/// query drops them and leaves the conversation where it is.
#[gpui_kit::test]
fn l109_a_search_within_or_a_cleared_query_drops_the_hit(cx: &mut TestAppContext) {
    let (world, path) = dialogue_world(30);
    let f = ListFixture::open_loaded(cx, &world, &[]);
    f.type_text(cx, "token");
    let viewer = preview(cx, &f);
    assert!(cx.read(|cx| viewer.read(cx).hit_matches().is_some()));

    // The list's query cleared (Esc in the search input).
    f.press(cx, "escape");
    let viewer = preview(cx, &f);
    assert_eq!(
        cx.read(|cx| viewer.read(cx).target().map(|t| t.path.clone())),
        Some(path.clone())
    );
    cx.read(|cx| {
        let viewer = viewer.read(cx);
        assert!(viewer.list_hit().is_none());
        assert!(viewer.hit_matches().is_none());
        assert!(
            viewer.list_state().logical_scroll_top().item_ix > 0,
            "the viewport stays"
        );
    });

    // Again at the hit, then a search within the conversation.
    f.type_text(cx, "token");
    let viewer = preview(cx, &f);
    assert!(cx.read(|cx| viewer.read(cx).hit_matches().is_some()));
    cx.update_window(f.handle, |_, window, cx| {
        viewer.update(cx, |viewer, cx| viewer.focus(window, cx))
    })
    .unwrap();
    render(cx, f.handle);
    f.press(cx, "secondary-f");
    cx.simulate_input(f.handle, "tunnel");
    render(cx, f.handle);
    cx.read(|cx| {
        let viewer = viewer.read(cx);
        assert!(viewer.list_hit().is_none(), "the search replaced the hit");
        assert!(viewer.hit_matches().is_none());
        assert_eq!(viewer.found().map(|found| found.total), Some(2));
    });

    // The list's hit covers the search; Ctrl+F in the list goes back to it.
    f.press(cx, "secondary-1");
    f.press(cx, "escape");
    f.type_text(cx, "token");
    let viewer = preview(cx, &f);
    assert!(cx.read(|cx| viewer.read(cx).hit_matches().is_some()));
    f.press(cx, "secondary-f");
    f.wait_idle(cx);
    render(cx, f.handle);
    cx.read(|cx| {
        let viewer = viewer.read(cx);
        assert!(viewer.list_hit().is_none(), "the search is shown again");
        assert_eq!(viewer.found().map(|found| found.total), Some(2));
    });
}

/// §9.8a: the list's hit covers the counter of a Within search together with
/// its matches; F3 goes on with the search, and erasing the list's query
/// brings the matches back but leaves a hit Deep search opened.
#[gpui_kit::test]
fn the_lists_hit_covers_the_within_counter(cx: &mut TestAppContext) {
    let (world, path) = dialogue_world(30);
    let f = ListFixture::open_loaded(cx, &world, &[]);
    let viewer = preview(cx, &f);
    f.press(cx, "secondary-f");
    cx.simulate_input(f.handle, "tunnel");
    // The status bar's counter, the panel's, the hit's query.
    let state = |cx: &mut TestAppContext| {
        cx.run_until_parked();
        render(cx, f.handle);
        cx.read(|cx| {
            let v = viewer.read(cx);
            (
                v.qa_probe("viewer.search.counter", cx).unwrap(),
                v.agent_panel().read(cx).match_counter(),
                v.list_hit().map(|hit| hit.query.clone()),
            )
        })
    };
    let at = |status: &str, panel: &str, hit: Option<&str>| {
        (status.to_string(), panel.to_string(), hit.map(String::from))
    };
    preview(cx, &f);
    assert_eq!(state(cx), at("1/2", "1/2", None));

    f.press(cx, "secondary-1");
    f.type_text(cx, "token");
    preview(cx, &f);
    assert_eq!(state(cx), at("", "2 matches", Some("token")));
    f.press(cx, NEXT_MATCH_KEY);
    assert_eq!(state(cx), at("2/2", "2/2", None));

    // The list's hit again, then its query erased.
    f.press(cx, "secondary-1");
    f.press(cx, "escape");
    f.type_text(cx, "rotate");
    preview(cx, &f);
    assert_eq!(state(cx), at("", "2 matches", Some("rotate")));
    f.press(cx, "escape");
    preview(cx, &f);
    assert_eq!(state(cx), at("2/2", "2/2", None));

    // A Deep search hit does not go with the list's query.
    f.type_text(cx, "token");
    preview(cx, &f);
    let target = cx.read(|cx| viewer.read(cx).target().cloned()).unwrap();
    let reveal = RevealRequest {
        path,
        full_ref: None,
        kind: RevealKind::AgentOrdinal {
            ordinal: 34,
            hint: Default::default(),
        },
        hit: Some(RevealHit {
            hit: ListHit {
                query: "restarted".to_string(),
                evidence: None,
            },
            last_ordinal: 34,
            origin: HitOrigin::DeepSearch,
        }),
    };
    cx.update_window(f.handle, |_, window, cx| {
        f.ws.update(cx, |ws, cx| {
            let req = OpenRequest::new(target, false).with_reveal(reveal);
            ws.open_request(req, true, window, cx)
        })
    })
    .unwrap();
    assert_eq!(state(cx), at("", "2 matches", Some("restarted")));
    f.press(cx, "escape");
    preview(cx, &f);
    assert_eq!(state(cx), at("", "2 matches", Some("restarted")));
}

/// L-109: a double-click on the row of the conversation shown, within the
/// debounce of a cleared query, leaves no stale hit (the open is not a
/// captured action, so nothing flushes the pending hit first).
#[gpui_kit::test]
fn l109_an_open_within_the_debounce_of_a_cleared_query_drops_the_hit(cx: &mut TestAppContext) {
    let (world, path) = dialogue_world(30);
    let f = ListFixture::open_loaded(cx, &world, &[]);
    f.type_text(cx, "token");
    let viewer = preview(cx, &f);
    assert!(cx.read(|cx| viewer.read(cx).list_hit().is_some()));

    f.press(cx, "escape");
    f.wait_idle(cx);
    assert!(
        cx.read(|cx| f.ws.read(cx).has_pending_hit()),
        "the cleared query waits for the debounce"
    );
    let target = cx.read(|cx| viewer.read(cx).target().cloned()).unwrap();
    assert_eq!(target.path, path);
    f.list.update(cx, |_, cx| {
        cx.emit(crate::list::ListPaneEvent::OpenRequested {
            target,
            focus_viewer: true,
            agent_tab: None,
        })
    });
    f.wait_idle(cx);
    cx.read(|cx| {
        let viewer = viewer.read(cx);
        assert!(viewer.list_hit().is_none());
        assert!(viewer.hit_matches().is_none());
    });
}

/// Assert the hit's first match is drawn inside the viewport.
fn assert_hit_in_view(cx: &mut TestAppContext, f: &ListFixture, viewer: &Entity<ViewerPane>) {
    let (item, segment, byte) = cx.read(|cx| {
        let anchor = viewer.read(cx).hit_anchor().expect("a hit").clone();
        (anchor.item, anchor.segment, anchor.byte)
    });
    viewer.update(cx, |viewer, cx| {
        viewer.request_text_probe(item, segment, byte, cx)
    });
    render(cx, f.handle);
    cx.read(|cx| {
        let viewer = viewer.read(cx);
        let y = viewer.text_probe().expect("the hit is drawn").y;
        let viewport = viewer.list_state().viewport_bounds();
        assert!(
            y >= viewport.top() && y <= viewport.bottom() - px(12.),
            "the hit is in view: {y:?} in {viewport:?}"
        );
    });
}

/// §9.8a (fork): a hit deep inside one long paragraph (a single item far
/// taller than the viewport) is scrolled into view.
#[gpui_kit::test]
fn a_hit_deep_in_one_long_paragraph_is_in_view(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    let mut words: Vec<String> = (0..1500).map(|ix| format!("filler{ix}")).collect();
    words.insert(1400, "rotate the token".to_string());
    let messages = vec![
        ("user", "a long question".to_string()),
        ("assistant", words.join(" ")),
        ("user", "thanks".to_string()),
    ];
    session(&world, 1, &messages, 1);
    session(&world, 2, &filler(4), 48);
    let f = ListFixture::open_loaded(cx, &world, &[]);
    f.type_text(cx, "token");
    let viewer = preview(cx, &f);
    assert_hit_in_view(cx, &f, &viewer);
}

/// §9.8a (fork): a hit deep inside a long code block (split into several
/// chunk items) is scrolled into view.
#[gpui_kit::test]
fn a_hit_deep_in_a_long_code_block_is_in_view(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    let mut code: Vec<String> = (0..400).map(|ix| format!("let x{ix} = {ix};")).collect();
    code.insert(350, "rotate_the_token();".to_string());
    let answer = format!("Here:\n\n```rust\n{}\n```\n\nDone.", code.join("\n"));
    let messages = vec![("user", "show the code".to_string()), ("assistant", answer)];
    session(&world, 1, &messages, 1);
    session(&world, 2, &filler(4), 48);
    let f = ListFixture::open_loaded(cx, &world, &[]);
    f.type_text(cx, "rotate_the_token");
    let viewer = preview(cx, &f);
    assert_hit_in_view(cx, &f, &viewer);
}

/// §9.8a (fork): a click on the row already shown brings its hit back into
/// view after the viewer was scrolled away from it.
#[gpui_kit::test]
fn a_click_on_the_shown_row_brings_its_hit_back(cx: &mut TestAppContext) {
    let (world, path) = dialogue_world(30);
    let f = ListFixture::open_loaded(cx, &world, &[]);
    f.type_text(cx, "token");
    let viewer = preview(cx, &f);
    assert_hit_in_view(cx, &f, &viewer);
    viewer.update(cx, |viewer, _| {
        viewer
            .list_state()
            .scroll_to(gpui_kit::ListOffset::default())
    });
    render(cx, f.handle);
    assert_eq!(
        cx.read(|cx| viewer.read(cx).list_state().logical_scroll_top().item_ix),
        0
    );
    let position = f.selected_position(cx).expect("a selected row");
    f.with_window(cx, |list, window, cx| {
        list.on_row_click(position, &path, false, window, cx)
    });
    cx.run_until_parked();
    place(cx, f.handle, &viewer);
    assert!(cx.read(|cx| viewer.read(cx).list_state().logical_scroll_top().item_ix) > 0);
    assert_hit_in_view(cx, &f, &viewer);
    // Erasing a Deep search query drops only a hit a Deep search opened.
    viewer.update(cx, |viewer, cx| {
        viewer.drop_hit_of(HitOrigin::DeepSearch, cx)
    });
    assert!(cx.read(|cx| viewer.read(cx).list_hit().is_some()));
}

/// The highlighted pieces of the selected row's preview and context lines.
fn row_highlights(f: &ListFixture, cx: &TestAppContext) -> Vec<String> {
    f.read(cx, |list, _| {
        let browser = list.browser();
        let query = HighlightQuery::parse(browser.query());
        let ctx = RowContext {
            query: &query,
            now: chrono::Local::now(),
            literal: literal_mode(browser.query()),
            multiple_sources: false,
            pane_width_px: 900.0,
            rem_px: 16.0,
        };
        let row = build_row_model(browser, browser.selected().unwrap(), &ctx).unwrap();
        [Some(row.preview), row.context]
            .into_iter()
            .flatten()
            .flat_map(|line| {
                let pieces = line.highlights.iter();
                pieces
                    .map(|&(start, end)| line.text[start..end].to_string())
                    .collect::<Vec<_>>()
            })
            .collect()
    })
}

/// (fork) Letter case never matters in the list's literals: the session is
/// found, its row and the previewed transcript highlight the text as it is
/// written, in both search modes.
#[gpui_kit::test]
fn literals_in_another_letter_case_are_found_and_highlighted(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    let mut messages = filler(6);
    messages.push(("user", "raise the max_tokens limit please".to_string()));
    messages.push(("assistant", "вот ПРОВЕРКА поиска в тексте".to_string()));
    let path = session(&world, 1, &messages, 1);
    let decoy = [
        ("user", "raise the max tokens limit".to_string()),
        ("assistant", "проверка другого поиска".to_string()),
    ];
    session(&world, 2, &decoy, 48);
    ListFixture::init_app(cx, &world, &[]);
    install_fake_embedder(cx);
    let f = ListFixture::open_loaded(cx, &world, &[]);
    for (semantic, queries) in [
        (
            false,
            [
                ("MAX_TOKENS", "max_tokens"),
                ("raise \"Max_Tokens Limit\"", "max_tokens limit"),
                ("\"Проверка Поиска\"", "ПРОВЕРКА поиска"),
            ],
        ),
        (
            true,
            [
                ("raise \"MAX_TOKENS\"", "max_tokens"),
                ("\"Max_Tokens Limit\"", "max_tokens limit"),
                ("тексте \"Проверка Поиска\"", "ПРОВЕРКА поиска"),
            ],
        ),
    ] {
        if semantic {
            f.press(cx, "ctrl-t");
        }
        for (query, written) in queries {
            f.type_text(cx, query);
            let viewer = preview(cx, &f);
            assert_eq!(
                f.paths(cx),
                std::slice::from_ref(&path),
                "{query} semantic {semantic}"
            );
            let row = row_highlights(&f, cx);
            assert!(row.iter().any(|piece| piece == written), "{query}: {row:?}");
            let matches: Vec<(String, Emphasis)> = cx.read(|cx| {
                let viewer = viewer.read(cx);
                let items = viewer.items().unwrap();
                let matches = viewer.hit_matches().expect("highlighted");
                let texts = matches.iter().flat_map(|(&item, matches)| {
                    let segments = &items[item].segments;
                    matches.iter().map(move |(segment, range, emphasis)| {
                        (
                            segments[*segment].text[range.clone()].to_string(),
                            *emphasis,
                        )
                    })
                });
                texts.collect()
            });
            assert!(
                matches.contains(&(written.to_string(), Emphasis::Hit)),
                "{query} semantic {semantic}: {matches:?}"
            );
            f.press(cx, "escape");
            f.wait_idle(cx);
        }
    }
}
