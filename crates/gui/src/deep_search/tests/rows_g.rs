//! G tests of the result rows' look: the selected row keeps the selected
//! colour whatever has the focus and under the mouse, in every kind of row;
//! the row list's focus is an outline; text stays legible on the row's fill;
//! a semantic hit's preview has room in a narrow panel; only rows of several
//! conversations name theirs (DESIGN §5.4).

use gpui_kit::component::ThemeMode;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Background, Entity, Hsla, SharedString, TestAppContext,
};

use super::{DeepFixture, PanelFixture, render};
use crate::deep_search::form::ModeChoice;
use crate::deep_search::results::{Body, HitModel, ResultsView, hit_element_id, match_style};
use crate::model::{AgentTab, ConversationTarget, OpenRequest};
use crate::test_support::fixtures_agent::{agent_corpus, install_agent_embedder};
use crate::test_support::{TestWorld, open_main};
use crate::theme_tokens::{MIN_CONTRAST, contrast_ratio, flatten, roles};

/// What a row paints over its whole area: the fill (the last one wins) and
/// the colour of an outline.
#[derive(Debug, PartialEq)]
struct Painted {
    fill: Option<Background>,
    outline: Option<Background>,
}

fn painted(cx: &mut TestAppContext, handle: AnyWindowHandle, id: &SharedString) -> Painted {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let bounds = window
            .find(id.clone())
            .bounds()
            .scale(window.scale_factor());
        let same = |a: f32, b: f32| (a - b).abs() <= 1.0;
        let mut row = Painted {
            fill: None,
            outline: None,
        };
        for quad in window.painted_quads() {
            let area = quad.bounds;
            if !(same(area.origin.x.as_f32(), bounds.origin.x.as_f32())
                && same(area.origin.y.as_f32(), bounds.origin.y.as_f32())
                && same(area.size.width.as_f32(), bounds.size.width.as_f32())
                && same(area.size.height.as_f32(), bounds.size.height.as_f32()))
            {
                continue;
            }
            // GPUI paints a square border as the row's quad in the border's
            // colour, clipped to each side.
            if quad.content_mask.bounds.contains(&bounds.center()) {
                row.fill = Some(quad.background);
            } else {
                row.outline = Some(quad.background);
            }
        }
        row
    })
    .expect("the window is open")
}

/// Selects `clicked` with a real click and checks both rows with the mouse on
/// and off the selected one, with and without the focus in the row list.
fn check_rows(
    cx: &mut TestAppContext,
    handle: AnyWindowHandle,
    results: &Entity<ResultsView>,
    other: &SharedString,
    clicked: &SharedString,
) {
    let (active, hover, accent) = cx.read(|cx| {
        let roles = roles(cx);
        (roles.list_active, roles.list_hover, roles.accent)
    });
    let fill = |color: Hsla| Painted {
        fill: Some(color.into()),
        outline: None,
    };
    let plain = Painted {
        fill: None,
        outline: None,
    };
    assert_ne!(active, hover);
    render(cx, handle);
    cx.update_window(handle, |_, window, cx| window.click(clicked.clone(), cx))
        .unwrap();
    cx.run_until_parked();
    // The focus leaves the list (a click in the agent panel moves it itself).
    cx.update_window(handle, |_, window, cx| window.blur(cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        painted(cx, handle, clicked),
        fill(active),
        "{clicked}: under the mouse, the focus elsewhere"
    );
    assert_eq!(painted(cx, handle, other), plain, "{other}: not selected");

    let to_other = |cx: &mut TestAppContext| {
        cx.update_window(handle, |_, window, cx| window.hover(other.clone(), cx))
            .unwrap();
    };
    to_other(cx);
    assert_eq!(painted(cx, handle, other), fill(hover), "{other}: hovered");
    assert_eq!(
        painted(cx, handle, clicked),
        fill(active),
        "{clicked}: the mouse and the focus elsewhere"
    );

    // The focus in the list: the same fill, and an outline.
    cx.update_window(handle, |_, window, cx| {
        results.update(cx, |results, cx| results.focus_rows(window, cx))
    })
    .unwrap();
    assert_eq!(
        painted(cx, handle, clicked),
        Painted {
            fill: Some(active.into()),
            outline: Some(accent.into()),
        },
        "{clicked}: the focus in the list"
    );
    assert_eq!(painted(cx, handle, other).outline, None);
}

fn hit_ids(cx: &TestAppContext, results: &Entity<ResultsView>, id: &str) -> [SharedString; 2] {
    cx.read(|cx| match results.read(cx).body() {
        Body::Search(model) => [0, 1].map(|ix| hit_element_id(id, model.hit(ix).unwrap())),
        other => panic!("search rows, not {other:?}"),
    })
}

/// Within: Lexical rows and the hit rows of an agent search.
#[gpui_kit::test]
fn a_clicked_row_of_within_keeps_the_selected_color(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    let corpus = agent_corpus(&world);
    let f = PanelFixture::open(cx, &world, &[], &corpus.retry, AgentTab::Within);
    cx.simulate_keystrokes(f.handle, "secondary-f");
    cx.simulate_input(f.handle, "retry");
    f.wait_idle(cx);
    let results = f.results(cx, AgentTab::Within);
    let rows = [0, 1].map(|ix| SharedString::from(format!("agent-within-match-{ix}")));
    check_rows(cx, f.handle, &results, &rows[0], &rows[1]);

    install_agent_embedder(cx);
    f.with(cx, |panel, _, cx| {
        panel.set_within_mode(ModeChoice::Hybrid, cx);
        panel.run_within(cx);
    });
    f.wait_idle(cx);
    let rows = hit_ids(cx, &results, "agent-within");
    check_rows(cx, f.handle, &results, &rows[0], &rows[1]);
    // The preview has the row's width, not what the scores leave of it.
    for row in &rows {
        let (row, preview) = cx
            .update_window(f.handle, |_, window, _| {
                let preview = SharedString::from(format!("{row}-preview"));
                (window.find(row.clone()), window.find(preview))
            })
            .unwrap();
        assert!(
            preview.bounds().size.width > row.bounds().size.width * 0.8,
            "{preview:?} in {row:?}"
        );
    }
}

#[gpui_kit::test]
fn a_clicked_row_of_outline_and_read_keeps_the_selected_color(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    let corpus = agent_corpus(&world);
    let f = PanelFixture::open(cx, &world, &[], &corpus.retry, AgentTab::Outline);
    let results = f.results(cx, AgentTab::Outline);
    let rows = [1, 2].map(|m| SharedString::from(format!("agent-outline-outline-m{m}")));
    check_rows(cx, f.handle, &results, &rows[0], &rows[1]);

    let conversation = f.probe(cx, "agent.ref");
    f.with(cx, |panel, window, cx| {
        panel.show_tab(AgentTab::Read, window, cx);
        panel.set_refs(&format!("{conversation}:m1..m2"), window, cx);
        panel.run_read(cx);
    });
    f.wait_idle(cx);
    let results = f.results(cx, AgentTab::Read);
    let rows = cx.read(|cx| match results.read(cx).body() {
        Body::Read(model) => {
            let cards = &model.groups[0].cards;
            [0, 1].map(|ix| SharedString::from(format!("agent-read-card-{}", cards[ix].anchor)))
        }
        other => panic!("read cards, not {other:?}"),
    });
    check_rows(cx, f.handle, &results, &rows[0], &rows[1]);
}

#[gpui_kit::test]
fn a_clicked_hit_of_deep_search_keeps_the_selected_color(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    agent_corpus(&world);
    let f = DeepFixture::open(cx, &world, &[]);
    cx.simulate_keystrokes(f.handle, "secondary-2");
    f.search(cx, "retry");
    let rows = hit_ids(cx, &f.results, "deep-results");
    check_rows(cx, f.handle, &f.results, &rows[0], &rows[1]);
}

/// The first two hits of `results`, and whether each row shows a title.
fn titled(
    cx: &mut TestAppContext,
    handle: AnyWindowHandle,
    results: &Entity<ResultsView>,
    id: &str,
) -> [(HitModel, bool); 2] {
    render(cx, handle);
    let hits = cx.read(|cx| match results.read(cx).body() {
        Body::Search(model) => [0, 1].map(|ix| model.hit(ix).unwrap().clone()),
        other => panic!("search rows, not {other:?}"),
    });
    hits.map(|hit| {
        let row = hit_element_id(id, &hit);
        let title = cx
            .update_window(handle, |_, window, _| {
                window.find(row.clone());
                window.try_find(SharedString::from(format!("{row}-title")))
            })
            .unwrap();
        (hit, title.is_some())
    })
}

/// Within's rows do not repeat the conversation the panel names once, on
/// screen, in the tooltip or in the accessible name. That name stays the
/// title when another conversation is shown, or none that has one.
#[gpui_kit::test]
fn within_rows_do_not_name_the_conversation(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    let corpus = agent_corpus(&world);
    let f = PanelFixture::open(cx, &world, &[], &corpus.login, AgentTab::Within);
    install_agent_embedder(cx);
    // Opened from a read card: the target has no title.
    let retry = ConversationTarget::from_parsed_file(&corpus.retry, None);
    assert_eq!(*retry.title, *retry.file_stem);
    cx.update_window(f.handle, |_, window, cx| {
        f.ws.update(cx, |ws, cx| {
            ws.open_request(OpenRequest::new(retry, false), true, window, cx)
        })
    })
    .unwrap();
    f.wait_idle(cx);
    let results = f.results(cx, AgentTab::Within);
    for mode in [ModeChoice::Semantic, ModeChoice::Hybrid] {
        f.with(cx, |panel, window, cx| {
            panel.set_within_mode(mode, cx);
            panel
                .within
                .query
                .update(cx, |query, cx| query.set_value("retry", window, cx));
            panel.run_within(cx);
        });
        f.wait_idle(cx);
        for (hit, titled) in titled(cx, f.handle, &results, "agent-within") {
            assert!(!titled, "{mode:?}: {}", hit.title);
            assert_eq!(
                hit.tooltip(true),
                format!("score {}", hit.score_text()),
                "{mode:?}"
            );
            let label = hit.accessibility_label(true);
            assert!(
                label.starts_with(hit.source)
                    && label.contains(&hit.focus_label())
                    && !label.contains(&hit.title),
                "{label}"
            );
        }
        assert_eq!(f.probe(cx, "agent.set"), "Token refresh retry");
    }

    f.open_conversation(cx, &corpus.outline12, None);
    assert_eq!(f.probe(cx, "agent.stale"), "true");
    assert_eq!(f.probe(cx, "agent.set"), "Token refresh retry");
}

/// Deep search tells the conversations apart: flat rows have the title, a
/// group's rows are below it.
#[gpui_kit::test]
fn flat_rows_of_deep_search_name_their_conversation(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    agent_corpus(&world);
    let f = DeepFixture::open(cx, &world, &[]);
    cx.simulate_keystrokes(f.handle, "secondary-2");
    for flat in [true, false] {
        f.with(cx, |pane, _, cx| pane.set_flat(flat, cx));
        f.search(cx, "alpha");
        for (hit, titled) in titled(cx, f.handle, &f.results, "deep-results") {
            assert_eq!(titled, flat, "{}", hit.title);
            assert!(hit.tooltip(false).starts_with(&hit.full_ref));
            assert!(hit.accessibility_label(false).starts_with(&hit.title));
        }
    }
}

/// The texts of a row reach 4.5:1 on the fill of a selected and of a hovered
/// row, in both themes; so does the text of a match in it.
#[gpui_kit::test]
fn row_texts_are_legible_on_every_row_fill(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    open_main(cx, &world, &[]);
    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        let roles = cx.update(|cx| {
            gpui_kit::component::Theme::change(mode, None, cx);
            crate::theme_tokens::tune_chrome(cx);
            roles(cx)
        });
        for surface in [roles.background, roles.sidebar] {
            for (state, fill) in [
                ("selected", roles.list_active),
                ("hovered", roles.list_hover),
            ] {
                let row = flatten(surface, fill);
                let matched = match_style(&roles);
                for (name, text, on) in [
                    ("foreground", roles.foreground, row),
                    ("muted", roles.muted_foreground, row),
                    ("accent", roles.accent, row),
                    (
                        "match",
                        matched.color.unwrap(),
                        matched.background_color.unwrap(),
                    ),
                    ("marked line", roles.foreground, roles.match_background),
                ] {
                    let ratio = contrast_ratio(text, on, row);
                    assert!(
                        ratio >= MIN_CONTRAST,
                        "{mode:?} {state} {name}: {ratio:.2}:1"
                    );
                }
            }
        }
    }
}
