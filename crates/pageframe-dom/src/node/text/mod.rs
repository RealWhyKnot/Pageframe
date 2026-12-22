mod edit;
mod kept_lines;
pub(crate) use kept_lines::{BrokenLines, LineBreakInputs, LineBreakRequest};
use num_traits::ToPrimitive;
use pageframe_traits::node_id::NodeId;
use parley::{ContentWidths, FontContext, LayoutContext};
use std::ops::Range;
use style::properties::ComputedValues;
use style::servo_arc::Arc as ServoArc;

const CARET_WIDTH: f64 = 1.0;
const PASSWORD_MASK: char = '\u{2022}';

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TextBrush {
    pub id: NodeId,
}

impl TextBrush {
    pub(crate) fn from_id(id: NodeId) -> Self {
        Self { id }
    }
}

#[derive(Clone, Default)]
struct TextLayoutRare {
    span_hoisted: Vec<taffy::NodeId>,
    line_budget: Option<LineBudget>,
    bidi_controls: Vec<usize>,
    #[cfg(feature = "floats")]
    clear_breaks: Vec<ClearBreak>,
}

#[cfg(feature = "floats")]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClearBreak {
    pub ordinal: usize,
    pub clear: taffy::Clear,
}

impl TextLayoutRare {
    #[inline]
    fn is_empty(&self) -> bool {
        #[cfg(feature = "floats")]
        let clears_floats = !self.clear_breaks.is_empty();
        #[cfg(not(feature = "floats"))]
        let clears_floats = false;
        self.span_hoisted.is_empty()
            && self.line_budget.is_none()
            && self.bidi_controls.is_empty()
            && !clears_floats
    }
}

#[derive(Clone, Default)]
pub struct TextLayout {
    pub text: String,
    pub content_widths: Option<ContentWidths>,
    pub layout: parley::layout::Layout<TextBrush>,
    pub block_offset: f32,
    pub span_cb_flags: stylo_taffy::StyleFlags,
    pub last_baseline: Option<f32>,
    pub content_box_subpixel_offset: taffy::Point<f32>,
    pub percent_basis: f32,
    pub has_percent_edges: bool,
    pub has_clone_spans: bool,
    pub has_committed_lines: bool,
    kept_lines: Option<Box<kept_lines::KeptLines>>,
    rare: Option<Box<TextLayoutRare>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineBudget {
    pub container: NodeId,
    pub lines: usize,
}

impl TextLayout {
    #[must_use]
    pub fn new() -> Self {
        TextLayout::default()
    }

    #[inline]
    fn prune_rare_if_empty(&mut self) {
        if self.rare.as_deref().is_some_and(TextLayoutRare::is_empty) {
            self.rare = None;
        }
    }

    #[must_use]
    #[inline]
    pub fn span_hoisted(&self) -> &[taffy::NodeId] {
        self.rare
            .as_deref()
            .map_or(&[], |rare| rare.span_hoisted.as_slice())
    }

    #[inline]
    pub fn set_span_hoisted(&mut self, hoisted: Vec<taffy::NodeId>) {
        if hoisted.is_empty() {
            if let Some(rare) = self.rare.as_deref_mut() {
                rare.span_hoisted.clear();
            }
            self.prune_rare_if_empty();
            return;
        }
        self.rare.get_or_insert_default().span_hoisted = hoisted;
    }

    #[must_use]
    #[inline]
    pub fn line_budget(&self) -> Option<LineBudget> {
        self.rare.as_deref().and_then(|rare| rare.line_budget)
    }

    #[inline]
    pub fn set_line_budget(&mut self, budget: Option<LineBudget>) {
        if budget.is_none() {
            if let Some(rare) = self.rare.as_deref_mut() {
                rare.line_budget = None;
            }
            self.prune_rare_if_empty();
            return;
        }
        self.rare.get_or_insert_default().line_budget = budget;
    }

    #[must_use]
    #[inline]
    pub fn bidi_controls(&self) -> &[usize] {
        self.rare
            .as_deref()
            .map_or(&[], |rare| rare.bidi_controls.as_slice())
    }

    #[inline]
    pub fn set_bidi_controls(&mut self, controls: &[usize]) {
        if controls.is_empty() {
            if let Some(rare) = self.rare.as_deref_mut() {
                rare.bidi_controls.clear();
            }
            self.prune_rare_if_empty();
            return;
        }
        let stored = &mut self.rare.get_or_insert_default().bidi_controls;
        stored.clear();
        stored.extend_from_slice(controls);
    }

    #[cfg(feature = "floats")]
    #[must_use]
    #[inline]
    pub fn clear_breaks(&self) -> &[ClearBreak] {
        self.rare
            .as_deref()
            .map_or(&[], |rare| rare.clear_breaks.as_slice())
    }

    #[cfg(feature = "floats")]
    #[inline]
    pub fn set_clear_breaks(&mut self, breaks: Vec<ClearBreak>) {
        if !breaks.is_empty() {
            self.rare.get_or_insert_default().clear_breaks = breaks;
        } else if let Some(rare) = self.rare.as_deref_mut() {
            rare.clear_breaks.clear();
            self.prune_rare_if_empty();
        }
    }

    #[must_use]
    pub fn is_generated_char(&self, offset: usize, ch: char) -> bool {
        if crate::util::is_bidi_control(ch) {
            self.bidi_controls().binary_search(&offset).is_ok()
        } else {
            crate::util::is_inline_spacer(ch)
        }
    }

    pub fn has_text(&self) -> bool {
        let injected: usize = self
            .bidi_controls()
            .iter()
            .filter_map(|&offset| self.text.get(offset..)?.chars().next())
            .map(char::len_utf8)
            .sum();
        self.text.len() > injected
    }

    pub fn content_widths(&mut self) -> ContentWidths {
        let (indent, _) = self.layout.text_indent();
        let keeps = indent == 0.0 && self.layout.inline_boxes().len() == 0;
        if keeps && let Some(widths) = self.content_widths {
            return widths;
        }
        let widths = self.layout.calculate_content_widths();
        self.content_widths = keeps.then_some(widths);
        widths
    }
}

impl std::fmt::Debug for TextLayout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TextLayout")
    }
}

pub enum GeneratedTextInputEvent {
    Input,
    Select,
    PreEditChange,
    Submit,
}

pub struct TextInputData {
    pub editor: Box<parley::PlainEditor<TextBrush>>,
    pub is_multiline: bool,
    pub scroll_offset: f32,
    pub content_box_subpixel_offset: taffy::Point<f32>,
    pub password: Option<String>,
    pub placeholder: Option<Placeholder>,
    pub(crate) before_edit: Option<String>,
}

pub struct Placeholder {
    pub editor: Box<parley::PlainEditor<TextBrush>>,
    pub style: ServoArc<ComputedValues>,
}

impl Clone for TextInputData {
    fn clone(&self) -> Self {
        TextInputData::new(self.is_multiline)
    }
}

impl TextInputData {
    #[must_use]
    pub fn new(is_multiline: bool) -> Self {
        let editor = Box::new(parley::PlainEditor::new(16.0));
        Self {
            editor,
            is_multiline,
            scroll_offset: 0.0,
            content_box_subpixel_offset: taffy::Point::ZERO,
            password: None,
            placeholder: None,
            before_edit: None,
        }
    }

    pub fn set_width(&mut self, width: Option<f32>) {
        self.editor.set_width(width);
        if let Some(placeholder) = &mut self.placeholder {
            placeholder.editor.set_width(width);
        }
    }

    pub fn set_scale(&mut self, scale: f32) {
        self.editor.set_scale(scale);
        if let Some(placeholder) = &mut self.placeholder {
            placeholder.editor.set_scale(scale);
        }
    }

    pub fn refresh_layout(
        &mut self,
        font_ctx: &mut FontContext,
        layout_ctx: &mut LayoutContext<TextBrush>,
    ) {
        self.editor.refresh_layout(font_ctx, layout_ctx);
        if let Some(placeholder) = &mut self.placeholder {
            placeholder.editor.refresh_layout(font_ctx, layout_ctx);
        }
    }

    #[must_use]
    pub fn shown_placeholder(&self) -> Option<&Placeholder> {
        self.placeholder
            .as_ref()
            .filter(|_| self.editor.raw_text().is_empty())
    }

    pub fn set_text(
        &mut self,
        font_ctx: &mut FontContext,
        layout_ctx: &mut LayoutContext<TextBrush>,
        text: &str,
    ) {
        if let Some(password) = &mut self.password {
            if password != text {
                self.scroll_offset = 0.0;
                text.clone_into(password);
                self.editor.set_text(&password_mask(text));
                self.editor.driver(font_ctx, layout_ctx).refresh_layout();
            }
            return;
        }
        if self.editor.text() != text {
            self.scroll_offset = 0.0;
            self.editor.set_text(text);
            self.editor.driver(font_ctx, layout_ctx).refresh_layout();
        }
    }

    #[must_use]
    pub fn value(&self) -> &str {
        match &self.password {
            Some(password) => password,
            None => self.editor.raw_text(),
        }
    }

    pub(crate) fn value_to_remember(&self) -> Option<String> {
        self.before_edit.is_none().then(|| self.value().to_owned())
    }

    pub(crate) fn remember_edit(
        &mut self,
        event: Option<&GeneratedTextInputEvent>,
        before: Option<String>,
    ) {
        if before.is_some()
            && matches!(
                event,
                Some(GeneratedTextInputEvent::Input | GeneratedTextInputEvent::PreEditChange)
            )
        {
            self.before_edit = before;
        }
    }

    pub fn set_password(&mut self, is_password: bool) {
        if is_password == self.password.is_some() {
            return;
        }
        if is_password {
            let password = self.editor.text().to_string();
            self.editor.set_text(&password_mask(&password));
            self.password = Some(password);
        } else if let Some(password) = self.password.take() {
            self.editor.set_text(&password);
        }
    }

    pub(crate) fn sync_password_deletion(&mut self) {
        let Some(password) = &mut self.password else {
            return;
        };
        let shown = self.editor.raw_text();
        let removed = password
            .chars()
            .count()
            .saturating_sub(shown.chars().count());
        if removed == 0 {
            return;
        }
        let cursor = shown[..self.editor.raw_selection().focus().index()]
            .chars()
            .count();
        replace_chars(password, cursor..cursor + removed, "");
    }

    #[must_use]
    pub fn caret_line_span(&self, cursor: &parley::BoundingBox) -> (f64, f64) {
        let fallback = (cursor.y0, cursor.y1);
        let Some(layout) = self.editor.try_layout() else {
            return fallback;
        };
        let centred = !self.is_multiline && self.editor.raw_text().is_empty();
        let middle = f64::midpoint(cursor.y0, cursor.y1);
        layout
            .lines()
            .map(|line| *line.metrics())
            .find(|metrics| {
                f64::from(metrics.block_min_coord) <= middle
                    && middle <= f64::from(metrics.block_max_coord)
            })
            .map_or(fallback, |metrics| {
                let ascent = (metrics.baseline - metrics.content_block_min_coord).round();
                let descent = (metrics.content_block_max_coord - metrics.baseline).round();
                let height = ascent + descent;
                let leading = metrics.block_max_coord - metrics.block_min_coord - height;
                let half = leading / 2.0;
                let top = metrics.block_min_coord + if centred { half } else { half.floor() };
                (f64::from(top), f64::from(top + height))
            })
    }

    pub(crate) fn caret_box(&self) -> Option<kurbo::Rect> {
        let scale = f64::from(self.editor.try_layout()?.scale());
        let cursor = self.editor.cursor_geometry(0.0)?;
        let (top, bottom) = self.caret_line_span(&cursor);
        let text_end = f64::from(self.text_extent(false)?.width).max(CARET_WIDTH);
        let right = (cursor.x0 / scale + CARET_WIDTH).min(text_end);
        Some(kurbo::Rect::new(
            right - CARET_WIDTH,
            top / scale,
            right,
            bottom / scale,
        ))
    }

    pub(crate) fn text_extent(&self, wraps: bool) -> Option<taffy::Size<f32>> {
        let measure = |editor: &parley::PlainEditor<TextBrush>| {
            let layout = editor.try_layout()?;
            let width = if wraps {
                layout.width()
            } else {
                layout.full_width()
            };
            Some(
                taffy::Size {
                    width,
                    height: layout.height(),
                }
                .map(|side| side / layout.scale()),
            )
        };
        let text = measure(&self.editor)?;
        let placeholder = self
            .shown_placeholder()
            .and_then(|placeholder| measure(&placeholder.editor));
        Some(placeholder.map_or(text, |placeholder| taffy::Size {
            width: text.width.max(placeholder.width),
            height: text.height.max(placeholder.height),
        }))
    }

    pub fn clamp_scroll_offset(&mut self, content_box_width: f32) {
        let Some(layout) = self.editor.try_layout() else {
            return;
        };
        let scale = layout.scale();

        let Some(caret) = self.editor.cursor_geometry(1.5) else {
            return;
        };

        let to_css = |coord: f64| coord.to_f32().unwrap_or(0.0) / scale;
        let (caret_start, caret_end) = (to_css(caret.x0), to_css(caret.x1));
        let content = layout.full_width() / scale;
        let viewport = content_box_width;

        let mut offset = self.scroll_offset;

        if caret_end > offset + viewport {
            offset = caret_end - viewport;
        }
        if caret_start < offset {
            offset = caret_start;
        }

        let max_offset = (content.max(caret_end) - viewport).max(0.0);
        self.scroll_offset = offset.clamp(0.0, max_offset);
    }

    #[must_use]
    pub fn max_scroll_offset(&self, content_box_width: f32) -> f32 {
        let Some(layout) = self.editor.try_layout() else {
            return 0.0;
        };
        (layout.full_width() / layout.scale() - content_box_width).max(0.0)
    }

    pub fn scroll_by(&mut self, delta: f32, content_box_width: f32) -> f32 {
        let max_offset = self.max_scroll_offset(content_box_width);
        if max_offset <= 0.0 {
            return delta;
        }

        let new_offset = (self.scroll_offset - delta).clamp(0.0, max_offset);
        let consumed = self.scroll_offset - new_offset;
        self.scroll_offset = new_offset;
        delta - consumed
    }
}

fn password_mask(text: &str) -> String {
    std::iter::repeat_n(PASSWORD_MASK, text.chars().count()).collect()
}

fn replace_chars(text: &mut String, range: Range<usize>, replacement: &str) {
    let byte_index = |text: &str, index: usize| {
        text.char_indices()
            .nth(index)
            .map_or(text.len(), |(byte, _)| byte)
    };
    let start = byte_index(text, range.start);
    let end = byte_index(text, range.end);
    text.replace_range(start..end, replacement);
}

#[cfg(test)]
mod tests {
    use super::*;
    use pageframe_traits::events::PageframeImeEvent;

    #[test]
    fn ime_commit_replaces_preedit() {
        for committed in ["完成", ""] {
            for cursor in [Some((3, 3)), None] {
                let mut input = TextInputData::new(false);
                let mut font_ctx = FontContext::new();
                let mut layout_ctx = LayoutContext::new();
                input.apply_ime_event(
                    &mut font_ctx,
                    &mut layout_ctx,
                    PageframeImeEvent::Preedit("仮".into(), cursor),
                    None,
                );
                input.apply_ime_event(
                    &mut font_ctx,
                    &mut layout_ctx,
                    PageframeImeEvent::Commit(committed.into()),
                    None,
                );
                assert_eq!(input.editor.text(), committed);
                input.apply_ime_event(
                    &mut font_ctx,
                    &mut layout_ctx,
                    PageframeImeEvent::Disabled,
                    None,
                );
                assert_eq!(input.editor.text(), committed);
            }
        }
    }

    #[test]
    fn ime_commit_without_preedit() {
        let mut input = TextInputData::new(false);
        input.apply_ime_event(
            &mut FontContext::new(),
            &mut LayoutContext::new(),
            PageframeImeEvent::Commit("text".into()),
            None,
        );
        assert_eq!(input.editor.text(), "text");
    }
}
