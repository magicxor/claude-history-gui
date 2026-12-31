//! G tests of the search modes' tooltips, read from the drawn buttons (a
//! button's tooltip is its accessible description).

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, SharedString, TestAppContext};

use super::{DeepFixture, PanelFixture, render};
use crate::deep_search::panel::KeyState;
use crate::list::toolbar::{LEXICAL_TOOLTIP, SEMANTIC_TOOLTIP};
use crate::model::AgentTab;
use crate::test_support::fixtures_agent::{agent_corpus, copy_outside_roots};
use crate::test_support::fixtures_viewer::{single_file_viewer, wait_viewer_ready};
use crate::test_support::{TestWorld, open_main, open_single_file};

const LEXICAL: &str = "All your words, in any order";
const EXACT: &str = "Exact phrase, case-insensitive";
const SEMANTIC: &str = "Similar meaning, even if the words differ";
const HYBRID: &str = "Combines Lexical and Semantic: matching words and similar meaning";
const OUT_OF_ROOT: &str =
    "Only for conversations inside the Claude, Codex, Copilot, Pi or OMP history folders";

fn tooltips<const N: usize>(
    cx: &mut TestAppContext,
    handle: AnyWindowHandle,
    ids: [&str; N],
) -> [String; N] {
    render(cx, handle);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        ids.map(|id| {
            window
                .find(SharedString::from(id.to_string()))
                .description()
                .unwrap_or_else(|| panic!("{id} has a tooltip"))
                .to_string()
        })
    })
    .expect("the window is open")
}

#[gpui_kit::test]
fn the_modes_of_within_are_explained(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    let corpus = agent_corpus(&world);
    let f = PanelFixture::open(cx, &world, &[], &corpus.retry, AgentTab::Within);
    let ids = [
        "within-mode-0",
        "within-mode-1",
        "within-mode-2",
        "within-mode-3",
    ];
    assert_eq!(
        tooltips(cx, f.handle, ids),
        [LEXICAL, EXACT, SEMANTIC, HYBRID]
    );
}

/// The disabled modes say why they are, not what they do.
#[gpui_kit::test]
fn the_disabled_modes_of_within_say_why(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    let corpus = agent_corpus(&world);
    let outside = copy_outside_roots(&world, &corpus.retry);
    let handle = open_single_file(cx, &world, &outside);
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
    let ids = [
        "within-mode-0",
        "within-mode-1",
        "within-mode-2",
        "within-mode-3",
    ];
    assert_eq!(
        tooltips(cx, handle, ids),
        [LEXICAL, EXACT, OUT_OF_ROOT, OUT_OF_ROOT]
    );
}

#[gpui_kit::test]
fn the_modes_of_deep_search_are_explained(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    let f = DeepFixture::open(cx, &world, &[]);
    cx.simulate_keystrokes(f.handle, "secondary-2");
    cx.run_until_parked();
    let ids = [
        "deep-mode-0",
        "deep-mode-1",
        "deep-mode-2",
        "deep-mode-3",
        "deep-mode-4",
    ];
    assert_eq!(
        tooltips(cx, f.handle, ids),
        [
            "The mode chosen in Settings",
            LEXICAL,
            SEMANTIC,
            EXACT,
            HYBRID
        ]
    );
}

#[gpui_kit::test]
fn the_modes_of_the_list_are_explained(cx: &mut TestAppContext) {
    let world = TestWorld::new();
    let (handle, _) = open_main(cx, &world, &[]);
    assert_eq!(
        tooltips(cx, handle, ["mode-lexical", "mode-semantic"]),
        [LEXICAL_TOOLTIP, SEMANTIC_TOOLTIP]
    );
}
