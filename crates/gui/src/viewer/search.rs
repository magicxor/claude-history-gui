//! The search engine of the agent panel's Within tab for the Lexical and
//! Exact modes (DESIGN §9.8). Gpui-free: a background task runs it.
//!
//! It searches the open transcript itself, not the file: everything the
//! viewer can show of it, whatever the display toggles hide right now (the
//! items of a build with tools in full and thinking on, [`FindIndex`]). So it
//! works for a file outside the history folders, finds every match however
//! long a text is, and what it finds is what the transcript highlights.
//!
//! * Lexical: a message is found when it holds **every** word and literal of
//!   the query; each of them is a match (core
//!   `display_format::ViewSearchQuery`, the list's keyword rules: words match
//!   at word starts, normalized and case-folded, anywhere for CJK queries;
//!   quoted and `_` literals keep their punctuation).
//! * Exact: the query as one phrase (`ViewSearchQuery::exact`).
//!
//! Letter case never matters, in either mode.
//!
//! Every match range counts: words joined by separators on one line, such as
//! `needle_token` for `needle token`, are one match. Labels, timestamps and
//! the generated tool summaries are not searched.
//!
//! A match is known by its block (the items' stable `ItemKey`) and its place
//! among the block's matches ([`MatchRef`]), so it survives every rebuild of
//! the items. [`locate`] maps the matches to the installed items: their
//! highlights and where each match is, if its block is shown at all. The
//! matches are always those of the whole text: a collapsed output, whose
//! lines are wrapped or clipped, shows the ones it has every character of.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use claude_history_core::browser::ListSortOrder;
use claude_history_core::display_format::ViewSearchQuery;
use claude_history_core::text_match::NormalizedForm;
use claude_history_core::view::{ToolDisplayMode, ToolOutputId, ViewPrefs, ViewerModel};

use super::items::{self, ItemKey, ItemKind, ViewerItem};

/// Characters of a preview before its first match and in all.
const PREVIEW_BEFORE_CHARS: usize = 40;
const PREVIEW_CHARS: usize = 200;
/// The label of a message whose first match is in a tool's result.
const RESULT_LABEL: &str = "Result";
/// How often a search looks whether it was cancelled (messages).
const CANCEL_EVERY: usize = 64;
/// The width the index builds its items at; no text of an output in full
/// depends on it.
const INDEX_COLS: usize = 200;

/// What the Within tab searches the open transcript for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FindRequest {
    /// The query, trimmed, not empty.
    pub text: String,
    /// Exact mode (one phrase) instead of Lexical (every word).
    pub exact: bool,
}

impl FindRequest {
    fn query(&self) -> ViewSearchQuery {
        if self.exact {
            ViewSearchQuery::exact(&self.text)
        } else {
            ViewSearchQuery::parse(&self.text)
        }
    }
}

/// Where a text comes from, best first (the order of equally good results).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TextSource {
    Dialogue,
    Tool,
    Thinking,
}

impl TextSource {
    /// The badge of a result row (none for dialogue).
    pub fn badge(self) -> Option<&'static str> {
        match self {
            TextSource::Dialogue => None,
            TextSource::Tool => Some("tool"),
            TextSource::Thinking => Some("thinking"),
        }
    }
}

/// A text with its normalized form.
struct IndexedText {
    text: String,
    form: NormalizedForm,
}

/// One block of the transcript (a text, a thinking block, a tool call or
/// result) with all of its text.
pub struct FindBlock {
    pub key: ItemKey,
    pub source: TextSource,
    /// Part of a subagent's messages.
    pub subagent: bool,
    /// A tool's result: it stands in a message of the person, who did not
    /// write it.
    result: bool,
    texts: Vec<IndexedText>,
}

impl FindBlock {
    /// Whether the viewer shows it only with thinking on: thinking, and
    /// everything of a subagent.
    pub fn needs_thinking(&self) -> bool {
        self.subagent || self.source == TextSource::Thinking
    }

    /// The output to expand to see all of the block.
    pub fn output(&self) -> Option<&ToolOutputId> {
        match &self.key {
            ItemKey::Tool(id) => Some(id),
            ItemKey::Text { .. } => None,
        }
    }
}

/// A message: the entries of one agent message (`mN`; a streamed message has
/// several), or an entry that is none.
struct FindMessage {
    ordinal: Option<usize>,
    label: String,
    blocks: Vec<u32>,
    bytes: usize,
}

/// Every text of a transcript with its normalized form.
pub struct FindIndex {
    blocks: Vec<FindBlock>,
    by_key: HashMap<ItemKey, u32>,
    /// In transcript order (by first block).
    messages: Vec<FindMessage>,
    average_bytes: f64,
}

impl FindIndex {
    /// Index all the viewer can show of `model`'s transcript; `None` when
    /// cancelled.
    pub fn build(model: &ViewerModel, cancelled: &dyn Fn() -> bool) -> Option<Self> {
        let mut full = model.clone();
        full.prefs = ViewPrefs {
            tool_display: ToolDisplayMode::Full,
            show_thinking: true,
            show_timing: false,
        };
        full.expanded.clear();
        let doc = full.document();
        if cancelled() {
            return None;
        }
        let items = items::build(&doc, &full, INDEX_COLS, cancelled)?;
        let ordinals: HashMap<usize, usize> = model.agent_ordinals().iter().copied().collect();

        let mut index = FindIndex {
            blocks: Vec::new(),
            by_key: HashMap::new(),
            messages: Vec::new(),
            average_bytes: 1.0,
        };
        let mut message_of: HashMap<(bool, usize), usize> = HashMap::new();
        for (ix, item) in items.into_iter().enumerate() {
            if ix % CANCEL_EVERY == 0 && cancelled() {
                return None;
            }
            let ordinal = ordinals.get(&item.entry_index).copied();
            let identity = match ordinal {
                Some(ordinal) => (true, ordinal),
                None => (false, item.entry_index),
            };
            let shown = &doc.messages[item.message_index];
            let message = *message_of.entry(identity).or_insert_with(|| {
                index.messages.push(FindMessage {
                    ordinal,
                    label: shown.label.clone(),
                    blocks: Vec::new(),
                    bytes: 0,
                });
                index.messages.len() - 1
            });
            let block = match index.by_key.get(&item.id.key) {
                Some(&block) => block,
                None => {
                    let block = index.blocks.len() as u32;
                    index.by_key.insert(item.id.key.clone(), block);
                    index.blocks.push(FindBlock {
                        key: item.id.key.clone(),
                        source: match item.kind {
                            ItemKind::Markdown => TextSource::Dialogue,
                            ItemKind::Thinking => TextSource::Thinking,
                            _ => TextSource::Tool,
                        },
                        subagent: shown.is_subagent,
                        result: matches!(
                            item.kind,
                            ItemKind::ToolResult | ItemKind::SubagentResult
                        ),
                        texts: Vec::new(),
                    });
                    index.messages[message].blocks.push(block);
                    block
                }
            };
            let segments =
                Arc::try_unwrap(item.segments).unwrap_or_else(|shared| (*shared).clone());
            for segment in segments {
                index.messages[message].bytes += segment.text.len();
                index.blocks[block as usize].texts.push(IndexedText {
                    form: NormalizedForm::new(&segment.text),
                    text: segment.text,
                });
            }
        }
        let bytes: usize = index.messages.iter().map(|message| message.bytes).sum();
        index.average_bytes = (bytes as f64 / index.messages.len().max(1) as f64).max(1.0);
        Some(index)
    }

    pub fn block(&self, block: u32) -> &FindBlock {
        &self.blocks[block as usize]
    }

    /// The last agent message (`mN`); 0 without any.
    pub fn last_ordinal(&self) -> usize {
        self.messages
            .iter()
            .filter_map(|message| message.ordinal)
            .max()
            .unwrap_or(0)
    }

    /// Heap bytes held by the texts (probe).
    pub fn bytes(&self) -> usize {
        self.blocks
            .iter()
            .flat_map(|block| &block.texts)
            .map(|text| text.text.capacity() + text.form.heap_bytes())
            .sum()
    }
}

/// One match: the `nth` of block `block` of the index.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MatchRef {
    pub block: u32,
    pub nth: u32,
}

/// A message that was found: a row of the Within tab.
#[derive(Clone, Debug, PartialEq)]
pub struct FoundMessage {
    /// The agent message (`m12`); `None` for an entry that is none (a note
    /// where a fork begins, inherited history).
    pub ordinal: Option<usize>,
    /// Who it is from, as the transcript labels it (`You`, `Claude`), or
    /// `Result` when its first match is in a tool's result.
    pub label: String,
    /// The source of its first match.
    pub source: TextSource,
    /// Its matches in transcript order.
    pub matches: Vec<MatchRef>,
    /// The text around the first match on one line, and the matches in it.
    pub preview: String,
    pub preview_matches: Vec<Range<usize>>,
    /// Some match holds the whole query.
    full: bool,
    score: f64,
}

/// The result of a search.
pub struct Found {
    pub request: FindRequest,
    pub index: Arc<FindIndex>,
    /// The found messages in transcript order.
    pub messages: Vec<FoundMessage>,
    /// Matches in all of them.
    pub total: usize,
    /// The matches of the found tool blocks, `(text of the block, range)`:
    /// the transcript may show those shortened.
    in_outputs: HashMap<u32, Vec<(usize, Range<usize>)>>,
    query: ViewSearchQuery,
}

impl std::fmt::Debug for Found {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Found")
            .field("request", &self.request)
            .field("messages", &self.messages.len())
            .field("total", &self.total)
            .finish()
    }
}

impl Found {
    /// The messages (indices into [`Self::messages`]) in `order`. Oldest and
    /// newest follow the transcript. Relevance: messages holding the whole
    /// query in one match first, then dialogue before tools before thinking,
    /// then by how much of the message the matches are.
    pub fn order(&self, order: ListSortOrder) -> Vec<u32> {
        let mut rows: Vec<u32> = (0..self.messages.len() as u32).collect();
        match order {
            ListSortOrder::Oldest => {}
            ListSortOrder::Newest => rows.reverse(),
            ListSortOrder::Relevance => rows.sort_by(|a, b| {
                let (a, b) = (&self.messages[*a as usize], &self.messages[*b as usize]);
                b.full
                    .cmp(&a.full)
                    .then_with(|| a.source.cmp(&b.source))
                    .then_with(|| b.score.total_cmp(&a.score))
            }),
        }
        rows
    }
}

/// The first text of a message with matches, and those.
struct FirstMatch<'a> {
    text: &'a IndexedText,
    ranges: Vec<(usize, usize)>,
    block: &'a FindBlock,
}

/// Search `index` for `request`; `None` when cancelled.
pub fn find(
    index: &Arc<FindIndex>,
    request: &FindRequest,
    cancelled: &dyn Fn() -> bool,
) -> Option<Found> {
    let query = request.query();
    let mut found = Found {
        request: request.clone(),
        index: index.clone(),
        messages: Vec::new(),
        total: 0,
        in_outputs: HashMap::new(),
        query: query.clone(),
    };
    if query.is_empty() {
        return Some(found);
    }
    let mut terms = vec![false; query.term_count()];
    for (ix, message) in index.messages.iter().enumerate() {
        if ix % CANCEL_EVERY == 0 && cancelled() {
            return None;
        }
        terms.fill(false);
        let mut matches = Vec::new();
        let mut full = false;
        // The first match, for the preview.
        let mut first: Option<FirstMatch<'_>> = None;
        let mut in_outputs = Vec::new();
        for &block_ix in &message.blocks {
            let block = index.block(block_ix);
            let mut nth = 0;
            let mut places = Vec::new();
            for (text_ix, text) in block.texts.iter().enumerate() {
                let ranges = query.match_ranges_in(&text.text, &text.form);
                if ranges.is_empty() {
                    continue;
                }
                if terms.contains(&false) {
                    query.mark_terms(&text.text, &text.form, &mut terms);
                }
                full = full
                    || terms.len() == 1
                    || ranges
                        .iter()
                        .any(|&(start, end)| query.covers_all_terms(&text.text[start..end]));
                for _ in &ranges {
                    matches.push(MatchRef {
                        block: block_ix,
                        nth,
                    });
                    nth += 1;
                }
                if block.output().is_some() {
                    places.extend(ranges.iter().map(|&(start, end)| (text_ix, start..end)));
                }
                if first.is_none() {
                    first = Some(FirstMatch {
                        text,
                        ranges,
                        block,
                    });
                }
            }
            if !places.is_empty() {
                in_outputs.push((block_ix, places));
            }
        }
        // Every word and literal, in one message.
        let Some(FirstMatch {
            text,
            ranges,
            block,
        }) = first.filter(|_| !terms.contains(&false))
        else {
            continue;
        };
        let (preview, preview_matches) = preview(&text.text, &ranges);
        // Term frequency against the message's length (BM25's saturation).
        let count = matches.len() as f64;
        let length = message.bytes as f64 / index.average_bytes;
        found.total += matches.len();
        found.in_outputs.extend(in_outputs);
        found.messages.push(FoundMessage {
            ordinal: message.ordinal,
            label: if block.result {
                RESULT_LABEL.to_string()
            } else {
                message.label.clone()
            },
            source: block.source,
            matches,
            preview,
            preview_matches,
            full,
            score: count / (count + 1.2 * (0.25 + 0.75 * length)),
        });
    }
    Some(found)
}

/// The text around the first of `ranges` on one line (whitespace runs become
/// one space), with the ranges that fall into it.
fn preview(text: &str, ranges: &[(usize, usize)]) -> (String, Vec<Range<usize>>) {
    let first = ranges.first().map_or(0, |range| range.0);
    let start = text[..first]
        .char_indices()
        .rev()
        .nth(PREVIEW_BEFORE_CHARS)
        .map_or(0, |(at, _)| at);
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    let mut marks: Vec<Range<usize>> = Vec::new();
    let mut ranges = ranges.iter().filter(|range| range.0 >= start).peekable();
    let mut open: Option<(usize, usize)> = None;
    let mut chars = 0;
    let mut pending_space = false;
    let mut cut = false;
    for (offset, c) in text[start..].char_indices() {
        let at = start + offset;
        if let Some((end, from)) = open
            && at >= end
        {
            marks.push(from..out.len());
            open = None;
        }
        if chars >= PREVIEW_CHARS {
            cut = true;
            break;
        }
        if c.is_whitespace() || c.is_control() {
            pending_space = !out.is_empty() && out != "…";
        } else {
            if pending_space {
                out.push(' ');
                chars += 1;
                pending_space = false;
            }
            if open.is_none()
                && let Some(&&(from, end)) = ranges.peek()
                && at >= from
            {
                ranges.next();
                open = Some((end, out.len()));
            }
            out.push(c);
            chars += 1;
        }
    }
    if let Some((_, from)) = open {
        marks.push(from..out.len());
    }
    if cut {
        out.push('…');
    }
    (out, marks)
}

/// How a highlighted match is drawn (`render::MatchStyles`, V-075, L-109).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Emphasis {
    /// The current match of the Within search.
    Current,
    /// Every other match of the Within search.
    Other,
    /// The list hit's hit (core `preview::MatchEmphasis::Hit`), drawn with
    /// the fill of [`Emphasis::Other`] (upstream 949ec4e: the filled block).
    Hit,
    /// Every other match of the list's query (core
    /// `preview::MatchEmphasis::Secondary`).
    Secondary,
}

/// Visible matches per item: `(segment, range, emphasis)`, in segment and
/// byte order.
pub type MatchesByItem = HashMap<usize, Vec<(usize, Range<usize>, Emphasis)>>;

/// Where a match is in the installed items.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MatchPlace {
    At {
        item: usize,
        segment: usize,
        range: Range<usize>,
    },
    /// Its block starts at this item, but this match is not, or not whole, in
    /// its visible text (a collapsed output).
    Hidden { item: usize },
    /// Its block is not shown (the display toggles hide it).
    Absent,
}

/// The matches of a search in the installed items.
#[derive(Clone, Debug, Default)]
pub struct Located {
    pub matches: Arc<MatchesByItem>,
    /// The items `(first, count)` of every found block that is shown.
    shown: HashMap<u32, (usize, usize)>,
    /// Of the blocks shown shortened: which of their matches are visible.
    visible: HashMap<u32, Vec<u32>>,
}

impl Located {
    pub fn is_shown(&self, block: u32) -> bool {
        self.shown.contains_key(&block)
    }

    pub fn place(&self, m: MatchRef) -> MatchPlace {
        let Some(&(first, count)) = self.shown.get(&m.block) else {
            return MatchPlace::Absent;
        };
        let mut left = match self.visible.get(&m.block) {
            Some(visible) => match visible.binary_search(&m.nth) {
                Ok(at) => at,
                Err(_) => return MatchPlace::Hidden { item: first },
            },
            None => m.nth as usize,
        };
        for item in first..first + count {
            let matches = self.matches.get(&item).map_or(&[][..], Vec::as_slice);
            if let Some((segment, range, _)) = matches.get(left) {
                return MatchPlace::At {
                    item,
                    segment: *segment,
                    range: range.clone(),
                };
            }
            left -= matches.len();
        }
        MatchPlace::Hidden { item: first }
    }
}

/// Find the matches of `found` in `items`.
pub fn locate(items: &[ViewerItem], found: &Found) -> Located {
    let mut matched = vec![false; found.index.blocks.len()];
    for m in found.messages.iter().flat_map(|message| &message.matches) {
        matched[m.block as usize] = true;
    }
    let mut shown: HashMap<u32, (usize, usize)> = HashMap::new();
    let mut visible = HashMap::new();
    let mut by_item = MatchesByItem::new();
    for (item_ix, item) in items.iter().enumerate() {
        let Some(&block) = found.index.by_key.get(&item.id.key) else {
            continue;
        };
        if !matched[block as usize] {
            continue;
        }
        // A block's items follow each other.
        shown.entry(block).or_insert((item_ix, 0)).1 += 1;
        let mut matches = Vec::new();
        match found.in_outputs.get(&block) {
            // Collapsed: one item, whose text depends on the width.
            Some(places) if item.cols_dependent => {
                let mut nths = Vec::new();
                for (nth, segment, range) in visible_matches(item, found.index.block(block), places)
                {
                    nths.push(nth);
                    matches.push((segment, range, Emphasis::Other));
                }
                visible.insert(block, nths);
            }
            _ => {
                for (segment_ix, segment) in item.segments.iter().enumerate() {
                    let form = NormalizedForm::new(&segment.text);
                    for (start, end) in found.query.match_ranges_in(&segment.text, &form) {
                        matches.push((segment_ix, start..end, Emphasis::Other));
                    }
                }
            }
        }
        if !matches.is_empty() {
            by_item.insert(item_ix, matches);
        }
    }
    Located {
        matches: Arc::new(by_item),
        shown,
        visible,
    }
}

/// The matches `places` of `block` that `item`, the block shown shortened,
/// has every character of: `(nth, segment, range in the segment)`.
///
/// The item's text is the beginning of the block's, except that lines are
/// wrapped (a result) or clipped, and spaces, bullets and the like differ.
/// So its characters are followed in the block's text as far as they agree.
/// Searching the item's text instead would find other matches: a wrapped
/// line begins or ends words, a clipped one lacks matches.
fn visible_matches(
    item: &ViewerItem,
    block: &FindBlock,
    places: &[(usize, Range<usize>)],
) -> Vec<(u32, usize, Range<usize>)> {
    let wrapped = item.kind == ItemKind::ToolResult;
    let mut full = characters(block.texts.iter().map(|text| text.text.as_str())).peekable();
    // The visible characters: `(text, byte)` in the block, segment and range
    // in the item.
    let mut seen: Vec<((usize, usize), usize, Range<usize>)> = Vec::new();
    for (segment, at, c) in characters(item.segments.iter().map(|s| s.text.as_str())) {
        if c == '\n' && !wrapped {
            // Whatever was clipped, the next line is the block's next one.
            full.by_ref().find(|&(.., c)| c == '\n');
            continue;
        }
        if c.is_whitespace() {
            continue;
        }
        let space = |c: char| c.is_whitespace() && (wrapped || c != '\n');
        while full.next_if(|&(.., c)| space(c)).is_some() {}
        match full.next_if(|&(.., expected)| c == expected) {
            Some((text, byte, _)) => seen.push(((text, byte), segment, at..at + c.len_utf8())),
            None if c.is_alphanumeric() => break,
            // The mark of a clipped line, a bullet, a table's line.
            None => {}
        }
    }
    let mut visible = Vec::new();
    for (nth, (text, range)) in places.iter().enumerate() {
        let before = |end: usize| seen.partition_point(|(place, ..)| *place < (*text, end));
        let shown = &seen[before(range.start)..before(range.end)];
        let (Some(first), Some(last)) = (shown.first(), shown.last()) else {
            continue;
        };
        let characters = block.texts[*text].text[range.clone()]
            .chars()
            .filter(|c| !c.is_whitespace());
        if shown.len() == characters.count() {
            visible.push((nth as u32, first.1, first.2.start..last.2.end));
        }
    }
    visible
}

/// The characters of `texts`, `(text, byte, character)`, each text a line (or
/// several) of its own.
fn characters<'a>(
    texts: impl Iterator<Item = &'a str>,
) -> impl Iterator<Item = (usize, usize, char)> {
    texts.enumerate().flat_map(|(ix, text)| {
        text.char_indices()
            .chain([(text.len(), '\n')])
            .map(move |(at, c)| (ix, at, c))
    })
}

/// The lazily built index of one opened transcript, shared with the searches
/// that run in the background: the first one builds it, the others wait for
/// it, and dropping the transcript cancels the build.
#[derive(Default)]
pub struct IndexSlot {
    index: Mutex<Option<Arc<FindIndex>>>,
    dropped: AtomicBool,
}

impl IndexSlot {
    /// The index, built now if there is none; `None` when dropped.
    pub fn get_or_build(&self, model: &ViewerModel) -> Option<Arc<FindIndex>> {
        let mut slot = self.index.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.is_none() {
            let dropped = || self.dropped.load(Ordering::SeqCst);
            *slot = Some(Arc::new(FindIndex::build(model, &dropped)?));
        }
        slot.clone()
    }

    /// The transcript is gone: stop building.
    pub fn drop_index(&self) {
        self.dropped.store(true, Ordering::SeqCst);
    }

    /// Whether the index exists (never waits for a build).
    pub fn is_built(&self) -> bool {
        self.index
            .try_lock()
            .is_ok_and(|slot| slot.as_ref().is_some())
    }
}
