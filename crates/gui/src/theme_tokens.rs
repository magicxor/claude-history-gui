//! App color roles and theme switching (DESIGN §5 intro, PD9, §11.19).
//! WP0 → WP6.
//!
//! Chrome colors come from `cx.theme()`. Content colors (ledger labels, list
//! fields, diff, code) come from [`roles`], which takes a gpui-kit token
//! wherever one exists and core's palette (`core::theme`) only for roles
//! gpui-kit lacks. This is the only file that converts raw colors; call sites
//! never use color literals.

use claude_history_core::display_format::Recency;
use claude_history_core::theme::{self as core_theme, Rgb, ThemeKind, ThemePreference};
use claude_history_core::view::LabelRole;
use gpui_kit::component::{ActiveTheme as _, Theme, ThemeMode};
use gpui_kit::{App, Global, Hsla, Rgba, Window, WindowAppearance, hsla, rgb};

/// Every content color role of the app, for the active theme.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Roles {
    pub kind: ThemeKind,
    // Kit tokens.
    pub background: Hsla,
    pub foreground: Hsla,
    pub muted_foreground: Hsla,
    pub border: Hsla,
    pub sidebar: Hsla,
    pub selection: Hsla,
    pub list_active: Hsla,
    pub list_hover: Hsla,
    pub code_background: Hsla,
    pub link: Hsla,
    pub warning: Hsla,
    pub warning_foreground: Hsla,
    pub danger: Hsla,
    pub success: Hsla,
    pub info: Hsla,
    // Text roles.
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_muted: Hsla,
    /// Accent text (assistant labels, search prompt `❯`, scores, highlights).
    pub accent: Hsla,
    pub accent_dim: Hsla,
    // Viewer roles (core palette).
    pub thinking: Hsla,
    pub tool_text: Hsla,
    pub heading: Hsla,
    pub code: Hsla,
    pub diff_add: Hsla,
    pub diff_remove: Hsla,
    pub quote: Hsla,
    pub dimmed: Hsla,
    /// Focused-message bar (accent at 60%), shown while navigating with J/K.
    pub focus_mark: Hsla,
    /// The band behind the text of your own messages: the transcript
    /// background raised a little in OKLCH lightness (grey on black, light
    /// grey on white).
    pub user_surface: Hsla,
    pub separator: Hsla,
    // Search matches.
    pub match_background: Hsla,
    pub match_foreground: Hsla,
    pub current_match_background: Hsla,
    /// Fill of the list hit's secondary matches (L-109, upstream 6755b3b): the
    /// accent washed over the transcript (opaque, so the contrast table is exact);
    /// the text keeps its own color.
    pub soft_match_background: Hsla,
    pub current_match_foreground: Hsla,
    // List roles (core palette).
    pub custom_title: Hsla,
    pub custom_title_highlight: Hsla,
    pub summary: Hsla,
    pub summary_highlight: Hsla,
    pub model: Hsla,
    pub duration: Hsla,
    pub msg_count: Hsla,
    pub preview: Hsla,
    pub context_base: Hsla,
    pub context_highlight: Hsla,
    pub dot_separator: Hsla,
    pub header_summary: Hsla,
    pub source_label: Hsla,
    pub recency_now: Hsla,
    pub recency_minutes: Hsla,
    pub recency_hours: Hsla,
    pub recency_days: Hsla,
    pub recency_old: Hsla,
    // Segmented controls (Lexical/Semantic, All/Workspace, …): the selected
    // segment is an accent fill, at least 3:1 against the surfaces it sits on
    // (WCAG 1.4.11), with legible text on it.
    pub segment_selected: Hsla,
    pub segment_selected_foreground: Hsla,
}

impl Roles {
    /// The color of a ledger label role.
    pub fn label(&self, role: LabelRole) -> Hsla {
        match role {
            LabelRole::TextPrimary => self.text_primary,
            LabelRole::Accent => self.accent,
            LabelRole::AccentDim => self.accent_dim,
            LabelRole::TextSecondary => self.text_secondary,
        }
    }

    /// The color of a relative timestamp.
    pub fn recency(&self, recency: Recency) -> Hsla {
        match recency {
            Recency::Now => self.recency_now,
            Recency::Minutes => self.recency_minutes,
            Recency::Hours => self.recency_hours,
            Recency::Days => self.recency_days,
            Recency::Old => self.recency_old,
        }
    }
}

fn color(value: Rgb) -> Hsla {
    let (r, g, b) = value;
    rgb((u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)).into()
}

/// A color that is data from core rather than a palette role (the syntect
/// token colors of core's syntax themes, V-037) as a theme color. Raw colors
/// are converted only in this file (X-019).
pub fn data_color(value: Rgb) -> Hsla {
    color(value)
}

/// The legible text color on a search-match background (V-075: the original
/// draws black on yellow; a light foreground on amber is unreadable):
/// `foreground` while it reaches [`MIN_CONTRAST`] on `background` — a
/// translucent background composited over `backdrop`, as drawn — else
/// near-black or white, whichever contrasts more.
///
/// Integrator, Phase C: the choice used to compare HSL lightness, which
/// ignores the alpha of the translucent match fill and the luminance of
/// yellow; it drew white on the pale light-theme fill and on the dark theme's
/// yellow current match (screenshot review). It is WCAG contrast now.
pub fn legible_on(background: Hsla, foreground: Hsla, backdrop: Hsla) -> Hsla {
    let ratio = |color: Hsla| contrast_ratio(color, background, backdrop);
    if ratio(foreground) >= MIN_CONTRAST {
        return foreground;
    }
    let (near_black, white) = (hsla(0., 0., 0.05, 1.), hsla(0., 0., 1., 1.));
    if ratio(near_black) >= ratio(white) {
        near_black
    } else {
        white
    }
}

/// The roles of the active theme (kit theme + core palette of the same kind),
/// every text role adjusted to a contrast of at least [`MIN_CONTRAST`] on the
/// backgrounds it is drawn on (X-039). Cached per theme.
pub fn roles(cx: &App) -> Roles {
    let theme = cx.theme();
    let key = [
        theme.is_dark() as u32,
        theme.background.l.to_bits(),
        theme.foreground.l.to_bits(),
        theme.muted_foreground.l.to_bits(),
        theme.sidebar.l.to_bits(),
        theme.list_active.l.to_bits(),
        theme.list_hover.l.to_bits(),
        theme.muted.l.to_bits(),
        theme.link.l.to_bits(),
        theme.warning.l.to_bits(),
        theme.warning_foreground.l.to_bits(),
        theme.danger.l.to_bits(),
        theme.success.l.to_bits(),
        theme.info.l.to_bits(),
        theme.selection.l.to_bits(),
        theme.background.h.to_bits(),
        theme.sidebar.h.to_bits(),
    ];
    ROLES_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some((cached_key, roles)) = cache.as_ref()
            && *cached_key == key
        {
            return *roles;
        }
        let roles = compute_roles(cx);
        *cache = Some((key, roles));
        roles
    })
}

thread_local! {
    static ROLES_CACHE: std::cell::RefCell<Option<([u32; 17], Roles)>> =
        const { std::cell::RefCell::new(None) };
}

fn compute_roles(cx: &App) -> Roles {
    let mut roles = raw_roles(cx);
    // Fills first: the text roles are then adjusted on the final fills.
    adjust_fills(&mut roles);
    adjust_roles(&mut roles);
    roles
}

fn raw_roles(cx: &App) -> Roles {
    let theme = cx.theme();
    let kind = if theme.is_dark() {
        ThemeKind::Dark
    } else {
        ThemeKind::Light
    };
    let palette = core_theme::theme_for(kind);
    let accent = color(palette.accent);
    Roles {
        kind,
        background: theme.background,
        foreground: theme.foreground,
        muted_foreground: theme.muted_foreground,
        border: theme.border,
        sidebar: theme.sidebar,
        selection: theme.selection,
        list_active: theme.list_active,
        list_hover: theme.list_hover,
        code_background: theme.muted,
        link: theme.link,
        warning: theme.warning,
        warning_foreground: theme.warning_foreground,
        danger: theme.danger,
        success: theme.success,
        info: theme.info,
        text_primary: theme.foreground,
        text_secondary: theme.muted_foreground,
        text_muted: theme.muted_foreground.opacity(0.8),
        accent,
        accent_dim: color(palette.accent_dim),
        thinking: color(palette.thinking_text),
        tool_text: color(palette.tool_text),
        heading: color(palette.heading),
        code: color(palette.code_color),
        diff_add: color(palette.diff_add),
        diff_remove: color(palette.diff_remove),
        quote: theme.muted_foreground,
        dimmed: theme.muted_foreground,
        focus_mark: accent.opacity(0.6),
        user_surface: shift_lightness(
            theme.background,
            if theme.is_dark() {
                USER_SURFACE_LIFT_DARK
            } else {
                -USER_SURFACE_LIFT_LIGHT
            },
        ),
        separator: theme.border,
        match_background: accent.opacity(0.25),
        // Set by `adjust_fills` (a tinted fill at its contrast).
        soft_match_background: theme.background,
        match_foreground: theme.foreground,
        current_match_background: theme.warning,
        current_match_foreground: theme.warning_foreground,
        custom_title: color(palette.custom_title),
        custom_title_highlight: color(palette.custom_title_highlight),
        summary: color(palette.summary),
        summary_highlight: color(palette.summary_highlight),
        model: color(palette.model_color),
        duration: color(palette.duration_color),
        msg_count: color(palette.msg_count),
        preview: color(palette.preview),
        context_base: color(palette.context_base),
        context_highlight: color(palette.context_highlight),
        dot_separator: color(palette.dot_separator),
        header_summary: color(palette.header_summary),
        source_label: theme.muted_foreground,
        recency_now: color(palette.timestamp_now),
        recency_minutes: color(palette.timestamp_minutes),
        recency_hours: color(palette.timestamp_hours),
        recency_days: color(palette.timestamp_days),
        recency_old: theme.muted_foreground,
        segment_selected: accent,
        segment_selected_foreground: theme.foreground,
    }
}

/// OKLCH lightness the band of your own messages is raised by (dark theme:
/// ≈ #191919 on #0a0a0a) or lowered by (light theme: ≈ #f2f2f2 on white).
const USER_SURFACE_LIFT_DARK: f32 = 0.065;
const USER_SURFACE_LIFT_LIGHT: f32 = 0.035;

/// The OKLCH chroma of the list hit's secondary-match wash: visible by its
/// hue as well as by lightness ([`adjust_fills`] then sets the lightness).
const SOFT_MATCH_CHROMA: f32 = 0.05;

/// An opaque fill in `hue_of`'s hue at [`SOFT_MATCH_CHROMA`] whose
/// lightness starts at `surface`'s and moves away from it until the fill
/// reaches `min` contrast on `surface` (the chroma is fixed, so a fill near
/// white or black regains its colour as it moves).
fn tinted_fill(surface: Hsla, hue_of: Hsla, min: f32) -> Hsla {
    let (start, _, _) = to_oklch(surface);
    let (_, _, hue) = to_oklch(hue_of);
    let darken = darkens(&[surface], surface);
    let target = min + 0.05;
    let mut fill = surface;
    for step in 1..=200 {
        let delta = step as f32 * 0.005;
        let lightness = if darken { start - delta } else { start + delta };
        fill = from_oklch(lightness.clamp(0.0, 1.0), SOFT_MATCH_CHROMA, hue, 1.0);
        if contrast_ratio(fill, surface, surface) >= target || !(0.0..=1.0).contains(&lightness) {
            break;
        }
    }
    fill
}

/// `color` with its OKLCH lightness moved by `delta` (opaque result).
fn shift_lightness(color: Hsla, delta: f32) -> Hsla {
    let (lightness, chroma, hue) = to_oklch(color);
    from_oklch((lightness + delta).clamp(0.0, 1.0), chroma, hue, 1.0)
}

/// The non-text colours that carry information (a selected state, a search
/// hit), each against the surfaces it is drawn on (WCAG 1.4.11): adjusted by
/// [`adjust_roles`] and checked by the tests through
/// [`Roles::non_text_pairs`].
fn adjust_fills(roles: &mut Roles) {
    let backdrop = roles.background;
    roles.segment_selected = ensure_fill_contrast(
        roles.segment_selected,
        &[roles.background, roles.sidebar],
        backdrop,
        NON_TEXT_CONTRAST,
    );
    roles.segment_selected_foreground =
        legible_on(roles.segment_selected, roles.foreground, backdrop);
    // Search hits (the Within search's current match, the list hit's matches):
    // a solid fill that stands out on the transcript and on your messages.
    roles.current_match_background = ensure_fill_contrast(
        roles.current_match_background,
        &[roles.background, roles.user_surface],
        backdrop,
        NON_TEXT_CONTRAST,
    );
    // The list hit's other matches: a visible wash; the text keeps its own
    // colour, so the wash stays light enough for every text role on it.
    let soft_min = match roles.kind {
        ThemeKind::Dark => SOFT_MATCH_CONTRAST_DARK,
        ThemeKind::Light => SOFT_MATCH_CONTRAST_LIGHT,
    };
    roles.soft_match_background = tinted_fill(roles.background, roles.accent, soft_min);
}

/// How far the list hit's secondary matches stand apart from the transcript.
/// Lower in the light theme: a darker wash would darken every text colour drawn
/// on it to keep 4.5:1.
const SOFT_MATCH_CONTRAST_DARK: f32 = 1.6;
const SOFT_MATCH_CONTRAST_LIGHT: f32 = 1.2;

/// A non-text colour against a surface it is drawn on, with the contrast it
/// must reach.
#[derive(Clone, Copy, Debug)]
pub struct NonTextPair {
    pub name: &'static str,
    pub fill: Hsla,
    pub surface: Hsla,
    pub min: f32,
}

impl NonTextPair {
    pub fn ratio(&self) -> f32 {
        contrast_ratio(self.fill, self.surface, self.surface)
    }
}

impl Roles {
    /// Every information-carrying fill with each surface it is drawn on
    /// (WCAG 1.4.11; the tests check them, [`adjust_fills`] makes them pass).
    pub fn non_text_pairs(&self) -> Vec<NonTextPair> {
        let pair = |name, fill, surface, min| NonTextPair {
            name,
            fill,
            surface,
            min,
        };
        let soft_min = match self.kind {
            ThemeKind::Dark => SOFT_MATCH_CONTRAST_DARK,
            ThemeKind::Light => SOFT_MATCH_CONTRAST_LIGHT,
        };
        vec![
            pair(
                "current_match_background",
                self.current_match_background,
                self.background,
                NON_TEXT_CONTRAST,
            ),
            pair(
                "current_match_background",
                self.current_match_background,
                self.user_surface,
                NON_TEXT_CONTRAST,
            ),
            pair(
                "soft_match_background",
                self.soft_match_background,
                self.background,
                soft_min,
            ),
            pair(
                "segment_selected",
                self.segment_selected,
                self.background,
                NON_TEXT_CONTRAST,
            ),
            pair(
                "segment_selected",
                self.segment_selected,
                self.sidebar,
                NON_TEXT_CONTRAST,
            ),
        ]
    }
}

/// The user's theme preference for this session (`[gui] theme`, View → Theme).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ThemePreferenceState(pub ThemePreference);

impl Global for ThemePreferenceState {}

/// The current theme preference.
pub fn preference(cx: &App) -> ThemePreference {
    cx.try_global::<ThemePreferenceState>()
        .map(|state| state.0)
        .unwrap_or_default()
}

fn mode_for(kind: ThemeKind) -> ThemeMode {
    match kind {
        ThemeKind::Dark => ThemeMode::Dark,
        ThemeKind::Light => ThemeMode::Light,
    }
}

/// Switch gpui-kit to `kind` and tune its chrome colours (every theme switch
/// goes through here).
fn change_kit_theme(kind: ThemeKind, cx: &mut App) {
    Theme::change(mode_for(kind), None, cx);
    tune_chrome(cx);
}

/// Raise the contrast of gpui-kit's chrome tokens the app relies on
/// (WCAG, in OKLCH lightness steps that keep the hue):
/// * `muted_foreground` (labels, hints): 4.5:1 on the surfaces it is drawn on;
/// * `input` (the border of inputs and outline buttons): 3:1 on the window
///   and sidebar backgrounds (1.4.11: it is what shows where a field is);
/// * `list_active` (the selected row), dark theme only: opaque and clearly
///   apart from the sidebar ([`LIST_ACTIVE_CONTRAST`]; kit's 20 % blue tint is
///   about 1.1:1). The light theme keeps its pale tint: a fill dark enough to
///   stand apart from white would push every text colour drawn on the row
///   (accent, list metadata) darker to keep 4.5:1.
///
/// Idempotent: a token that already passes is kept.
pub fn tune_chrome(cx: &mut App) {
    let theme = cx.theme();
    let (background, sidebar, muted) = (theme.background, theme.sidebar, theme.muted);
    let muted_foreground = ensure_contrast(
        theme.muted_foreground,
        &[background, sidebar, muted],
        background,
    );
    let input = ensure_fill_contrast(
        theme.input,
        &[background, sidebar],
        background,
        NON_TEXT_CONTRAST,
    );
    let list_active = if theme.is_dark() {
        ensure_fill_contrast(theme.list_active, &[sidebar], sidebar, LIST_ACTIVE_CONTRAST)
    } else {
        theme.list_active
    };
    let unchanged = muted_foreground == theme.muted_foreground
        && input == theme.input
        && list_active == theme.list_active;
    if unchanged {
        return;
    }
    Theme::update(cx, |theme| {
        theme.muted_foreground = muted_foreground;
        theme.input = input;
        theme.list_active = list_active;
    });
}

fn appearance_is_dark(appearance: WindowAppearance) -> bool {
    matches!(
        appearance,
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    )
}

/// Apply the configured theme before the first window opens (§7.3 step 9).
pub fn apply_startup_theme(cx: &mut App) {
    let kind = apply_startup_theme_to_app(cx);
    core_theme::set_theme(kind);
}

/// The app-local part of [`apply_startup_theme`]: the `[gui] theme`
/// preference and gpui-kit's theme mode, without core's process-wide palette
/// (`app::init_for_test` uses it; parallel tests share the process). Returns
/// the resolved kind.
pub fn apply_startup_theme_to_app(cx: &mut App) -> ThemeKind {
    let pref = cx
        .try_global::<crate::globals::AppState>()
        .map(|state| state.config.gui.theme())
        .unwrap_or_default();
    cx.set_global(ThemePreferenceState(pref));
    let kind = pref.resolve(appearance_is_dark(cx.window_appearance()));
    change_kit_theme(kind, cx);
    kind
}

/// Follow the OS appearance when the preference is System (window roots call
/// this from `observe_window_appearance`; idempotent).
pub fn follow_system(window: &mut Window, cx: &mut App) {
    follow_system_with(window.appearance(), window, cx);
}

/// [`follow_system`] for an explicit OS `appearance` (tests simulate an OS
/// appearance change with it; the platform test window cannot).
pub fn follow_system_with(appearance: WindowAppearance, _window: &mut Window, cx: &mut App) {
    if preference(cx) != ThemePreference::System {
        return;
    }
    let kind = ThemePreference::System.resolve(appearance_is_dark(appearance));
    if cx.theme().is_dark() != kind.is_dark() {
        change_kit_theme(kind, cx);
        core_theme::set_theme(kind);
        crate::menus::rebuild(cx);
        refresh_viewers(cx);
        cx.refresh_windows();
    }
}

/// Tell the viewer of every open window (main and single-file) the theme
/// changed (§11.19: drop theme-keyed caches, re-render anchored). Deferred:
/// the window that triggered the switch is mid-update and cannot be read now.
pub fn refresh_viewers(cx: &mut App) {
    cx.defer(|cx| {
        let mut viewers = Vec::new();
        for handle in cx.windows() {
            let Some(root) = handle.downcast::<gpui_kit::base::Root>() else {
                continue;
            };
            let Ok(view) = root.read(cx).map(|root| root.view().clone()) else {
                continue;
            };
            if let Ok(main) = view.clone().downcast::<crate::workspace::Workspace>() {
                viewers.push(main.read(cx).viewer().clone());
            } else if let Ok(single) = view.downcast::<crate::single_file::SingleFileWindow>() {
                viewers.push(single.read(cx).viewer().clone());
            }
        }
        for viewer in viewers {
            viewer.update(cx, |viewer, cx| viewer.apply_theme(cx));
        }
    });
}

/// Switch to `pref` for this session: kit theme, core palette, menus.
pub fn apply_theme(pref: ThemePreference, window: &mut Window, cx: &mut App) {
    apply_theme_with(pref, window.appearance(), window, cx);
}

/// [`apply_theme`] for an explicit OS `appearance` (what System resolves to).
pub fn apply_theme_with(
    pref: ThemePreference,
    appearance: WindowAppearance,
    _window: &mut Window,
    cx: &mut App,
) {
    cx.set_global(ThemePreferenceState(pref));
    let kind = pref.resolve(appearance_is_dark(appearance));
    change_kit_theme(kind, cx);
    core_theme::set_theme(kind);
    crate::menus::rebuild(cx);
    refresh_viewers(cx);
    cx.refresh_windows();
}

/// Minimum contrast ratio (WCAG AA for text) of every text role on the
/// backgrounds it is drawn on, in both themes (X-039).
pub const MIN_CONTRAST: f32 = 4.5;

/// Contrast the adjustment aims for: a little above [`MIN_CONTRAST`] so that
/// rounding in a later colour conversion never drops below it.
const TARGET_CONTRAST: f32 = 4.6;

fn linear(channel: f32) -> f32 {
    if channel <= 0.040_45 {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

/// WCAG relative luminance of an opaque colour.
pub fn relative_luminance(color: Hsla) -> f32 {
    let rgb = color.to_rgb();
    0.2126 * linear(rgb.r) + 0.7152 * linear(rgb.g) + 0.0722 * linear(rgb.b)
}

/// `fg` drawn over `bg` (alpha composited; `bg` is treated as opaque).
pub fn flatten(bg: Hsla, fg: Hsla) -> Hsla {
    let bg = Hsla { a: 1.0, ..bg };
    bg.blend(fg)
}

/// WCAG contrast ratio of `fg` on `bg` (1.0 … 21.0). Translucent colours are
/// composited over `backdrop` first (`bg` over `backdrop`, then `fg` over that).
pub fn contrast_ratio(fg: Hsla, bg: Hsla, backdrop: Hsla) -> f32 {
    let bg = flatten(backdrop, bg);
    let fg = flatten(bg, fg);
    let (a, b) = (relative_luminance(fg), relative_luminance(bg));
    let (light, dark) = if a > b { (a, b) } else { (b, a) };
    (light + 0.05) / (dark + 0.05)
}

/// A text colour on the background it is drawn on.
#[derive(Clone, Copy, Debug)]
pub struct ContrastPair {
    pub name: &'static str,
    pub fg: Hsla,
    pub bg: Hsla,
    /// What translucent colours of the pair are composited over.
    pub backdrop: Hsla,
}

impl ContrastPair {
    pub fn ratio(&self) -> f32 {
        contrast_ratio(self.fg, self.bg, self.backdrop)
    }
}

/// The lowest-contrast adjustment of `fg` that reaches [`TARGET_CONTRAST`] on
/// every background of `bgs`: OKLCH lightness moves away from the
/// backgrounds' luminance (darker on light themes, lighter on dark ones)
/// keeping hue and chroma (chroma shrinks only where the gamut ends).
/// Colours that already pass are returned unchanged.
fn ensure_contrast(fg: Hsla, bgs: &[Hsla], backdrop: Hsla) -> Hsla {
    let worst = |color: Hsla| {
        bgs.iter()
            .map(|bg| contrast_ratio(color, *bg, backdrop))
            .fold(f32::INFINITY, f32::min)
    };
    move_lightness_until(fg, darkens(bgs, backdrop), |color| {
        worst(color) >= TARGET_CONTRAST
    })
}

/// Minimum contrast of a non-text colour that carries information (a
/// selected state, an input's border, a search hit) against its surroundings
/// (WCAG 2.x, 1.4.11).
pub const NON_TEXT_CONTRAST: f32 = 3.0;

/// How far the selected list row stands apart from the sidebar (dark theme,
/// see [`tune_chrome`]). The row also has a semibold title, so the fill is not
/// its only cue; text roles drawn on it keep 4.5:1 (`text_roles!`).
pub const LIST_ACTIVE_CONTRAST: f32 = 1.8;

/// The opaque fill closest to `fill` (composited over `backdrop`) that reaches
/// `min` contrast against every colour of `against`: OKLCH lightness moves
/// away from them, hue and chroma kept. A fill that passes is returned
/// unchanged (made opaque).
fn ensure_fill_contrast(fill: Hsla, against: &[Hsla], backdrop: Hsla, min: f32) -> Hsla {
    let opaque = flatten(backdrop, fill);
    let against: Vec<Hsla> = against.iter().map(|bg| flatten(backdrop, *bg)).collect();
    let worst = |color: Hsla| {
        against
            .iter()
            .map(|bg| contrast_ratio(color, *bg, *bg))
            .fold(f32::INFINITY, f32::min)
    };
    // Aim a little above `min` so that a later conversion never drops it.
    let target = min + 0.05;
    move_lightness_until(opaque, darkens(&against, backdrop), |color| {
        worst(color) >= target
    })
}

/// Whether a colour drawn on `bgs` gains contrast by getting darker (light
/// backgrounds) rather than lighter.
fn darkens(bgs: &[Hsla], backdrop: Hsla) -> bool {
    let mean_luminance = bgs
        .iter()
        .map(|bg| relative_luminance(flatten(backdrop, *bg)))
        .sum::<f32>()
        / bgs.len().max(1) as f32;
    mean_luminance > 0.18
}

/// Step `color`'s OKLCH lightness (darker with `darken`) until `done` holds
/// or the lightness ends; hue, chroma (within the gamut) and alpha are kept.
fn move_lightness_until(color: Hsla, darken: bool, done: impl Fn(Hsla) -> bool) -> Hsla {
    if done(color) {
        return color;
    }
    let (mut lightness, chroma, hue) = to_oklch(color);
    let step = if darken { -0.005 } else { 0.005 };
    let mut moved = color;
    for _ in 0..200 {
        lightness = (lightness + step).clamp(0.0, 1.0);
        moved = from_oklch(lightness, chroma, hue, color.a);
        if done(moved) || lightness <= 0.0 || lightness >= 1.0 {
            break;
        }
    }
    moved
}

/// OKLCH of an sRGB colour (alpha ignored): lightness 0…1, chroma, hue in
/// radians (Björn Ottosson's OKLab).
pub fn to_oklch(color: Hsla) -> (f32, f32, f32) {
    let rgb = color.to_rgb();
    let (r, g, b) = (linear(rgb.r), linear(rgb.g), linear(rgb.b));
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    let lightness = 0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s;
    let a = 1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s;
    let b = 0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s;
    (lightness, a.hypot(b), b.atan2(a))
}

/// Linear sRGB of an OKLCH colour (may lie outside 0…1: out of gamut).
fn oklch_to_linear(lightness: f32, chroma: f32, hue: f32) -> [f32; 3] {
    let (a, b) = (chroma * hue.cos(), chroma * hue.sin());
    let l = (lightness + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
    let m = (lightness - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
    let s = (lightness - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
    [
        4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s,
        -1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s,
        -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s,
    ]
}

/// The sRGB colour of OKLCH `(lightness, chroma, hue)` with `alpha`; chroma
/// is reduced (hue and lightness kept) until the colour fits the sRGB gamut.
pub fn from_oklch(lightness: f32, chroma: f32, hue: f32, alpha: f32) -> Hsla {
    const EPS: f32 = 1e-4;
    let fits = |c: f32| {
        oklch_to_linear(lightness, c, hue)
            .iter()
            .all(|v| (-EPS..=1.0 + EPS).contains(v))
    };
    let mut chroma = chroma.max(0.0);
    if !fits(chroma) {
        let (mut low, mut high) = (0.0, chroma);
        for _ in 0..24 {
            let mid = (low + high) / 2.0;
            if fits(mid) {
                low = mid;
            } else {
                high = mid;
            }
        }
        chroma = low;
    }
    let gamma = |v: f32| {
        let v = v.clamp(0.0, 1.0);
        if v <= 0.003_130_8 {
            v * 12.92
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        }
    };
    let [r, g, b] = oklch_to_linear(lightness, chroma, hue);
    Rgba {
        r: gamma(r),
        g: gamma(g),
        b: gamma(b),
        a: alpha,
    }
    .into()
}

/// Declares which backgrounds each text role is drawn on: the single source of
/// [`adjust_roles`] (the roles are adjusted to pass) and [`Roles::contrast_pairs`]
/// (the test checks them).
macro_rules! text_roles {
    ($($field:ident => [$($bg:ident),+ $(,)?]),+ $(,)?) => {
        fn adjust_roles(roles: &mut Roles) {
            let backdrop = roles.background;
            $(
                roles.$field = ensure_contrast(roles.$field, &[$(roles.$bg),+], backdrop);
            )+
        }

        impl Roles {
            /// Every text role with each background it is drawn on (X-039).
            pub fn contrast_pairs(&self) -> Vec<ContrastPair> {
                let mut pairs = Vec::new();
                $(
                    for bg in [$(self.$bg),+] {
                        pairs.push(ContrastPair {
                            name: stringify!($field),
                            fg: self.$field,
                            bg,
                            backdrop: self.background,
                        });
                    }
                )+
                pairs
            }
        }
    };
}

// Backgrounds: `background` (viewer transcript, dialogs), `sidebar` (left pane),
// `list_active` (selected row), `list_hover` (list rows, hovered tool output),
// `user_surface` (your own messages), `code_background`,
// `match_background` / `current_match_background` / `soft_match_background`
// (search highlights).
// Not text, so not listed: `border`, `separator`, `selection`, `focus_mark`,
// `dot_separator` (a decorative glyph between meta fields).
text_roles! {
    text_primary => [background, sidebar, list_active, list_hover, user_surface, soft_match_background],
    text_secondary => [background, sidebar, list_active, list_hover, user_surface, soft_match_background],
    text_muted => [background, sidebar, list_active, user_surface],
    muted_foreground => [background, sidebar, list_active, list_hover],
    accent => [background, sidebar, list_active, user_surface, match_background, soft_match_background],
    accent_dim => [background, sidebar, list_active],
    thinking => [background, list_hover, soft_match_background],
    tool_text => [background, list_hover, soft_match_background],
    heading => [background, user_surface, soft_match_background],
    code => [background, code_background, user_surface, soft_match_background],
    diff_add => [background, list_hover, soft_match_background],
    diff_remove => [background, list_hover, soft_match_background],
    quote => [background, user_surface, soft_match_background],
    dimmed => [background, list_hover, user_surface, soft_match_background],
    link => [background, sidebar, code_background, user_surface, soft_match_background],
    warning => [background, sidebar],
    danger => [background, sidebar],
    success => [background, sidebar],
    info => [background, sidebar],
    match_foreground => [match_background],
    custom_title => [sidebar, list_active],
    custom_title_highlight => [sidebar, list_active],
    summary => [sidebar, list_active],
    summary_highlight => [sidebar, list_active],
    model => [sidebar, list_active],
    duration => [sidebar, list_active],
    msg_count => [sidebar, list_active],
    preview => [sidebar, list_active],
    context_base => [sidebar, list_active],
    context_highlight => [sidebar, list_active],
    header_summary => [background],
    source_label => [sidebar, list_active],
    recency_now => [sidebar, list_active],
    recency_minutes => [sidebar, list_active],
    recency_hours => [sidebar, list_active],
    recency_days => [sidebar, list_active],
    recency_old => [sidebar, list_active],
    warning_foreground => [current_match_background],
    current_match_foreground => [current_match_background],
    segment_selected_foreground => [segment_selected],
}

/// View → Theme / Settings / palette: apply `pref` and, with `save`, store it
/// in gui.toml `[gui] theme` through the change-set save (K12: only that key
/// changes, comments and concurrent edits survive). While gui.toml has errors
/// the theme applies to this session only and a warning toast says
/// `Theme not saved: gui.toml has errors` (C-059, §11.19).
pub fn set_theme_preference(pref: ThemePreference, save: bool, window: &mut Window, cx: &mut App) {
    apply_theme(pref, window, cx);
    if save {
        save_theme_preference(pref, window, cx);
    }
}

/// The warning shown when the theme cannot be stored.
pub const THEME_NOT_SAVED_GUI_ERRORS: &str = "Theme not saved: gui.toml has errors";

fn save_theme_preference(pref: ThemePreference, window: &mut Window, cx: &mut App) {
    let (env, base, blocked) = {
        let state = crate::globals::app_state(cx);
        (
            state.env_with_workspace(),
            state.config.gui_file.clone(),
            state.config_errors.gui.is_some(),
        )
    };
    if blocked {
        crate::notify::Toast::warning(THEME_NOT_SAVED_GUI_ERRORS)
            .replacing::<ThemeSaveToast>("theme")
            .show(window, cx);
        return;
    }
    if base.gui_settings().theme() == pref {
        return;
    }
    let mut edited = base.clone();
    let mut gui = edited.gui_settings();
    gui.theme = Some(pref);
    edited.gui = Some(gui);
    let handle = window.window_handle();
    let task = cx.background_executor().spawn(async move {
        claude_history_core::config::save_gui_config_changes(&env, &base, &edited)
            .map_err(|error| crate::settings::error_text(&error))
    });
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| match result {
            Ok(_) => {
                crate::settings::reload_config(cx);
            }
            Err(error) => {
                handle
                    .update(cx, |_, window, cx| {
                        crate::notify::Toast::warning(format!("Theme not saved: {error}"))
                            .replacing::<ThemeSaveToast>("theme")
                            .show(window, cx);
                    })
                    .ok();
            }
        });
    })
    .detach();
}

struct ThemeSaveToast;

#[cfg(test)]
#[path = "theme_tests.rs"]
mod theme_tests;
