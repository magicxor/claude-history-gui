//! G tests of the semantic flows with a fake embedder (L-020, L-033, L-039,
//! L-070, L-071, S-023, S-025…S-029, S-036, S-040, X-016). The fake never loads a
//! model; gates make the slow phases observable.

use std::sync::Arc;

use claude_history_core::browser::ListSearchMode;
use claude_history_core::semantic::fastembed::ModelDownload;
use claude_history_core::semantic::types::DEFAULT_EMBEDDING_BATCH_SIZE;
use std::sync::atomic::Ordering;

use gpui_kit::AppContext as _;
use gpui_kit::TestAppContext;
use gpui_kit::component::WindowExt as _;

use crate::embedder::AutomaticIndexing;
use crate::globals::update_app_state;
use crate::list::footer::FooterModel;
use crate::list::indexing::{MODEL_FAILED_NOTE, NOTE_TIME, RETRY_DELAYS};
use crate::list::semantic_details::{LastDetails, detail_lines};
use crate::list::states::StateAction;
use crate::notify::ToastKind;
use crate::test_support::fixtures_list::{
    FakeEmbedderControl, Gate, ListFixture, SessionSpec, fake_factory, install_failing_embedder,
    install_fake_embedder,
};
use crate::test_support::{TestWorld, synth};

/// Opens the gates when the test ends (a worker blocked on a gate would
/// otherwise outlive it).
struct OpenOnDrop(Vec<Arc<Gate>>);

impl Drop for OpenOnDrop {
    fn drop(&mut self) {
        for gate in &self.0 {
            gate.open();
        }
    }
}

fn footer(f: &ListFixture, cx: &mut TestAppContext) -> FooterModel {
    cx.update_window(f.handle, |_, window, cx| {
        f.list.read(cx).footer_model(window, cx)
    })
    .unwrap()
}

/// Sessions (a passage each) that the first indexing slice does not cover:
/// it embeds `DEFAULT_EMBEDDING_BATCH_SIZE` passages in one call, and the
/// next call waits at the batch gate.
const MORE_THAN_A_BATCH: usize = DEFAULT_EMBEDDING_BATCH_SIZE + DEFAULT_EMBEDDING_BATCH_SIZE / 2;

fn semantic_world(sessions: usize) -> TestWorld {
    let world = TestWorld::new();
    synth::corpus(&world, sessions);
    world
}

fn to_semantic(f: &ListFixture, cx: &mut TestAppContext) {
    f.press(cx, "ctrl-t");
}

/// S-029: switching to Semantic with an empty query embeds the passages
/// before any query is typed (prewarm).
#[gpui_kit::test]
fn semantic_mode_prewarms_on_toggle(cx: &mut TestAppContext) {
    let world = semantic_world(12);
    ListFixture::init_app(cx, &world, &[]);
    let control = install_fake_embedder(cx);
    let f = ListFixture::open_loaded(cx, &world, &[]);
    assert_eq!(control.passages.load(Ordering::SeqCst), 0);
    to_semantic(&f, cx);
    f.wait_until(cx, "the passages to be embedded", |_, _| {
        control.passages.load(Ordering::SeqCst) > 0
    });
}

/// L-039, S-023: the footer shows `sem preparing embeddings` while the model
/// loads, no hints meanwhile, and nothing once it is ready.
#[gpui_kit::test]
fn the_footer_shows_the_model_preparation(cx: &mut TestAppContext) {
    let world = semantic_world(12);
    ListFixture::init_app(cx, &world, &[]);
    let control = install_fake_embedder(cx);
    let gate = Gate::closed();
    *control.init_gate.lock().unwrap() = Some(gate.clone());
    let _open = OpenOnDrop(vec![gate.clone()]);
    let f = ListFixture::open_loaded(cx, &world, &[]);
    to_semantic(&f, cx);
    f.wait_until(cx, "the preparing activity", |list, _| {
        list.browser().semantic_activity_status_text().as_deref()
            == Some("sem preparing embeddings")
    });
    let model = footer(&f, cx);
    assert_eq!(
        model.semantic_activity.as_deref(),
        Some("sem preparing embeddings")
    );
    assert!(model.chips.is_empty(), "the activity replaces the hints");
    gate.open();
    f.wait_until(cx, "the activity to end", |list, _| {
        list.browser().semantic_activity_status_text().is_none()
            && !list.browser().has_search_work_in_flight()
    });
    assert_eq!(
        footer(&f, cx).semantic_activity,
        None,
        "S-023: none after Complete"
    );
}

/// Parse `<prefix><p>%  <d>/<t> chunks` into `(p, d, t)`.
fn activity_counts(text: &str, prefix: &str) -> (u32, usize, usize) {
    let (percent, rest) = text
        .strip_prefix(prefix)
        .and_then(|rest| rest.split_once("%  "))
        .unwrap_or_else(|| panic!("format of {text:?}"));
    let (done, total) = rest
        .strip_suffix(" chunks")
        .and_then(|rest| rest.split_once('/'))
        .unwrap_or_else(|| panic!("format of {text:?}"));
    (
        percent.parse().unwrap(),
        done.parse().unwrap(),
        total.parse().unwrap(),
    )
}

/// L-039, S-026, S-036, X-016, S-025, L-020, S-040: the prewarm is answered
/// at once and the passages are indexed in the background, shown as a
/// percentage with a progress bar; typing keeps the rows and the progress;
/// rows have no scores while pending and scores after completion; Lexical
/// rows never have scores.
///
/// The first batch of passages is embedded before the query is typed (else the
/// query would wait for it, with an activity of its own), so the worker can
/// answer it at once: the query gate holds that answer while the
/// pending rows are looked at.
#[gpui_kit::test]
fn embedding_progress_and_scores(cx: &mut TestAppContext) {
    let world = semantic_world(MORE_THAN_A_BATCH);
    ListFixture::init_app(cx, &world, &[]);
    let control = install_fake_embedder(cx);
    let gate = Gate::closed();
    let answer = Gate::closed();
    *control.batch_gate.lock().unwrap() = Some(gate.clone());
    *control.query_gate.lock().unwrap() = Some(answer.clone());
    let _open = OpenOnDrop(vec![gate.clone(), answer.clone()]);
    let f = ListFixture::open_loaded(cx, &world, &[]);
    to_semantic(&f, cx);
    // S-040: the prewarm is answered while the passages are embedded.
    f.wait_until(cx, "indexing progress", |list, _| {
        list.browser()
            .semantic_activity_status_text()
            .is_some_and(|text| text.starts_with("sem indexing "))
            && list
                .browser()
                .semantic_indexing()
                .is_some_and(|indexing| indexing.completed == DEFAULT_EMBEDDING_BATCH_SIZE)
            && !list.browser().has_search_work_in_flight()
    });
    let model = footer(&f, cx);
    let text = model.semantic_activity.clone().unwrap();
    // `sem indexing <p>%  <d>/<t> chunks`
    let (percent, done, total) = activity_counts(&text, "sem indexing ");
    assert!(done <= total, "{text}");
    assert_eq!(percent as usize, done * 100 / total, "{text}");
    let bar = model.semantic_percent.expect("a progress bar");
    assert!(
        (bar - done as f32 * 100.0 / total as f32).abs() < 0.01,
        "{bar}"
    );
    assert!(model.chips.is_empty());

    // Typing during the indexing keeps the rows and the progress.
    f.type_text(cx, "synthetic");
    // X-016: the lexical result of the typed query arrives while the passages
    // are still being embedded (a result of that query, not the empty browse).
    f.wait_until(cx, "the lexical fallback", |list, cx| {
        list.query(cx).as_ref() == "synthetic"
            && !list.browser().filtered().is_empty()
            && list
                .browser()
                .filtered()
                .iter()
                .all(|row| list.browser().lexical_evidence(*row).is_some())
    });
    assert_eq!(f.read(cx, |list, _| list.mode()), ListSearchMode::Semantic);
    assert!(f.read(cx, |list, _| list.browser().filtered().len()) > 0);
    let kept = footer(&f, cx);
    assert!(
        kept.semantic_activity
            .as_deref()
            .is_some_and(|text| text.starts_with("sem indexing ")),
        "{kept:?}"
    );
    // S-025: pending rows have no scores.
    let pending = f.read(cx, |list, _| list.row_models(0..3, 480.0));
    assert!(pending.iter().all(|row| row.score.is_none()), "{pending:?}");

    answer.open();
    gate.open();
    f.wait_until(cx, "the semantic result", |list, _| {
        list.browser().semantic_activity_status_text().is_none()
            && !list.browser().has_search_work_in_flight()
            && list
                .browser()
                .semantic_result_metadata_for_selection()
                .is_some()
    });
    let done = f.read(cx, |list, _| list.row_models(0..3, 480.0));
    for row in &done {
        let score = row.score.as_deref().expect("a score in Semantic mode");
        assert!(
            score.len() == 4 && score.as_bytes()[1] == b'.',
            "two decimals: {score}"
        );
        assert!(row.meta_text().contains(score));
    }
    // Lexical mode: no scores.
    to_semantic(&f, cx);
    f.wait_idle(cx);
    let lexical = f.read(cx, |list, _| list.row_models(0..3, 480.0));
    assert!(lexical.iter().all(|row| row.score.is_none()));
}

/// S-040, S-025: a search that nothing embedded so far matches keeps its
/// lexical rows; the first slice that makes a conversation match answers it
/// with scores while `sem indexing` continues (upstream 960281f), and the
/// list is refreshed once indexing ends.
#[gpui_kit::test]
fn a_search_waits_for_indexing_with_its_lexical_rows(cx: &mut TestAppContext) {
    let world = semantic_world(MORE_THAN_A_BATCH);
    ListFixture::init_app(cx, &world, &[]);
    let control = install_fake_embedder(cx);
    let init = Gate::closed();
    let batch = Gate::closed();
    *control.init_gate.lock().unwrap() = Some(init.clone());
    *control.batch_gate.lock().unwrap() = Some(batch.clone());
    let _open = OpenOnDrop(vec![init.clone(), batch.clone()]);
    let f = ListFixture::open_loaded(cx, &world, &[]);
    to_semantic(&f, cx);
    f.wait_until(cx, "the preparing activity", |list, _| {
        list.browser().semantic_activity_status_text().as_deref()
            == Some("sem preparing embeddings")
    });
    // The query reaches the worker before anything is embedded.
    f.type_text(cx, "synthetic");
    f.wait_until(cx, "the lexical fallback", |list, cx| {
        list.query(cx).as_ref() == "synthetic" && !list.browser().filtered().is_empty()
    });
    assert!(f.read(cx, |list, _| list.browser().has_search_work_in_flight()));
    let pending = f.read(cx, |list, _| list.row_models(0..3, 480.0));
    assert!(!pending.is_empty());
    assert!(pending.iter().all(|row| row.score.is_none()), "{pending:?}");

    // Upstream 960281f: the first slice embeds conversations that match, so
    // the search is answered at once while the rest is still indexed.
    init.open();
    f.wait_until(cx, "the search answered while indexing", |list, _| {
        !list.browser().has_search_work_in_flight()
            && list
                .browser()
                .semantic_activity_status_text()
                .is_some_and(|text| text.starts_with("sem indexing "))
    });
    let model = footer(&f, cx);
    let text = model.semantic_activity.clone().unwrap();
    let (_, done, total) = activity_counts(&text, "sem indexing ");
    assert!(done < total, "{text}");
    assert!(model.semantic_percent.is_some());
    let answered = f.read(cx, |list, _| list.row_models(0..3, 480.0));
    assert!(
        answered.iter().all(|row| row.score.is_some()),
        "{answered:?}"
    );

    batch.open();
    f.wait_until(cx, "the refreshed result", |list, _| {
        !list.browser().has_search_work_in_flight()
            && !list.browser().semantic_worker_busy()
            && list
                .browser()
                .semantic_result_metadata_for_selection()
                .is_some()
    });
    assert_eq!(
        f.read(cx, |list, _| list.browser().semantic_activity_status_text()),
        None
    );
    let done = f.read(cx, |list, _| list.row_models(0..3, 480.0));
    assert!(done.iter().all(|row| row.score.is_some()), "{done:?}");
}

/// L-033, S-027: a failing model shows `sem failed` with the error in a
/// tooltip, one error toast with recovery actions and an empty-state with
/// Switch to lexical / Retry; Switch to lexical restores the rows.
#[gpui_kit::test]
fn a_failing_embedder_is_reported_with_recovery(cx: &mut TestAppContext) {
    let world = semantic_world(10);
    ListFixture::init_app(cx, &world, &[]);
    install_failing_embedder(cx, "boom");
    let f = ListFixture::open_loaded(cx, &world, &[]);
    to_semantic(&f, cx);
    f.type_text(cx, "synthetic");
    f.wait_until(cx, "the failure", |list, _| {
        list.browser().semantic_error().is_some()
    });
    f.wait_idle(cx);
    let status = f.read(cx, |list, _| list.search_status());
    assert!(status.text.contains("sem failed"), "{status:?}");
    assert!(
        status
            .tooltip
            .as_deref()
            .is_some_and(|t| t.contains("boom")),
        "{status:?}"
    );
    let toasts: Vec<_> = f.read(cx, |list, _| {
        list.toasts()
            .iter()
            .filter(|toast| toast.kind == ToastKind::Error)
            .cloned()
            .collect()
    });
    assert_eq!(toasts.len(), 1, "one error toast: {toasts:?}");
    assert!(toasts[0].text.contains("boom"));
    assert_eq!(
        toasts[0].buttons,
        vec!["Switch to lexical".to_string(), "Retry".to_string()]
    );
    // S-027: the list is empty with the recovery state.
    assert!(f.paths(cx).is_empty());
    let state = f.read(cx, |list, cx| list.empty_state(cx)).unwrap();
    assert_eq!(state.title, "Semantic search failed");
    assert!(
        state
            .description
            .as_deref()
            .is_some_and(|d| d.contains("boom"))
    );
    assert_eq!(
        state.actions,
        vec![StateAction::SwitchToLexical, StateAction::RetrySemantic]
    );
    f.with_window(cx, |list, window, cx| {
        list.run_state_action(StateAction::SwitchToLexical, window, cx)
    });
    f.wait_idle(cx);
    assert_eq!(f.paths(cx).len(), 10, "the lexical rows are back");
}

/// L-070, L-071: Ctrl+S shows the exact semantic lines of a snapshot; a new
/// result set does not change them; any key closes; Lexical mode has no dialog.
#[gpui_kit::test]
fn ctrl_s_shows_a_snapshot_of_the_semantic_result(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    SessionSpec::new("proj", 1)
        .summary("Beta release")
        .messages(&[
            ("user", "beta release plan"),
            ("assistant", "beta checklist"),
        ])
        .write(&world);
    SessionSpec::new("proj", 2)
        .summary("Alpha")
        .messages(&[("user", "alpha rollout"), ("assistant", "alpha notes")])
        .start(chrono::Utc::now() - chrono::Duration::hours(3))
        .write(&world);
    ListFixture::init_app(cx, &world, &[]);
    let _control = install_fake_embedder(cx);
    let f = ListFixture::open_loaded(cx, &world, &[]);

    // L-071: Lexical mode, no metadata: no dialog.
    f.press(cx, "ctrl-s");
    assert!(
        !cx.update_window(f.handle, |_, window, cx| window.has_active_dialog(cx))
            .unwrap()
    );

    to_semantic(&f, cx);
    f.type_text(cx, "beta");
    f.wait_until(cx, "a semantic result", |list, _| {
        !list.browser().has_search_work_in_flight()
            && list
                .browser()
                .semantic_result_metadata_for_selection()
                .is_some()
    });
    let expected = f.read(cx, |list, _| {
        detail_lines(
            list.browser()
                .semantic_result_metadata_for_selection()
                .unwrap(),
        )
    });
    f.press(cx, "ctrl-s");
    assert!(
        cx.update_window(f.handle, |_, window, cx| window.has_active_dialog(cx))
            .unwrap()
    );
    let details = cx
        .read(|cx| cx.global::<LastDetails>().0.upgrade())
        .expect("the dialog");
    let lines = cx.read(|cx| details.read(cx).lines());
    assert_eq!(lines, expected);
    assert_eq!(lines.len(), 6);
    for (line, prefix) in lines.iter().zip([
        "hybrid ",
        "rationale ",
        "chunk ",
        "terms ",
        "preview ",
        "Esc close",
    ]) {
        assert!(line.starts_with(prefix), "{line:?} starts with {prefix:?}");
    }
    assert_eq!(lines[3], "terms beta", "{lines:?}");

    // A result set arriving while the dialog is open does not change it.
    f.with_window(cx, |list, window, cx| {
        list.apply_query("alpha".to_string(), window, cx)
    });
    f.wait_idle(cx);
    assert_eq!(cx.read(|cx| details.read(cx).lines()), expected);

    // Any key closes it.
    f.press(cx, "q");
    assert!(
        !cx.update_window(f.handle, |_, window, cx| window.has_active_dialog(cx))
            .unwrap()
    );
}

/// S-028: a corpus without text shows `sem no text` and the matching state.
#[gpui_kit::test]
fn a_corpus_without_text_has_no_semantic_text(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    SessionSpec::new("proj", 1)
        .summary("Only a summary")
        .messages(&[
            (
                "user",
                "<command-name>/model</command-name>\n<command-message>model</command-message>",
            ),
            (
                "assistant",
                "<local-command-stdout>Set model</local-command-stdout>",
            ),
        ])
        .write(&world);
    ListFixture::init_app(cx, &world, &[]);
    let _control: Arc<FakeEmbedderControl> = install_fake_embedder(cx);
    let f = ListFixture::open_loaded(cx, &world, &[]);
    to_semantic(&f, cx);
    f.type_text(cx, "anything");
    f.wait_until(cx, "the no-text answer", |list, _| {
        matches!(
            list.browser().semantic_progress(),
            claude_history_core::browser::SemanticProgress::EmptyCorpus
        )
    });
    let status = f.read(cx, |list, _| list.search_status());
    assert!(status.text.contains("sem no text"), "{status:?}");
    let state = f.read(cx, |list, cx| list.empty_state(cx)).unwrap();
    assert_eq!(state.title, "No text to search semantically");
    assert_eq!(state.actions, vec![StateAction::SwitchToLexical]);
}

/// The semantic gate (§7.6): suspended → `sem paused`; resumed → normal again.
#[gpui_kit::test]
fn a_suspended_semantic_worker_says_paused(cx: &mut TestAppContext) {
    let world = semantic_world(8);
    ListFixture::init_app(cx, &world, &[]);
    let _control = install_fake_embedder(cx);
    let f = ListFixture::open_loaded(cx, &world, &[]);
    to_semantic(&f, cx);
    f.wait_idle(cx);
    let exit = f.with_window(cx, |list, _, cx| list.suspend_semantic(cx));
    let status = f.read(cx, |list, _| list.search_status().text);
    assert!(status.contains("sem paused"), "{status}");
    // The idle worker ends at once.
    exit.join();
    f.with_window(cx, |list, _, cx| list.resume_semantic(cx));
    f.wait_idle(cx);
    let status = f.read(cx, |list, _| list.search_status().text);
    assert!(!status.contains("sem paused"), "{status}");
}

/// S-029: starting in Semantic mode embeds the passages after the corpus has
/// loaded, without a toggle.
#[gpui_kit::test]
fn starting_in_semantic_mode_prewarms_after_loaded(cx: &mut TestAppContext) {
    let world = semantic_world(12);
    ListFixture::init_app(cx, &world, &["--semantic"]);
    let control = install_fake_embedder(cx);
    let f = ListFixture::open(cx, &world, &["--semantic"]);
    f.wait_loaded(cx);
    assert_eq!(f.read(cx, |list, _| list.mode()), ListSearchMode::Semantic);
    f.wait_until(cx, "the passages to be embedded", |_, _| {
        control.passages.load(Ordering::SeqCst) > 0
    });
}

// ----- Background indexing --------------------------------------------------------------

/// Lets the app embed by itself, as it does outside tests.
fn automatic(cx: &mut TestAppContext) {
    cx.update(|cx| cx.set_global(AutomaticIndexing(true)));
}

fn set_background_indexing(f: &ListFixture, cx: &mut TestAppContext, on: bool) {
    f.with_window(cx, |list, _, cx| {
        update_app_state(cx, |state, _| {
            state.config.gui.background_indexing = Some(on)
        });
        list.apply_background_indexing(cx);
    });
}

fn wait_indexed(f: &ListFixture, cx: &mut TestAppContext) {
    f.wait_until(cx, "the index", |list, _| {
        list.browser().is_background_index_complete()
    });
}

/// A list in Lexical mode embeds every conversation by itself: nothing about
/// it in the footer, the key hints stay, and the model goes afterwards.
#[gpui_kit::test]
fn conversations_are_indexed_in_lexical_mode(cx: &mut TestAppContext) {
    let world = semantic_world(MORE_THAN_A_BATCH);
    ListFixture::init_app(cx, &world, &[]);
    automatic(cx);
    let control = install_fake_embedder(cx);
    let gate = Gate::closed();
    *control.batch_gate.lock().unwrap() = Some(gate.clone());
    let _open = OpenOnDrop(vec![gate.clone()]);
    let f = ListFixture::open(cx, &world, &[]);
    f.wait_until(cx, "indexing", |list, _| {
        list.browser().semantic_indexing().is_some()
            && control.passage_calls.load(Ordering::SeqCst) >= 2
    });
    assert_eq!(f.read(cx, |list, _| list.mode()), ListSearchMode::Lexical);
    let model = footer(&f, cx);
    assert!(!model.has_activity(), "{model:?}");
    assert!(!model.chips.is_empty());

    gate.open();
    wait_indexed(&f, cx);
    assert!(control.passages.load(Ordering::SeqCst) >= MORE_THAN_A_BATCH);
    let shared = cx.update(crate::embedder::shared);
    cx.run_until_parked();
    assert!(!shared.is_loaded(), "the model is let go");
}

/// A history larger than the index: Semantic mode says so beside the count and
/// where a search finds nothing, Lexical mode does not; indexing ends.
#[gpui_kit::test]
fn a_full_index_is_mentioned_in_semantic_mode(cx: &mut TestAppContext) {
    let mut world = semantic_world(1_012);
    world.env.semantic_limits.corpus = 20;
    ListFixture::init_app(cx, &world, &[]);
    automatic(cx);
    let control = install_fake_embedder(cx);
    let f = ListFixture::open_loaded(cx, &world, &[]);
    wait_indexed(&f, cx);
    let embedded = control.passages.load(Ordering::SeqCst);
    assert!((1..=20).contains(&embedded), "{embedded}");
    assert_eq!(footer(&f, cx).uncovered, None);

    to_semantic(&f, cx);
    f.wait_until(cx, "the index in Semantic mode", |list, _| {
        list.browser().semantic_uncovered() > 0 && !list.browser().semantic_worker_busy()
    });
    let uncovered = f.read(cx, |list, _| list.browser().semantic_uncovered());
    let model = footer(&f, cx);
    let text = format!(
        "The semantic index is full: the 1,00{} oldest conversations can only be found in Lexical mode",
        uncovered - 1_000
    );
    assert_eq!(model.uncovered.as_deref(), Some(text.as_str()));
    assert!(
        !model.has_activity() && !model.chips.is_empty(),
        "{model:?}"
    );

    f.type_text(cx, "synthetic \"no such text\"");
    f.wait_idle(cx);
    let state = f.read(cx, |list, cx| list.empty_state(cx)).unwrap();
    assert_eq!(state.title, "No matching conversations");
    assert_eq!(state.description, Some(format!("{text}.")));
    assert_eq!(state.actions[0], StateAction::SwitchToLexical);
    assert_eq!(control.passages.load(Ordering::SeqCst), embedded);
}

/// The setting: off, nothing is embedded or loaded until a semantic search;
/// switched on, indexing starts at once.
#[gpui_kit::test]
fn the_setting_turns_background_indexing_off(cx: &mut TestAppContext) {
    let world = semantic_world(12);
    let config = world.env.gui_config_file().unwrap();
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(config, "[gui]\nbackground_indexing = false\n").unwrap();
    ListFixture::init_app(cx, &world, &[]);
    automatic(cx);
    let control = install_fake_embedder(cx);
    let f = ListFixture::open_loaded(cx, &world, &[]);
    to_semantic(&f, cx);
    f.wait_idle(cx);
    assert_eq!(control.loads.load(Ordering::SeqCst), 0);

    f.type_text(cx, "synthetic");
    f.wait_until(cx, "the semantic result", |list, _| {
        list.browser()
            .semantic_result_metadata_for_selection()
            .is_some()
    });
    assert_eq!(control.loads.load(Ordering::SeqCst), 1);
    f.press(cx, "escape");
    to_semantic(&f, cx);
    assert_eq!(f.read(cx, |list, _| list.mode()), ListSearchMode::Lexical);

    set_background_indexing(&f, cx, true);
    wait_indexed(&f, cx);
}

/// The footer shows the model's download in every mode, with its progress.
#[gpui_kit::test]
fn the_footer_shows_the_model_download(cx: &mut TestAppContext) {
    let world = semantic_world(12);
    ListFixture::init_app(cx, &world, &[]);
    automatic(cx);
    let control = Arc::new(FakeEmbedderControl::default());
    let gate = Gate::closed();
    *control.init_gate.lock().unwrap() = Some(gate.clone());
    let _open = OpenOnDrop(vec![gate.clone()]);
    let status = cx.update(|cx| crate::embedder::shared(cx).status().clone());
    let load = fake_factory(control);
    cx.update(|cx| {
        crate::embedder::install_fake(
            cx,
            Arc::new(move || {
                status.downloading(ModelDownload {
                    done: 45_500,
                    total: 100_000,
                });
                load()
            }),
        )
    });
    let f = ListFixture::open(cx, &world, &[]);
    f.wait_until(cx, "the download", |list, cx| {
        list.model_download(cx).is_some()
    });
    let model = footer(&f, cx);
    assert_eq!(
        model.semantic_activity.as_deref(),
        Some("Downloading search model… 45%")
    );
    assert_eq!(model.semantic_percent, Some(45.0));
    gate.open();
    wait_indexed(&f, cx);
    cx.run_until_parked();
    assert_eq!(footer(&f, cx).semantic_activity, None);
}

/// Offline: a short note with the error as its tooltip, no toast, lexical
/// search works; the next attempt is made later and not mentioned again.
#[gpui_kit::test]
fn a_failed_download_is_retried_quietly(cx: &mut TestAppContext) {
    let world = semantic_world(12);
    ListFixture::init_app(cx, &world, &[]);
    automatic(cx);
    install_failing_embedder(cx, "offline");
    let f = ListFixture::open_loaded(cx, &world, &[]);
    f.wait_until(cx, "the note", |list, _| list.index_note().is_some());
    let model = footer(&f, cx);
    let note = model.index_note.expect("the note");
    assert_eq!(note.text, MODEL_FAILED_NOTE);
    assert!(note.error.contains("offline"));
    let quiet = |cx: &TestAppContext| {
        f.read(cx, |list, _| {
            assert_eq!(list.browser().semantic_error(), None);
            assert!(
                list.toasts()
                    .iter()
                    .all(|toast| toast.kind != ToastKind::Error),
                "{:?}",
                list.toasts()
            );
        })
    };
    quiet(cx);
    f.type_text(cx, "synthetic");
    f.wait_idle(cx);
    assert!(!f.paths(cx).is_empty());

    // The hints are back soon.
    cx.executor().advance_clock(NOTE_TIME);
    cx.run_until_parked();
    let model = footer(&f, cx);
    assert!(model.index_note.is_none() && !model.chips.is_empty());

    // Still offline at the first retry: not mentioned.
    let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let tried = attempts.clone();
    cx.update(|cx| {
        crate::embedder::install_fake(
            cx,
            Arc::new(move || {
                tried.fetch_add(1, Ordering::SeqCst);
                Err(claude_history_core::AppError::ConfigError("offline".into()))
            }),
        )
    });
    cx.executor().advance_clock(RETRY_DELAYS[0]);
    f.wait_until(cx, "the retry", |list, _| {
        attempts.load(Ordering::SeqCst) == 1 && !list.browser().semantic_worker_busy()
    });
    assert!(f.read(cx, |list, _| list.index_note().is_none()));
    quiet(cx);

    // Back online: indexed at the next one.
    let control = install_fake_embedder(cx);
    cx.executor().advance_clock(RETRY_DELAYS[0]);
    cx.run_until_parked();
    assert_eq!(control.loads.load(Ordering::SeqCst), 0, "it waits longer");
    cx.executor().advance_clock(RETRY_DELAYS[1]);
    wait_indexed(&f, cx);
    assert!(control.passages.load(Ordering::SeqCst) > 0);
}

/// Tests, QA runs and sandboxed development runs never embed (or download)
/// by themselves; a QA run that brings a model may. The setting beats all.
#[gpui_kit::test]
fn nothing_is_indexed_by_itself_in_tests_and_sandboxes(cx: &mut TestAppContext) {
    use claude_history_core::browser::BackgroundIndexing;
    let world = semantic_world(3);
    ListFixture::init_app(cx, &world, &[]);
    let policy = |cx: &mut TestAppContext| cx.read(crate::embedder::background_indexing);
    assert_eq!(policy(cx), BackgroundIndexing::SemanticMode, "tests");
    cx.update(|cx| {
        cx.remove_global::<AutomaticIndexing>();
    });
    assert_eq!(policy(cx), BackgroundIndexing::Always, "a normal launch");
    let launch = |cx: &mut TestAppContext, f: fn(&mut crate::model::LaunchContext)| {
        cx.update(|cx| update_app_state(cx, |state, _| f(&mut state.launch)))
    };
    launch(cx, |launch| launch.sandbox_gate = true);
    assert_eq!(policy(cx), BackgroundIndexing::SemanticMode, "a sandbox");
    launch(cx, |launch| launch.qa = Some(Default::default()));
    assert_eq!(policy(cx), BackgroundIndexing::SemanticMode, "a QA run");
    launch(cx, |launch| {
        launch.qa.as_mut().unwrap().model_dir = Some("model".into())
    });
    assert_eq!(policy(cx), BackgroundIndexing::Always, "with a model");
    cx.update(|cx| {
        update_app_state(cx, |state, _| {
            state.config.gui.background_indexing = Some(false)
        })
    });
    assert_eq!(policy(cx), BackgroundIndexing::Off);
}
