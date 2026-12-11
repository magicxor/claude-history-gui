//! Segmented controls and toggle buttons whose selected state is visible at a
//! glance: the selected segment is an accent fill (`theme_tokens::Roles::
//! segment_selected`, at least 3:1 against the window and the sidebar, WCAG
//! 1.4.11) with semibold, contrast-checked text; the others stay outline
//! buttons. gpui-kit's own outline selection only raises the alpha of the
//! input tint (about 1.2:1), which reads as no selection at all.
//!
//! A group built with [`group`] must not be `.outline()` itself: that would
//! force the outline style onto the selected segment too.

use gpui_kit::component::Selectable as _;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonGroup, ButtonVariants as _};
use gpui_kit::{App, ElementId, FontWeight, Styled as _};

use crate::theme_tokens;

/// A compact group of segments (style each child with [`segment`]).
pub fn group(id: impl Into<ElementId>) -> ButtonGroup {
    ButtonGroup::new(id).compact()
}

/// Style `button` as a segment (or a stand-alone toggle) that is `selected`
/// or not.
pub fn segment(button: Button, selected: bool, cx: &App) -> Button {
    if !selected {
        return button.selected(false).outline();
    }
    let roles = theme_tokens::roles(cx);
    let fill = roles.segment_selected;
    button
        .selected(true)
        .custom(
            ButtonCustomVariant::new(cx)
                .color(fill)
                .foreground(roles.segment_selected_foreground)
                .hover(fill)
                .active(fill),
        )
        .font_weight(FontWeight::SEMIBOLD)
}

/// A stand-alone toggle button (outline when off, the selected fill when on).
pub fn toggle(button: Button, on: bool, cx: &App) -> Button {
    segment(button.compact(), on, cx)
}

/// The selected fill on `button` while `on`; otherwise the button keeps its
/// own style (a ghost toolbar action that toggles a panel).
pub fn mark(button: Button, on: bool, cx: &App) -> Button {
    if on {
        segment(button, true, cx)
    } else {
        button.selected(false)
    }
}
