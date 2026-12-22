// Copyright 2021 the Parley Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use crate::inline_box::{InlineBox, LayoutInlineBox};
use crate::layout::spacing::{Justification, Spacing};
use crate::layout::style_metrics::{BoxMetrics, StyleMetrics};
use crate::layout::whitespace::{is_collapsible_space, preserved_space_hangs, whitespace_hangs};
use crate::layout::{ContentWidths, LineMetrics, Style};
use crate::resolve::ResolvedStyle;
use crate::style::Brush;
use crate::{
    IndentOptions, InlineBoxKind, LineHeight, OverflowWrap, TextWrapMode, WhiteSpaceCollapse,
};
use core::ops::Range;

use alloc::boxed::Box;
use alloc::vec::Vec;
use parlance::BidiLevel;
use parley_engine::shape::{Character, Whitespace};
use parley_engine::{ShapedRun, ShapedSlice, ShapedText};

/// `HarfRust`-based run data
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RunData {
    /// Font attributes, needed for accessibility.
    pub(crate) font_attrs: fontique::Attributes,
    /// Synthesis for rendering (contains variation settings)
    pub(crate) synthesis: fontique::Synthesis,
    /// The line height
    pub line_height: f32,
    /// Additional spacing inserted between this run's atoms.
    ///
    /// TODO: Letter spacing in the form of gaps should not be applied between cursive scripts, see
    /// [CSS Text 4 § 8.2.1][css-spacing-cursive]. Currently we erroneously *do* apply it.
    ///
    /// [css-spacing-cursive]: https://www.w3.org/TR/css-text-4/#cursive-tracking
    pub(crate) spacing: Spacing,
    /// The box metrics this run adds to the line box, if this run has uniform box metrics.
    ///
    /// If the metrics change within the run, this is `None`. The run's boxes should then be
    /// resolved per style.
    pub(crate) run_box: Option<BoxMetrics>,
    /// Whether this run has atoms with styles changing mid-atom.
    ///
    /// This can happen when ligatures span across styles, or (awkwardly) if a style changes within
    /// a grapheme.
    pub(crate) has_mixed_style_atoms: bool,
    pub(crate) tab_space: f32,
    /// The glyph and advance of the hyphen drawn where a line breaks at a soft hyphen.
    pub(crate) hyphen: Option<(u32, f32)>,
    pub(crate) inline_edge: Option<crate::InlineEdge>,
}

impl RunData {
    /// Whether this run stands for the end edge of an inline box.
    #[inline(always)]
    pub(crate) fn is_end_edge(&self) -> bool {
        matches!(self.inline_edge, Some(edge) if !edge.is_start)
    }
}

pub(crate) fn tab_advance(tab_size: crate::TabSize, run: &RunData, position: f32) -> f32 {
    let space = run.tab_space;
    let stop = tab_size.stop(space, run.spacing.letter + run.spacing.word);
    if stop <= 0.0 {
        return run.spacing.letter;
    }
    let advance = stop - position % stop;
    if advance < space / 2.0 {
        advance + stop
    } else {
        advance
    }
}

/// The metrics of a run's box. This differs from the style-derived box by taking into account any
/// fallback fonts (rather than just using the first available font).
///
/// Per [CSS Inline 3 § 4.1], glyphs from fonts other than the first available font only
/// contribute to the line when the `line-height` is `normal` ([`LineHeight::MetricsRelative`]);
/// otherwise the style's span box alone sizes the line and this returns `None`.
///
/// [CSS Inline 3 § 4.1]: https://drafts.csswg.org/css-inline-3/#inline-height
#[inline]
pub(crate) fn run_box_metrics<B: Brush>(
    style: &Style<B>,
    shaped_run: &ShapedRun,
    quantize: bool,
) -> Option<BoxMetrics> {
    match style.line_height {
        LineHeight::MetricsRelative(_) => {
            let (size, metrics) = (shaped_run.font_size, &shaped_run.font_metrics);
            let line_height = style.line_height.resolve(size, metrics, quantize);
            Some(BoxMetrics::from_font(
                metrics,
                line_height,
                quantize,
                style.dominant_baseline,
            ))
        }
        LineHeight::FontSizeRelative(_) | LineHeight::Absolute(_) => None,
    }
}

#[derive(Copy, Clone, Default, PartialEq, Debug)]
pub enum BreakReason {
    #[default]
    None,
    Regular,
    Explicit,
    Emergency,
}

/// The hyphen drawn at the logical end of a line that breaks at a soft hyphen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LineHyphen {
    pub(crate) glyph: u32,
    pub(crate) advance: f32,
    /// The line item the hyphen belongs to, as an index into the line's items.
    pub(crate) item: u32,
}

#[derive(Clone, Default, Debug, PartialEq)]
pub(crate) struct LineData {
    /// Range of the source text.
    pub(crate) text_range: Range<usize>,
    /// Range of line items.
    pub(crate) item_range: Range<usize>,
    /// Metrics for the line.
    pub(crate) metrics: LineMetrics,
    /// The cause of the line break.
    pub(crate) break_reason: BreakReason,
    /// Maximum advance for the line.
    pub(crate) max_advance: f32,
    /// The number of justification opportunities on the line.
    pub(crate) num_justification_opportunities: u32,
    /// The hyphen ending the line, if it breaks at a soft hyphen.
    pub(crate) hyphen: Option<LineHyphen>,
    pub(crate) justification: Justification,
    /// This line's entries in [`LayoutData::aligned_subtree_offsets`].
    ///
    /// Empty for lines with only baseline-relative content because the root aligned subtree
    /// for each line trivially has an offset of 0
    pub(crate) aligned_subtree_offsets: Range<u32>,
}

/// Position of an [independent aligned subtree] rooted at a span with
/// `vertical-align: top | bottom` on a line. Computed for each such subtree on the line in
/// `BreakLines::finish_line`.
///
/// [independent aligned subtree]: crate::layout::style_metrics#aligned-subtrees
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct AlignedSubtreeOffset {
    /// Style index of the subtree root (a span with `vertical-align: top | bottom`)
    pub(crate) root: u16,
    /// Offset from the line's baseline to the subtree's baseline (positive upwards).
    pub(crate) baseline_offset: f32,
}

impl LineData {
    /// Offset from the line's baseline to the baseline of the aligned subtree rooted at style
    /// `root` (positive upwards). `offsets` is [`LayoutData::aligned_subtree_offsets`].
    pub(crate) fn aligned_subtree_offset(
        &self,
        offsets: &[AlignedSubtreeOffset],
        root: u16,
    ) -> f32 {
        if root == 0 {
            return 0.;
        }
        let range =
            self.aligned_subtree_offsets.start as usize..self.aligned_subtree_offsets.end as usize;
        offsets[range]
            .iter()
            .find(|subtree| subtree.root == root)
            .map_or(0., |subtree| subtree.baseline_offset)
    }

    /// Absolute block-axis coordinate (offset from the top of the layout) of the baseline of the given style's span box.
    // `offsets` is [`LayoutData::aligned_subtree_offsets`].
    pub(crate) fn style_baseline(
        &self,
        offsets: &[AlignedSubtreeOffset],
        metrics: &StyleMetrics,
    ) -> f32 {
        self.metrics.baseline
            - self.aligned_subtree_offset(offsets, metrics.aligned_subtree_root)
            - metrics.baseline_offset
            + metrics.alphabetic_drop
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LineItemData {
    /// Whether the item is a run or an inline box
    pub(crate) kind: LayoutItemKind,
    /// The index of the run or inline box in the runs or `inline_boxes` vec
    pub(crate) index: usize,
    /// Bidi level for the item (used for reordering)
    pub(crate) bidi_level: BidiLevel,

    // Fields that only apply to text runs (Ignored for boxes)
    // TODO: factor this out?
    /// Range of the source text.
    pub(crate) text_range: Range<usize>,
    /// This run's shaped clusters on this line, as a range into [`ShapedText::shaped_clusters`].
    ///
    /// The bounds are atom-aligned.
    pub(crate) shaped_cluster_range: Range<u32>,
}

impl LineItemData {
    #[inline(always)]
    pub(crate) fn is_rtl(&self) -> bool {
        self.bidi_level.is_rtl()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LayoutItemKind {
    TextRun,
    InlineBox,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LayoutItem {
    /// Whether the item is a run or an inline box
    pub(crate) kind: LayoutItemKind,
    /// The index of the run or inline box in the runs or `inline_boxes` vec
    pub(crate) index: usize,
    /// Bidi level for the item (used for reordering)
    pub(crate) bidi_level: BidiLevel,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ColdLayoutData {
    /// The byte offset where each bidi paragraph starts and its base level.
    pub(crate) paragraph_levels: Vec<(usize, BidiLevel)>,
    /// Byte offsets of the bidi controls pushed with `TreeBuilder::push_bidi_control`. They
    /// order the text around them but, like Blink's opaque items, never make a line visible.
    pub(crate) bidi_controls: Vec<usize>,
    pub(crate) inline_end_marks: Vec<usize>,
    pub(crate) zwsp_positions: Vec<(usize, ZwspPosition)>,
    pub(crate) inline_boxes: Vec<LayoutInlineBox>,
    /// Position of each aligned subtree rooted at a `vertical-align: top | bottom` style on each line.
    /// The root aligned subtree of each line doesn't have an entry as its offset is trivially zero.
    ///
    /// Each line owns a contiguous slice ([`LineData::aligned_subtree_offsets`]).
    pub(crate) aligned_subtree_offsets: Vec<AlignedSubtreeOffset>,
    pub(crate) split_item_ceils: Vec<(usize, parley_engine::ClusterGrowth)>,
    pub(crate) rtl_item_ends: Vec<(usize, f32)>,
}

impl ColdLayoutData {
    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.paragraph_levels.is_empty()
            && self.bidi_controls.is_empty()
            && self.inline_end_marks.is_empty()
            && self.zwsp_positions.is_empty()
            && self.inline_boxes.is_empty()
            && self.aligned_subtree_offsets.is_empty()
            && self.split_item_ceils.is_empty()
            && self.rtl_item_ends.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LayoutData<B: Brush> {
    // General settings (directly from the "builder")
    /// The display scale factor
    pub(crate) scale: f32,
    /// Whether metrics should be quantized to pixel boundaries
    pub(crate) quantize: bool,
    /// The `BiDi` base level
    pub(crate) base_level: BidiLevel,
    /// The length of the text in the layout
    pub(crate) text_len: usize,

    // Output of style resolution (input to line breaking)
    pub(crate) styles: Box<[Style<B>]>,
    pub(crate) style_metrics: Box<[StyleMetrics]>,

    // Output of shaping (input to line breaking)
    pub(crate) shaped_text: ShapedText,
    pub(crate) runs: Box<[RunData]>,
    pub(crate) items: Box<[LayoutItem]>,

    // Output of line breaking
    /// The lines in the layout
    pub(crate) lines: Box<[LineData]>,
    /// Items within each line
    pub(crate) line_items: Box<[LineItemData]>,
    /// Cold/rare layout buffers allocated lazily on demand.
    pub(crate) cold: Option<Box<ColdLayoutData>>,
    /// The width constraint that was used to line break the layout
    pub(crate) layout_max_advance: f32,
    /// The computed width of the layout excluding hanging whitespace
    pub(crate) width: f32,
    /// The computed width of the layout including hanging whitespace
    pub(crate) full_width: f32,
    /// The computed height of the layout
    pub(crate) height: f32,

    // Output of alignment
    /// The alignment that was applied to the layout, if any.
    pub(crate) alignment: Option<super::Alignment>,
    /// The text-indent amount in layout units.
    pub(crate) indent_amount: f32,
    /// Options controlling text-indent behavior (each-line, hanging).
    pub(crate) indent_options: IndentOptions,
    /// Whether an in-flow inline box with no size still gives its line the strut height.
    pub(crate) empty_boxes_open_lines: bool,
    /// Whether a line gets the root strut only once it holds text (the quirks mode line height
    /// rule). Span boxes then also stay off lines where they hold no text.
    pub(crate) strut_needs_text: bool,
}

impl<B: Brush> Default for LayoutData<B> {
    fn default() -> Self {
        Self {
            scale: 1.,
            quantize: true,
            base_level: BidiLevel::new(0),
            text_len: 0,
            width: 0.,
            full_width: 0.,
            height: 0.,
            styles: Box::default(),
            style_metrics: Box::default(),
            shaped_text: ShapedText::new(),
            runs: Box::default(),
            items: Box::default(),
            lines: Box::default(),
            line_items: Box::default(),
            cold: None,
            alignment: None,
            layout_max_advance: 0.0,
            indent_amount: 0.0,
            indent_options: IndentOptions::default(),
            empty_boxes_open_lines: false,
            strut_needs_text: false,
        }
    }
}

/// The base level of the paragraph in `paragraphs` (start offsets with levels) holding byte
/// `index`, or `base_level` when there are none.
pub(crate) fn paragraph_level_at(
    paragraphs: &[(usize, BidiLevel)],
    base_level: BidiLevel,
    index: usize,
) -> BidiLevel {
    let count = paragraphs.partition_point(|(start, _)| *start <= index);
    count
        .checked_sub(1)
        .and_then(|last| paragraphs.get(last))
        .map_or(base_level, |(_, level)| *level)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ZwspPosition {
    Author,
    SuppressBreak,
    AllowBreak,
}

impl<B: Brush> LayoutData<B> {
    #[inline]
    pub(crate) fn cold_mut(&mut self) -> &mut ColdLayoutData {
        self.cold.get_or_insert_default()
    }

    #[inline]
    pub(crate) fn prune_cold_if_empty(&mut self) {
        if self.cold.as_deref().is_some_and(ColdLayoutData::is_empty) {
            self.cold = None;
        }
    }

    #[inline]
    pub(crate) fn paragraph_levels(&self) -> &[(usize, BidiLevel)] {
        self.cold
            .as_deref()
            .map_or(&[], |cold| cold.paragraph_levels.as_slice())
    }

    #[inline]
    pub(crate) fn bidi_controls(&self) -> &[usize] {
        self.cold
            .as_deref()
            .map_or(&[], |cold| cold.bidi_controls.as_slice())
    }

    #[inline]
    pub(crate) fn inline_end_marks(&self) -> &[usize] {
        self.cold
            .as_deref()
            .map_or(&[], |cold| cold.inline_end_marks.as_slice())
    }

    #[inline]
    pub(crate) fn zwsp_positions(&self) -> &[(usize, ZwspPosition)] {
        self.cold
            .as_deref()
            .map_or(&[], |cold| cold.zwsp_positions.as_slice())
    }

    #[inline]
    pub(crate) fn inline_boxes(&self) -> &[LayoutInlineBox] {
        self.cold
            .as_deref()
            .map_or(&[], |cold| cold.inline_boxes.as_slice())
    }

    #[inline]
    pub(crate) fn inline_boxes_mut(&mut self) -> &mut [LayoutInlineBox] {
        self.cold
            .as_deref_mut()
            .map_or(&mut [], |cold| cold.inline_boxes.as_mut_slice())
    }

    #[inline]
    pub(crate) fn aligned_subtree_offsets(&self) -> &[AlignedSubtreeOffset] {
        self.cold
            .as_deref()
            .map_or(&[], |cold| cold.aligned_subtree_offsets.as_slice())
    }

    #[inline]
    pub(crate) fn split_item_ceils(&self) -> &[(usize, parley_engine::ClusterGrowth)] {
        self.cold
            .as_deref()
            .map_or(&[], |cold| cold.split_item_ceils.as_slice())
    }

    #[inline]
    pub(crate) fn rtl_item_ends(&self) -> &[(usize, f32)] {
        self.cold
            .as_deref()
            .map_or(&[], |cold| cold.rtl_item_ends.as_slice())
    }

    pub(crate) fn is_inline_end_mark(&self, characters: &[Character]) -> bool {
        (!self.inline_end_marks().is_empty() || !self.bidi_controls().is_empty())
            && characters.iter().all(|character| {
                self.is_inline_end_mark_at(character.text_byte_range().start)
            })
    }

    pub(crate) fn is_inline_end_mark_at(&self, offset: usize) -> bool {
        self.inline_end_marks().binary_search(&offset).is_ok()
            || self.bidi_controls().binary_search(&offset).is_ok()
    }

    fn zwsp_position(&self, offset: usize) -> Option<ZwspPosition> {
        let positions = self.zwsp_positions();
        positions
            .binary_search_by_key(&offset, |&(offset, _)| offset)
            .ok()
            .map(|index| positions[index].1)
    }

    pub(crate) fn is_author_zwsp(&self, character: &Character) -> bool {
        self.zwsp_position(character.text_byte_range().start) == Some(ZwspPosition::Author)
    }

    /// Whether a line can wrap before shaped cluster `cluster` of item `item_idx` although the
    /// character before it is in a span that does not wrap: closing that span brings back the
    /// wrapping of the span around both. Like Chrome, this does not apply after a space.
    #[cold]
    pub(crate) fn wraps_after_closing(&self, item_idx: usize, cluster: u32) -> bool {
        let clusters = self.shaped_text.shaped_clusters();
        let next_style = clusters[cluster as usize].style_index;
        let mut start = self.shaped_text.runs()[self.items[item_idx].index]
            .shaped_clusters_range
            .start;
        let mut item_idx = item_idx;
        let mut end = cluster;
        let last = loop {
            if end > start {
                break &clusters[end as usize - 1];
            }
            let Some(previous) = item_idx.checked_sub(1) else {
                return false;
            };
            item_idx = previous;
            let item = &self.items[item_idx];
            match item.kind {
                LayoutItemKind::InlineBox => {
                    if self.inline_boxes()[item.index].inline_box.kind == InlineBoxKind::InFlow {
                        return false;
                    }
                }
                LayoutItemKind::TextRun => {
                    let is_end_edge = self.runs[item.index].is_end_edge();
                    let run = &self.shaped_text.runs()[item.index].shaped_clusters_range;
                    start = run.start;
                    end = if is_end_edge { run.start } else { run.end };
                }
            }
        };
        if matches!(last.whitespace(), Whitespace::Space | Whitespace::Tab) {
            return false;
        }
        let mut before = last.style_index;
        while before != 0 && before != next_style {
            before = self.styles[usize::from(before)].parent;
            let mut after = next_style;
            loop {
                if after == before {
                    return self.styles[usize::from(before)].text_wrap_mode == TextWrapMode::Wrap;
                }
                if after == 0 {
                    break;
                }
                after = self.styles[usize::from(after)].parent;
            }
        }
        false
    }

    pub(crate) fn soft_wrap_before(&self, offset: usize, original: bool) -> bool {
        match self.zwsp_position(offset) {
            Some(ZwspPosition::AllowBreak) => true,
            Some(ZwspPosition::SuppressBreak) => false,
            _ => original,
        }
    }

    pub(crate) fn clear(&mut self) {
        self.scale = 1.;
        self.quantize = true;
        self.base_level = BidiLevel::new(0);
        self.text_len = 0;
        self.width = 0.;
        self.full_width = 0.;
        self.height = 0.;
        self.layout_max_advance = 0.0;
        self.indent_amount = 0.0;
        self.indent_options = IndentOptions::default();
        self.empty_boxes_open_lines = false;
        self.strut_needs_text = false;
        self.styles = Box::default();
        self.style_metrics = Box::default();
        self.shaped_text.clear();
        self.runs = Box::default();
        self.items = Box::default();
        self.lines = Box::default();
        self.line_items = Box::default();
        self.cold = None;
        self.alignment = None;
    }

    /// The base level of the bidi paragraph holding the text at byte `index`.
    pub(crate) fn paragraph_level_at(&self, index: usize) -> BidiLevel {
        paragraph_level_at(self.paragraph_levels(), self.base_level, index)
    }

    pub(crate) fn matches_paragraph_level(&self, level: BidiLevel, text_start: usize) -> bool {
        level == self.paragraph_level_at(text_start)
    }

    /// Processes a shaped run into [`RunData`] and a [`LayoutItem`].
    ///
    /// `char_styles` are the style indices of the text's characters.
    #[expect(clippy::cast_possible_truncation, reason = "deferred")]
    pub(crate) fn build_run_data(
        &self,
        shaped_run_idx: usize,
        run_style: &ResolvedStyle<B>,
        spacing: Spacing,
        char_styles: &[u16],
    ) -> (RunData, BidiLevel) {
        let shaped_run = &self.shaped_text.runs()[shaped_run_idx];
        debug_assert!(
            !shaped_run.shaped_clusters_range.is_empty(),
            "Shaped runs returned by `parley_engine` must be non-empty"
        );
        let style_index =
            self.shaped_text.characters()[shaped_run.characters_range.start as usize].style_index;

        let line_height = self.styles[style_index as usize].line_height.resolve(
            shaped_run.font_size,
            &shaped_run.font_metrics,
            self.quantize,
        );

        // The run's box metrics, if it's uniform across all the styles within the run. A run's box
        // can change mid-run if the line height changes.
        let run_box = {
            let chars = shaped_run.range.char_range.clone();
            let first_style = char_styles[chars.start];
            let line_height = self.styles[usize::from(first_style)].line_height;

            let uniform_line_height = char_styles[chars].iter().all(|&s| {
                s == first_style || self.styles[usize::from(s)].line_height == line_height
            });

            if uniform_line_height {
                run_box_metrics(
                    &self.styles[usize::from(first_style)],
                    shaped_run,
                    self.quantize,
                )
            } else {
                None
            }
        };

        // An atom has mixed styles iff a style changes at one of its characters other than its
        // first.
        let has_mixed_style_atoms = {
            let chars = shaped_run.range.char_range.clone();
            let slice = self.shaped_text.run_slice(shaped_run_idx as u32);
            (chars.start + 1..chars.end).any(|char_idx| {
                char_styles[char_idx - 1] != char_styles[char_idx]
                    && slice
                        .atom_at_char(char_idx as u32)
                        .is_some_and(|atom| atom.char_range().start != char_idx as u32)
            })
        };

        let tab_space = self
            .shaped_text
            .run_slice(shaped_run_idx as u32)
            .shaped_clusters()
            .iter()
            .find(|cluster| cluster.whitespace() == Whitespace::Tab)
            .map_or(0.0, |cluster| cluster.advance);
        let font = &self.shaped_text.fonts()[shaped_run.font_index];
        let run = RunData {
            font_attrs: fontique::Attributes {
                width: run_style.font_width,
                weight: run_style.font_weight,
                style: run_style.font_style,
            },
            synthesis: font.synthesis,
            line_height,
            spacing,
            run_box,
            has_mixed_style_atoms,
            tab_space,
            hyphen: self.shaped_text.hyphen_glyph(shaped_run),
            inline_edge: run_style.inline_edge,
        };

        (run, shaped_run.bidi_level)
    }

    /// Calculates the min- and max-content widths of the layout.
    ///
    /// The max-content width is the widest line when breaking only at forced breaks. The
    /// min-content width is the widest line when breaking at every opportunity.
    ///
    /// This should mirror the line breaker in terms of layout decisions like hanging whitespace (if
    /// it doesn't, one of the calculations is buggy).
    ///
    /// Hanging whitespace is not considered when measuring the line's content for fit, but some
    /// whitespace hangs *conditionally*. See the module-level docs of [`crate::layout::whitespace`]
    /// for an explanation of how conditionally and unconditionally hanging whitespace are
    /// determined. For the content widths this means:
    ///
    /// - max-content width: if there's a conditionally-hanging suffix of whitespace, it fits, so
    ///   nothing hangs; without one, the unconditionally hanging whitespace hangs in full.
    /// - min-content width: any conditionally-hanging suffix hangs in full, so all hanging
    ///   whitespace hangs in full.
    pub(crate) fn calculate_content_widths(&self) -> ContentWidths {
        ContentWidthsMeasurer::new(self.indent_amount, self.indent_options).measure(self)
    }
}

struct ContentWidthsMeasurer {
    min_width: f32,
    max_width: f32,

    running_min_width: f32,
    running_max_width: f32,

    /// Whether anything has been placed on the current line yet. If not, a soft wrap opportunity
    /// doesn't end it, and if the layout ends there (e.g., directly after a forced break), the line
    /// box is not included in the layout.
    line_has_content: bool,

    /// The running advance of whitespace that would hang if a line ended here. Can exceed
    /// `running_min_width` when the hanging whitespace started before the last break
    /// opportunity, in which case the line consists entirely of hanging whitespace.
    running_hanging_whitespace: f32,

    /// Whether that running whitespace hangs conditionally before a forced break (following CSS
    /// Text 4 § 4.3.2, that's the case for `WhiteSpaceCollapse::Preserve`). Conditionally hanging
    /// whitespace only hangs if it doesn't fit, which here means it counts towards the max-content
    /// width, but not the min-content width.
    hangs_conditionally: bool,

    text_wrap_mode: TextWrapMode,

    /// Indents for lines following a soft/hard wrap.
    soft_indent: f32,
    hard_indent: f32,

    line_growth: Vec<(usize, f32)>,
    cluster_base: usize,

    item_ends: Vec<(usize, f32)>,
    running_hanging_min: f32,
    inline_end_space_min: InlineEndSpace,
    inline_end_space_max: InlineEndSpace,
    preserved_inline_end_min: InlineEndSpace,
    part_start: f32,
    snap_extra: f32,
    closed_parts: Vec<(f32, f32)>,
    /// The advance a hyphen adds if the line breaks here, right after a soft hyphen.
    hyphen_advance: f32,
}

#[derive(Default)]
struct InlineEndSpace {
    spaces: f32,
    before_edge: f32,
}

impl InlineEndSpace {
    fn add(
        &mut self,
        advance: f32,
        trailing_space: bool,
        edge: Option<crate::InlineEdge>,
        end_mark: bool,
    ) {
        match edge {
            Some(edge) if !edge.is_start => {
                if advance != 0. {
                    self.before_edge = self.spaces;
                }
            }
            None if trailing_space => self.spaces += advance,
            None if end_mark => {}
            _ => *self = Self::default(),
        }
    }
}

impl ContentWidthsMeasurer {
    fn item_remainder_at(&self, cluster: usize) -> Option<f32> {
        self.item_ends
            .binary_search_by_key(&cluster, |&(end, _)| end)
            .ok()
            .and_then(|index| self.item_ends.get(index))
            .map(|&(_, remainder)| remainder)
    }

    fn snap(&self, width: f32) -> f32 {
        if self.item_ends.is_empty() {
            width
        } else {
            (width * 64.0).ceil() / 64.0
        }
    }

    fn close_part(&mut self) {
        let part = self.running_min_width - self.part_start;
        let extra = self.snap(part) - part;
        self.closed_parts.push((self.part_start, extra));
        self.snap_extra += extra;
        self.part_start = self.running_min_width;
    }

    fn start_min_line(&mut self, indent: f32) {
        self.running_min_width = indent;
        self.inline_end_space_min = InlineEndSpace::default();
        self.preserved_inline_end_min = InlineEndSpace::default();
        self.part_start = indent;
        self.snap_extra = 0.0;
        self.closed_parts.clear();
    }

    fn min_line_width(&self) -> f32 {
        let end = self.running_min_width
            - self.running_hanging_min
            - self.inline_end_space_min.before_edge;
        self.min_line_width_at(end) - self.preserved_inline_end_min.before_edge
    }

    fn min_line_width_at(&self, end: f32) -> f32 {
        let open = end - self.part_start;
        if open >= 0.0 {
            return end + self.snap_extra + self.snap(open) - open;
        }
        let mut extra = self.snap_extra;
        for &(start, part_extra) in self.closed_parts.iter().rev() {
            extra -= part_extra;
            let part = end - start;
            if part >= 0.0 {
                return end + extra + self.snap(part) - part;
            }
        }
        end + extra
    }

    fn line_growth_at(&self, cluster: usize) -> f32 {
        let start = self.line_growth.partition_point(|&(grown, _)| grown < cluster);
        self.line_growth[start..]
            .iter()
            .take_while(|&&(grown, _)| grown == cluster)
            .map(|&(_, extra)| extra)
            .sum()
    }

    #[inline(always)]
    fn new(indent_amount: f32, indent_options: IndentOptions) -> Self {
        let first_line_indent = indent_options.indent_for_first_line(indent_amount);
        Self {
            line_growth: Vec::new(),
            cluster_base: 0,
            item_ends: Vec::new(),
            running_hanging_min: 0.,
            inline_end_space_min: InlineEndSpace::default(),
            inline_end_space_max: InlineEndSpace::default(),
            preserved_inline_end_min: InlineEndSpace::default(),
            part_start: first_line_indent,
            snap_extra: 0.,
            closed_parts: Vec::new(),
            hyphen_advance: 0.0,
            min_width: 0.,
            max_width: 0.,
            running_min_width: first_line_indent,
            running_max_width: first_line_indent,
            running_hanging_whitespace: 0.,
            hangs_conditionally: false,
            text_wrap_mode: TextWrapMode::Wrap,
            soft_indent: indent_options.indent_following_soft_wrap_break(indent_amount),
            hard_indent: indent_options.indent_following_forced_line_break(indent_amount),
            line_has_content: false,
        }
    }

    /// Ends the current min-content fragment at a soft wrap opportunity.
    ///
    /// Under a min-content constraint, every soft wrap opportunity is taken, unless the line has no
    /// content yet or its running width is still negative (due to a negative indent or inline box).
    /// The next fragment then starts a line after a soft wrap break, which will be indented iff the
    /// indent is "hanging" (see [`IndentOptions::hanging`]).
    #[inline(always)]
    fn soft_break(&mut self, line_has_content: bool) {
        if !line_has_content || self.running_min_width < 0.0 {
            return;
        }
        self.min_width = self
            .min_width
            .max(self.min_line_width() + self.hyphen_advance);
        self.start_min_line(self.soft_indent);
    }

    /// Ends the current line at a forced break.
    ///
    /// Note that a line that ends in a forced break is laid out even if it holds nothing else
    /// ([CSS 2.2 § 9.4.2][css-inline-formatting]).
    ///
    /// [css-inline-formatting]: https://www.w3.org/TR/CSS22/visuren.html#inline-formatting
    #[inline(always)]
    fn hard_break(&mut self) {
        self.min_width = self.min_width.max(self.min_line_width());
        if !self.hangs_conditionally {
            self.running_max_width -= self.running_hanging_whitespace;
        }
        self.max_width = self
            .max_width
            .max(self.running_max_width - self.inline_end_space_max.before_edge);
        self.inline_end_space_max = InlineEndSpace::default();
        self.running_hanging_whitespace = 0.0;
        self.running_hanging_min = 0.0;
        self.line_has_content = false;
        self.start_min_line(self.hard_indent);
        self.running_max_width = self.hard_indent;
    }

    #[inline(always)]
    fn measure<B: Brush>(mut self, layout_data: &LayoutData<B>) -> ContentWidths {
        self.line_growth = layout_data
            .split_item_ceils()
            .iter()
            .map(|(_, growth)| (growth.cluster(), growth.extra()))
            .collect();
        self.line_growth.sort_by_key(|&(cluster, _)| cluster);
        self.item_ends = layout_data.shaped_text.text_item_ends().collect();
        let mut items = layout_data.items.iter();
        while let Some(item) = items.next() {
            let item_idx = layout_data.items.len() - items.len() - 1;
            match item.kind {
                LayoutItemKind::TextRun => {
                    let slice = layout_data.shaped_text.run_slice(item.index as u32);
                    let run = &layout_data.runs[item.index];
                    self.cluster_base = layout_data
                        .shaped_text
                        .runs()
                        .get(item.index)
                        .and_then(|shaped| usize::try_from(shaped.shaped_clusters_range.start).ok())
                        .unwrap_or(usize::MAX);
                    // Trailing whitespace can only hang if it ends up at the line's end edge after
                    // bidi reordering. We don't currently apply UAX #9 L1 (resetting trailing
                    // whitespace to paragraph level), so only logically-last items that match the
                    // paragraph level are guaranteed to be at that edge.
                    let can_hang = layout_data.matches_paragraph_level(
                        item.bidi_level,
                        slice.text_byte_range(slice.char_range()).start,
                    );
                    let is_rtl = item.bidi_level.is_rtl();

                    if run.spacing.is_zero() {
                        self.measure_text_run::<B, false>(
                            layout_data,
                            item_idx,
                            slice,
                            run,
                            can_hang,
                            is_rtl,
                        );
                    } else {
                        self.measure_text_run::<B, true>(
                            layout_data,
                            item_idx,
                            slice,
                            run,
                            can_hang,
                            is_rtl,
                        );
                    }
                }
                LayoutItemKind::InlineBox => {
                    let inline_boxes = layout_data.inline_boxes();
                    let layout_box = &inline_boxes[item.index];
                    let inline_box = &layout_box.inline_box;
                    if inline_box.kind == InlineBoxKind::InFlow {
                        let previous_mode = self.text_wrap_mode;
                        self.text_wrap_mode = layout_data.styles
                            [usize::from(layout_box.parent_style_index)]
                        .text_wrap_mode;
                        let next = items.as_slice().iter().find(|next| {
                            next.kind == LayoutItemKind::TextRun
                                || inline_boxes[next.index].inline_box.kind
                                    == InlineBoxKind::InFlow
                        });
                        // A forced break right after a box suppresses the box's soft wrap
                        // opportunity.
                        let followed_by_inline_content = match next {
                            Some(next) if next.kind == LayoutItemKind::TextRun => {
                                let slice = layout_data.shaped_text.run_slice(next.index as u32);
                                slice.shaped_clusters()[0].whitespace() != Whitespace::Newline
                            }
                            Some(_) => true,
                            None => false,
                        };
                        self.measure_inline_box(
                            inline_box,
                            previous_mode,
                            followed_by_inline_content,
                        );
                    }
                }
            }
        }

        // The end of a layout is considered to be a forced line break as per CSS Text 4 § 5, so
        // whitespace can hang conditionally.
        if self.line_has_content {
            self.hard_break();
        }

        // Negative-width inline boxes (e.g. negative margins) can make the max-content width
        // smaller than the min-content width. CSS Sizing 3 § 2.1 requires the max-content size to
        // be floored by the min-content size.
        self.max_width = self.max_width.max(self.min_width);

        ContentWidths {
            min: self.min_width,
            max: self.max_width,
        }
    }

    /// Measures a text run.
    ///
    /// The run is scanned one shaped cluster at a time. break opportunities are only considered at
    /// grapheme starts, and the hanging-whitespace accumulator is updated per cluster (a cluster
    /// that doesn't hang resets it, one that does extends it), which is equivalent to the per-atom
    /// "hangs entirely / hangs partially from the logical end" rule of
    /// [`atom_hanging_advance`](crate::layout::whitespace::atom_hanging_advance).
    ///
    /// With `SPACED`, each atom's spacing gap is added to the cluster on its visual end, i.e., its
    /// logically last cluster for LTR and its logically first cluster for RTL. The gap then hangs
    /// with that cluster, as in `atom_hanging_advance`. Without `SPACED`, `spacing` is ignored.
    #[inline(always)]
    fn measure_text_run<B: Brush, const SPACED: bool>(
        &mut self,
        layout_data: &LayoutData<B>,
        item_idx: usize,
        slice: ShapedSlice<'_>,
        run: &RunData,
        can_hang: bool,
        is_rtl: bool,
    ) {
        let clusters = slice.shaped_clusters();
        let styles = &layout_data.styles;
        let is_end_edge = run.is_end_edge();
        // The cluster index at which nothing has been placed on the current line yet, if any.
        let mut empty_at = if self.line_has_content { usize::MAX } else { 0 };

        // The spacing gap of the current atom.
        let mut gap = 0.;
        let mut skip_atom = false;
        for (i, cluster) in clusters.iter().enumerate() {
            let whitespace = cluster.whitespace();
            let style = &styles[cluster.style_index as usize];
            let is_atom_start = i == 0 || cluster.is_grapheme_start();
            if is_atom_start {
                skip_atom = false;
                let prev_text_wrap_mode = self.text_wrap_mode;
                if !is_end_edge {
                    self.text_wrap_mode = style.text_wrap_mode;
                }
                let can_wrap = prev_text_wrap_mode == TextWrapMode::Wrap;
                let is_opportunity = layout_data.soft_wrap_before(
                    slice.text_byte_at(cluster.chars_range().start),
                    cluster.is_soft_wrap_opportunity_before(),
                );
                let breaks = if can_wrap {
                    is_opportunity || style.overflow_wrap == OverflowWrap::Anywhere
                } else {
                    is_opportunity
                        && layout_data.wraps_after_closing(
                            item_idx,
                            slice.shaped_clusters_range().start + i as u32,
                        )
                };
                if breaks {
                    self.soft_break(i != empty_at);
                }
                // `Whitespace::Newline` are forced breaks. Note newlines have no advance.
                if whitespace == Whitespace::Newline {
                    // Newlines hang, so whitespace before them keeps hanging.
                    self.hard_break();
                    empty_at = i + 1;
                    skip_atom = true;
                    continue;
                }
                if SPACED {
                    let is_unspaced = slice
                        .characters_in(cluster.chars_range())
                        .first()
                        .is_some_and(|character| character.flags.is_unspaced());
                    gap = run.spacing.gaps(whitespace, is_unspaced).after;
                }
            } else if skip_atom {
                // The next line starts after the whole newline atom.
                empty_at = i + 1;
                continue;
            }

            if !is_end_edge {
                self.hyphen_advance = match run.hyphen {
                    Some((_, advance))
                        if slice
                            .characters_in(cluster.chars_range())
                            .iter()
                            .any(|character| character.flags.is_soft_hyphen()) =>
                    {
                        advance
                    }
                    _ => 0.0,
                };
            }
            let global = self.cluster_base.saturating_add(i);
            let remainder = self.item_remainder_at(global);
            let mut advance = cluster.advance - self.line_growth_at(global);
            let mut min_advance = None;
            if whitespace == Whitespace::Tab {
                min_advance = Some(tab_advance(
                    style.tab_size,
                    run,
                    self.running_min_width + self.snap_extra,
                ));
                advance = tab_advance(style.tab_size, run, self.running_max_width);
            } else if SPACED {
                let owns_gap = if is_rtl {
                    is_atom_start
                } else {
                    clusters
                        .get(i + 1)
                        .is_none_or(|next| next.is_grapheme_start())
                };
                if owns_gap {
                    advance += gap;
                }
            }
            let raw_advance = min_advance.unwrap_or(advance - remainder.unwrap_or(0.0));
            let collapsible = is_collapsible_space(whitespace, style)
                && (cluster.char_len() == 1
                    || slice
                        .characters_in(cluster.chars_range())
                        .iter()
                        .all(|character| {
                            is_collapsible_space(
                                character.whitespace,
                                &styles[usize::from(character.style_index)],
                            )
                        }));
            let end_mark = whitespace == Whitespace::None
                && advance == 0.
                && layout_data.is_inline_end_mark(slice.characters_in(cluster.chars_range()));
            // A cluster hangs if all of its characters hang. Its first character is checked via the
            // cached flags so the common case never touches `characters`.
            let hangs = can_hang
                && whitespace_hangs(whitespace, style)
                && (cluster.char_len() == 1
                    || slice
                        .characters_in(cluster.chars_range())
                        .iter()
                        .all(|character| {
                            whitespace_hangs(
                                character.whitespace,
                                &styles[character.style_index as usize],
                            )
                        }));
            self.measure_preserved_before_inline_end(
                run.inline_edge,
                raw_advance,
                can_hang,
                hangs && preserved_space_hangs(whitespace, style),
                collapsible || end_mark,
            );
            self.running_min_width += raw_advance;
            self.running_max_width += advance;
            self.inline_end_space_min
                .add(raw_advance, collapsible, run.inline_edge, end_mark);
            self.inline_end_space_max
                .add(advance, collapsible, run.inline_edge, end_mark);
            if hangs {
                self.running_hanging_whitespace += advance;
                self.running_hanging_min += raw_advance;
                self.hangs_conditionally =
                    style.white_space_collapse == WhiteSpaceCollapse::Preserve;
            } else {
                self.running_hanging_whitespace = 0.0;
                self.running_hanging_min = 0.0;
            }
            if remainder.is_some() {
                self.close_part();
            }
        }
        self.line_has_content = empty_at != clusters.len();
    }

    fn measure_preserved_before_inline_end(
        &mut self,
        edge: Option<crate::InlineEdge>,
        advance: f32,
        can_hang: bool,
        preserved: bool,
        transparent: bool,
    ) {
        if !can_hang {
            self.preserved_inline_end_min = InlineEndSpace::default();
            return;
        }
        match edge {
            Some(edge) if !edge.is_start => {
                let spaces = self.preserved_inline_end_min.spaces;
                if advance != 0. && spaces != 0. {
                    let end = self.running_min_width;
                    self.preserved_inline_end_min.before_edge +=
                        self.min_line_width_at(end) - self.min_line_width_at(end - spaces);
                    self.preserved_inline_end_min.spaces = 0.;
                }
            }
            None if preserved => self.preserved_inline_end_min.spaces += advance,
            None if transparent => {}
            _ => self.preserved_inline_end_min = InlineEndSpace::default(),
        }
    }

    fn measure_inline_box(
        &mut self,
        inline_box: &InlineBox,
        previous_mode: TextWrapMode,
        followed_by_inline_content: bool,
    ) {
        let wraps = self.text_wrap_mode == TextWrapMode::Wrap;
        if wraps || previous_mode == TextWrapMode::Wrap {
            self.soft_break(self.line_has_content);
        }
        self.hyphen_advance = 0.0;
        // Inline boxes don't hang.
        self.inline_end_space_min = InlineEndSpace::default();
        self.inline_end_space_max = InlineEndSpace::default();
        self.preserved_inline_end_min = InlineEndSpace::default();
        self.running_hanging_whitespace = 0.0;
        self.running_hanging_min = 0.0;
        self.running_min_width += inline_box.width;
        self.part_start = self.running_min_width;
        self.running_max_width += inline_box.width;
        self.line_has_content = true;
        if wraps && followed_by_inline_content {
            self.soft_break(true);
            // Nothing has been placed on the new line yet.
            self.line_has_content = false;
        }
    }
}
