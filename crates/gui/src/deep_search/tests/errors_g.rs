//! G tests of the error messages: typed into the forms, answered by the
//! worker. "Show agent text output" keeps the protocol's words.

use gpui_kit::component::input::InputState;
use gpui_kit::{Entity, Focusable as _, TestAppContext};

use super::{DeepFixture, PanelFixture};
use crate::deep_search::Field;
use crate::deep_search::form::{ModeChoice, TimeTexts};
use crate::deep_search::outline::FormTab;
use crate::deep_search::panel::AgentPanel;
use crate::deep_search::results::Body;
use crate::model::AgentTab;
use crate::test_support::TestWorld;
use crate::test_support::fixtures_agent::{
    SessionBuilder, agent_corpus, duplicate_uuid_sessions, install_agent_embedder, project_cwd,
};

/// The fields of the Read tab, by label.
fn field(panel: &AgentPanel, label: &str) -> Entity<InputState> {
    let read = &panel.read;
    match label {
        "Refs" => &read.refs,
        "Anchor" => &read.anchor,
        "Focus" => &read.focus,
        "Lines" => &read.lines,
        "Match" => &read.match_query,
        "Context" => &read.context,
        "Budget" => &read.budget,
        _ => panic!("no field {label}"),
    }
    .clone()
}

/// Fill in exactly `fields` and read.
fn read(f: &PanelFixture, cx: &mut TestAppContext, fields: &[(&str, &str)]) {
    f.with(cx, |panel, window, cx| {
        for label in [
            "Refs", "Anchor", "Focus", "Lines", "Match", "Context", "Budget",
        ] {
            let text = fields
                .iter()
                .find(|(name, _)| *name == label)
                .map_or("", |(_, text)| text)
                .to_string();
            field(panel, label).update(cx, |input, cx| input.set_value(text, window, cx));
        }
        panel.run_read(cx);
    });
    f.wait_idle(cx);
}

/// Type `text` into a field as a person would.
fn type_into(f: &PanelFixture, cx: &mut TestAppContext, label: &str, text: &str) {
    f.render(cx);
    f.with(cx, |panel, window, cx| {
        field(panel, label).focus_handle(cx).focus(window, cx)
    });
    cx.simulate_input(f.handle, text);
    cx.run_until_parked();
}

fn value(f: &PanelFixture, cx: &TestAppContext, label: &str) -> String {
    cx.read(|cx| field(f.panel.read(cx), label).read(cx).value().to_string())
}

/// D-014, D-020, D-023: every mistake in the Read tab.
#[gpui_kit::test]
fn the_read_tab_says_what_is_wrong(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    let corpus = agent_corpus(&world);
    let (dup, _) = duplicate_uuid_sessions(&world, 77);
    let dup = dup.file_stem().unwrap().to_string_lossy().to_string();
    let twins = SessionBuilder::new(9, project_cwd("proj"))
        .user("the same")
        .user("the same")
        .write(&world);
    let twins = twins.file_stem().unwrap().to_string_lossy().to_string();
    let f = PanelFixture::open(cx, &world, &[], &corpus.outline12, AgentTab::Read);
    let own = f.probe(cx, "agent.ref");
    let at = |range: &str| format!("{own}:{range}");

    read(&f, cx, &[("Refs", &twins)]);
    let Body::Read(model) = cx.read(|cx| {
        f.panel
            .read(cx)
            .results_of(AgentTab::Read)
            .read(cx)
            .body()
            .clone()
    }) else {
        panic!("a read body");
    };
    let shared_anchor = model.groups[0].cards[0].anchor.clone();

    let long = format!("ch_{}", "a".repeat(33));
    let missing = "12345678-0000-4000-8000-000000000000";
    let two = format!("{own} {twins}");
    let (m1, m2, m9) = (at("m1"), at("m2..m3"), at("m9..m20"));
    let (m13, zero, reversed) = (at("m13"), at("m0"), at("m9..m5"));
    let (open, bare) = (at("m5.."), at("5"));

    // What the worker answers: the agent text output has the envelope.
    for (fields, message, envelope) in [
        (
            vec![("Refs", "notes")],
            "Refs: 'notes' is not a ref, a session ID or a file name".to_string(),
            "kind=invalid-ref ref=notes",
        ),
        (
            vec![("Refs", "ch_12")],
            "Refs: 'ch_12' is not a complete ref: copy it again".to_string(),
            "kind=invalid-ref",
        ),
        (
            vec![("Refs", long.as_str())],
            format!("Refs: '{long}' is not a complete ref: copy it again"),
            "kind=invalid-ref",
        ),
        (
            vec![("Refs", "ch_zzzzzzzz")],
            "Refs: 'ch_zzzzzzzz' is not a complete ref: copy it again".to_string(),
            "kind=invalid-ref",
        ),
        (
            vec![("Refs", missing)],
            format!(
                "No conversation matches '{missing}': the ref is mistyped or the conversation was deleted"
            ),
            "kind=not-found",
        ),
        (
            vec![("Refs", dup.as_str())],
            format!("'{dup}' matches 2 conversations. Choose one:"),
            "kind=ambiguous-ref",
        ),
        (
            vec![("Refs", bare.as_str())],
            "Refs: '5' is not a message: write m5, or m5..m9 for several".to_string(),
            "kind=invalid-ref",
        ),
        (
            vec![("Refs", open.as_str())],
            "Refs: 'm5..' is not a message: write m5, or m5..m9 for several".to_string(),
            "kind=invalid-ref",
        ),
        (
            vec![("Refs", zero.as_str())],
            "Refs: there is no m0, the first message is m1".to_string(),
            "kind=invalid-ref",
        ),
        (
            vec![("Refs", reversed.as_str())],
            "Refs: in 'm9..m5' the first message comes after the last".to_string(),
            "kind=invalid-ref",
        ),
        (
            vec![("Refs", m9.as_str())],
            "Refs asks for m9..m20, but the last message is m12".to_string(),
            "kind=out-of-range",
        ),
        (
            vec![("Refs", m13.as_str())],
            "Refs asks for m13, but the last message is m12".to_string(),
            "kind=out-of-range",
        ),
        (
            vec![("Anchor", "ma_12")],
            "Anchor: 'ma_12' is not an anchor: copy one from a message".to_string(),
            "kind=invalid-ref ref=ma_12",
        ),
        (
            vec![("Anchor", "ma_0123456789abcdef")],
            "Anchor: the conversation has no such message. It has changed, or the anchor is from another conversation".to_string(),
            "kind=stale-anchor",
        ),
        (
            vec![("Refs", twins.as_str()), ("Anchor", shared_anchor.as_str())],
            "Anchor: several messages have this anchor. Name the message in Refs instead: ch_…:m5".to_string(),
            "kind=ambiguous-ref",
        ),
        (
            vec![("Refs", m1.as_str()), ("Anchor", shared_anchor.as_str())],
            "Anchor works with one conversation: enter a single ref in Refs, without :m5"
                .to_string(),
            "detail=--anchor%20requires",
        ),
        (
            vec![("Focus", "five")],
            "Focus: 'five' is not a message: write m5, or m5..m9 for several".to_string(),
            "kind=invalid-ref ref=five",
        ),
        (
            vec![("Focus", "notes:m1")],
            "Focus: 'notes' is not a ref, a session ID or a file name".to_string(),
            "kind=invalid-ref ref=notes",
        ),
        (
            vec![("Focus", &format!("{missing}:m1"))],
            format!(
                "No conversation matches '{missing}': the ref is mistyped or the conversation was deleted"
            ),
            "kind=not-found",
        ),
        (
            vec![("Focus", &format!("{dup}:m1"))],
            format!("Focus: '{dup}' matches 2 conversations: use a complete ref"),
            "kind=ambiguous-ref",
        ),
        (
            vec![("Refs", two.as_str()), ("Focus", "m1")],
            "Focus: Refs names several conversations, add the ref of one: ch_…:m5".to_string(),
            "kind=invalid-ref ref=focus",
        ),
        (
            vec![("Refs", m2.as_str()), ("Focus", "m7")],
            "Focus: m7 is not among the messages in Refs".to_string(),
            "kind=out-of-range",
        ),
        (
            vec![("Lines", "1..2")],
            "Lines and Match work on one message: add :m5 to a single ref in Refs, or fill in Anchor".to_string(),
            "detail=--lines%20and%20--match%20require",
        ),
        (
            vec![("Refs", m2.as_str()), ("Match", "topic")],
            "Lines and Match work on one message: add :m5 to a single ref in Refs, or fill in Anchor".to_string(),
            "detail=--lines%20and%20--match%20require",
        ),
        (
            vec![("Refs", m1.as_str()), ("Lines", "1..5")],
            "Lines asks for 1..5, but the last line of m1 is 1".to_string(),
            "kind=out-of-range",
        ),
        (
            vec![("Budget", "5")],
            "Budget is too small for the agent text output: enter a larger number or turn on No budget".to_string(),
            "kind=budget-too-small",
        ),
    ] {
        read(&f, cx, &fields);
        assert_eq!(f.probe(cx, "agent.error"), message, "{fields:?}");
        let text = f.probe(cx, "agent.text");
        assert!(
            text.starts_with("protocol agent-error ") && text.contains(envelope),
            "{fields:?}: {text}"
        );
        f.render(cx);
    }

    // What the form says itself: nothing runs.
    let before = f.probe(cx, "agent.text");
    let lines = "Lines must be the first and the last line to show, counted from 1, such as 2..5";
    for (fields, message) in [
        (vec![("Lines", "7")], lines),
        (vec![("Lines", "5..2")], lines),
        (vec![("Lines", "0..2")], lines),
        (
            vec![("Lines", "1..2"), ("Match", "topic")],
            "Use either Lines or Match, not both",
        ),
        (
            vec![("Match", "topic"), ("Context", "-1")],
            "Context must be a whole number, 0 or more",
        ),
        (
            vec![("Budget", "0")],
            "Budget must be a whole number, 1 or more",
        ),
        (
            vec![("Budget", "99999999999999999999999")],
            "Budget is too large",
        ),
    ] {
        read(&f, cx, &fields);
        let shown = cx.read(|cx| f.panel.read(cx).read.run.error.clone());
        assert_eq!(shown.as_deref(), Some(message), "{fields:?}");
        assert_eq!(f.probe(cx, "agent.text"), before);
        f.render(cx);
    }
    read(&f, cx, &[("Refs", &m1)]);
    assert_eq!(f.probe(cx, "agent.error"), "", "the next read clears it");
}

/// A read that finds nothing says so.
#[gpui_kit::test]
fn a_read_without_a_match_or_a_visible_message_says_so(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    let corpus = agent_corpus(&world);
    let f = PanelFixture::open(cx, &world, &[], &corpus.retry, AgentTab::Read);
    let own = f.probe(cx, "agent.ref");
    let model = |cx: &TestAppContext| {
        let body = cx.read(|cx| {
            f.panel
                .read(cx)
                .results_of(AgentTab::Read)
                .read(cx)
                .body()
                .clone()
        });
        let Body::Read(model) = body else {
            panic!("a read body");
        };
        model
    };
    let slice = |cx: &TestAppContext| model(cx).groups[0].cards[0].slice.clone().unwrap();
    let m2 = format!("{own}:m2");
    read(&f, cx, &[("Refs", &m2), ("Match", "zebra")]);
    assert_eq!(slice(cx), "No line contains 'zebra'");
    read(&f, cx, &[("Refs", &m2), ("Match", "retry")]);
    assert_eq!(slice(cx), "3 lines contain 'retry'");
    read(&f, cx, &[("Refs", &m2), ("Lines", "2..3")]);
    assert_eq!(slice(cx), "Lines 2..3");
    assert_eq!(f.probe(cx, "agent.error"), "");

    // Message 5 holds only a tool's result.
    read(&f, cx, &[("Refs", &format!("{own}:m5"))]);
    assert_eq!(f.probe(cx, "agent.error"), "");
    assert_eq!(f.probe(cx, "agent.rows"), "0");
    assert_eq!(
        model(cx).nothing_text(),
        "Nothing to show: turn on tools, tool results, thinking or subagents"
    );
    f.render(cx);
}

/// Combinations that make no sense cannot be entered.
#[gpui_kit::test]
fn fields_that_exclude_each_other_are_disabled(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    let corpus = agent_corpus(&world);
    let f = PanelFixture::open(cx, &world, &[], &corpus.retry, AgentTab::Read);
    type_into(&f, cx, "Context", "1");
    assert_eq!(value(&f, cx, "Context"), "", "no Match yet");
    type_into(&f, cx, "Lines", "1..2");
    assert_eq!(value(&f, cx, "Lines"), "1..2");
    type_into(&f, cx, "Match", "retry");
    assert_eq!(value(&f, cx, "Match"), "", "Lines is filled in");

    f.with(cx, |panel, window, cx| {
        let lines = field(panel, "Lines");
        lines.focus_handle(cx).focus(window, cx);
        lines.update(cx, |input, cx| input.select_all(window, cx));
    });
    cx.simulate_keystrokes(f.handle, "backspace");
    cx.run_until_parked();
    assert_eq!(value(&f, cx, "Lines"), "");
    type_into(&f, cx, "Match", "retry");
    assert_eq!(value(&f, cx, "Match"), "retry");
    type_into(&f, cx, "Lines", "1..2");
    assert_eq!(value(&f, cx, "Lines"), "", "Match is filled in");
    type_into(&f, cx, "Context", "1");
    assert_eq!(value(&f, cx, "Context"), "1");

    type_into(&f, cx, "Budget", "5");
    f.with(cx, |panel, _, cx| {
        panel.set_no_budget(FormTab::Read, true, cx)
    });
    type_into(&f, cx, "Budget", "0");
    assert_eq!(value(&f, cx, "Budget"), "5", "No budget is on");
    f.with(cx, |panel, window, cx| {
        let own = panel.viewer_full_ref().unwrap().to_string();
        panel.set_refs(&format!("{own}:m2"), window, cx);
        panel.run_read(cx);
    });
    f.wait_idle(cx);
    assert_eq!(f.probe(cx, "agent.error"), "", "the budget is not used");
}

/// Outline and Within: their number fields and the budget.
#[gpui_kit::test]
fn outline_and_within_name_the_wrong_field(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    let corpus = agent_corpus(&world);
    let f = PanelFixture::open(cx, &world, &[], &corpus.retry, AgentTab::Outline);
    let outline = |cx: &mut TestAppContext, budget: &str| {
        f.with(cx, |panel, window, cx| {
            let input = panel.outline.budget.clone();
            input.update(cx, |input, cx| {
                input.set_value(budget.to_string(), window, cx)
            });
            panel.run_outline(cx);
        });
        f.wait_idle(cx);
        f.probe(cx, "agent.error")
    };
    assert_eq!(
        outline(cx, "a lot"),
        "Budget must be a whole number, 1 or more"
    );
    assert_eq!(
        outline(cx, "5"),
        "Budget is too small for the agent text output: enter a larger number or turn on No budget"
    );
    assert_eq!(outline(cx, ""), "");

    install_agent_embedder(cx);
    f.with(cx, |panel, window, cx| {
        panel.show_tab(AgentTab::Within, window, cx);
        panel.set_within_mode(ModeChoice::Semantic, cx);
    });
    let within = |cx: &mut TestAppContext, top: &str, budget: &str| {
        f.with(cx, |panel, window, cx| {
            for (input, text) in [
                (panel.within.query.clone(), "retry"),
                (panel.within.top.clone(), top),
                (panel.within.budget.clone(), budget),
            ] {
                input.update(cx, |input, cx| {
                    input.set_value(text.to_string(), window, cx)
                });
            }
            panel.run_within(cx);
        });
        f.wait_idle(cx);
        f.probe(cx, "agent.error")
    };
    assert_eq!(within(cx, "0", ""), "Top must be a whole number, 1 or more");
    assert_eq!(
        within(cx, "", "-5"),
        "Budget must be a whole number, 1 or more"
    );
    assert_eq!(
        within(cx, "", "5"),
        "Budget is too small for the agent text output: enter a larger number or turn on No budget"
    );
}

/// Deep search: number fields, budget and time.
#[gpui_kit::test]
fn deep_search_names_the_wrong_field(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    agent_corpus(&world);
    let f = DeepFixture::open(cx, &world, &[]);
    for (fields, message) in [
        (
            [(Field::Top, "ten"), (Field::HitsPerConv, "")],
            "Top must be a whole number, 1 or more",
        ),
        (
            [(Field::Top, ""), (Field::HitsPerConv, "0")],
            "Hits per conversation must be a whole number, 1 or more",
        ),
        (
            [(Field::Top, ""), (Field::Budget, "5")],
            "Budget is too small for the agent text output: enter a larger number or turn on No budget",
        ),
    ] {
        f.with(cx, |pane, window, cx| {
            for field in [Field::Top, Field::HitsPerConv, Field::Budget] {
                pane.set_field(field, "", window, cx);
            }
            for (field, text) in fields {
                pane.set_field(field, text, window, cx);
            }
        });
        f.search(cx, "alpha");
        assert_eq!(f.probe(cx, "deep.error"), message);
    }
    f.with(cx, |pane, _, cx| pane.set_no_budget(true, cx));
    f.search(cx, "alpha");
    assert_eq!(f.probe(cx, "deep.error"), "", "the budget is not used");

    for (since, before, message) in [
        (
            "2x",
            "",
            "'2x': unknown unit 'x' (s, m (minutes), h, d, w, mo (months), y)",
        ),
        ("300000y", "", "Since or Before is too far from today"),
        (
            "2026-07-20",
            "2026-01-01",
            "Since (2026-07-20 00:00) is later than Before (2026-01-01 23:59)",
        ),
    ] {
        let time = TimeTexts {
            since: since.into(),
            before: before.into(),
        };
        f.with(cx, |pane, _, cx| pane.set_time(time, cx));
        f.search(cx, "alpha");
        assert_eq!(f.probe(cx, "deep.error"), message);
    }
}
