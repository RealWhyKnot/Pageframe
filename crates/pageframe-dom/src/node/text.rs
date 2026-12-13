use keyboard_types::{Key, Modifiers, NamedKey};
use num_traits::ToPrimitive;
use pageframe_traits::{
    events::{PageframeImeEvent, PageframeKeyEvent},
    node_id::NodeId,
    shell::ShellProvider,
};
use parley::{ContentWidths, FontContext, LayoutContext, PlainEditorDriver};
use std::ops::Range;
use style::properties::ComputedValues;
use style::servo_arc::Arc as ServoArc;

use crate::util::ACTION_MOD;

const PASSWORD_MASK: char = '\u{2022}';

#[derive(Debug, Clone, Copy, Default, PartialEq)]
/// Parley Brush type for Pageframe which contains the Pageframe node id
pub struct TextBrush {
    /// The node id for the span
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
}

impl TextLayoutRare {
    #[inline]
    fn is_empty(&self) -> bool {
        self.span_hoisted.is_empty() && self.line_budget.is_none() && self.bidi_controls.is_empty()
    }
}

#[derive(Clone, Default)]
pub struct TextLayout {
    pub text: String,
    pub content_widths: Option<ContentWidths>,
    pub layout: parley::layout::Layout<TextBrush>,
    /// Block-axis offset (in CSS px) of the line boxes from the top of the container's content
    /// box, as applied by `align-content`.
    pub block_offset: f32,
    /// The out-of-flow positions for which some inline span with an inline box below it is a
    /// containing block (as `SPAN_*_CB` flags). The inline root claims those boxes in its place.
    /// Set by each `RunMode::PerformLayout` run of inline layout.
    pub span_cb_flags: stylo_taffy::StyleFlags,
    pub last_baseline: Option<f32>,
    /// Offset (in physical CSS px) of the unrounded content box origin from the rounded one in
    /// `final_layout`. Paint draws text from the unrounded origin so that it keeps its sub-pixel
    /// position while box edges stay snapped. Set by the `writing-mode` layout pass; zero otherwise.
    pub content_box_subpixel_offset: taffy::Point<f32>,
    pub percent_basis: f32,
    pub has_percent_edges: bool,
    pub has_clone_spans: bool,
    pub has_committed_lines: bool,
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
        *self
            .content_widths
            .get_or_insert_with(|| self.layout.calculate_content_widths())
    }
}

impl std::fmt::Debug for TextLayout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TextLayout")
    }
}

// TODO: support keypress events
pub enum GeneratedTextInputEvent {
    Input,
    Select,
    PreEditChange,
    Submit,
}

pub struct TextInputData {
    /// A parley `TextEditor` instance
    pub editor: Box<parley::PlainEditor<TextBrush>>,
    /// Whether the input is a singleline or multiline input
    pub is_multiline: bool,
    /// The scroll offset of the text content within the input, in CSS (unscaled) pixels.
    ///
    /// For single-line inputs this is a horizontal offset; for multi-line inputs it is a
    /// vertical offset. It is kept up to date so that the caret remains visible within the
    /// input's content box.
    pub scroll_offset: f32,
    /// Offset (in physical CSS px) of the unrounded content box origin from the rounded one in
    /// `final_layout`. Paint draws text from the unrounded origin so that it keeps its sub-pixel
    /// position while box edges stay snapped. Set by the `writing-mode` layout pass; zero otherwise.
    pub content_box_subpixel_offset: taffy::Point<f32>,
    pub password: Option<String>,
    pub placeholder: Option<Placeholder>,
}

pub struct Placeholder {
    pub editor: Box<parley::PlainEditor<TextBrush>>,
    pub style: ServoArc<ComputedValues>,
}

// FIXME: Implement Clone for PlainEditor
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
                text.clone_into(password);
                self.editor.set_text(&password_mask(text));
                self.editor.driver(font_ctx, layout_ctx).refresh_layout();
            }
            return;
        }
        if self.editor.text() != text {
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

    /// Recompute [`Self::scroll_offset`] so that the caret stays visible within the input's
    /// content box.
    ///
    /// `content_box_width` and `content_box_height` are the dimensions of the input's content
    /// box in CSS (unscaled) pixels.
    pub fn clamp_scroll_offset(&mut self, content_box_width: f32, content_box_height: f32) {
        let Some(layout) = self.editor.try_layout() else {
            return;
        };
        // Parley lays out at the editor's scale, so its geometry is in scaled (device) pixels.
        // We convert into CSS (unscaled) pixels to match `scroll_offset` and the content box.
        let scale = layout.scale();

        // The caret geometry relative to the start of the text content.
        let Some(caret) = self.editor.cursor_geometry(1.5) else {
            return;
        };

        // Caret bounds and content/viewport extents along the scrolling axis (CSS pixels).
        let to_css = |coord: f64| coord.to_f32().unwrap_or(0.0) / scale;
        let (caret_start, caret_end, content, viewport) = if self.is_multiline {
            (
                to_css(caret.y0),
                to_css(caret.y1),
                layout.height() / scale,
                content_box_height,
            )
        } else {
            (
                to_css(caret.x0),
                to_css(caret.x1),
                layout.full_width() / scale,
                content_box_width,
            )
        };

        let mut offset = self.scroll_offset;

        // Scroll so that both edges of the caret are within the visible region.
        if caret_end > offset + viewport {
            offset = caret_end - viewport;
        }
        if caret_start < offset {
            offset = caret_start;
        }

        // Never scroll past the content, and never scroll into negative space. The content
        // extent includes the caret so that a caret at the very end remains fully visible
        // (its rendered width extends slightly past the text).
        let max_offset = (content.max(caret_end) - viewport).max(0.0);
        self.scroll_offset = offset.clamp(0.0, max_offset);
    }

    /// The maximum valid value of [`Self::scroll_offset`] (in CSS pixels) given the input's
    /// content box, i.e. the extent by which the text content overflows the content box along
    /// the input's scroll axis.
    ///
    /// `content_box_width` and `content_box_height` are the dimensions of the input's content
    /// box in CSS (unscaled) pixels.
    #[must_use]
    pub fn max_scroll_offset(&self, content_box_width: f32, content_box_height: f32) -> f32 {
        let Some(layout) = self.editor.try_layout() else {
            return 0.0;
        };
        let scale = layout.scale();
        let (content, viewport) = if self.is_multiline {
            (layout.height() / scale, content_box_height)
        } else {
            (layout.full_width() / scale, content_box_width)
        };
        (content - viewport).max(0.0)
    }

    /// Scroll the input's text content by `delta` CSS pixels along its scroll axis (horizontal
    /// for single-line inputs, vertical for multi-line inputs), clamping to the scrollable
    /// range.
    ///
    /// Returns the portion of `delta` that could not be consumed (because the input was already
    /// scrolled to its limit), so the caller can bubble it up to an ancestor scroller.
    pub fn scroll_by(
        &mut self,
        delta: f32,
        content_box_width: f32,
        content_box_height: f32,
    ) -> f32 {
        let max_offset = self.max_scroll_offset(content_box_width, content_box_height);
        if max_offset <= 0.0 {
            return delta;
        }

        // Match the sign convention used for block scrolling: a positive delta decreases the
        // scroll offset.
        let new_offset = (self.scroll_offset - delta).clamp(0.0, max_offset);
        let consumed = self.scroll_offset - new_offset;
        self.scroll_offset = new_offset;
        delta - consumed
    }

    pub(crate) fn apply_keypress_event(
        &mut self,
        font_ctx: &mut FontContext,
        layout_ctx: &mut LayoutContext<TextBrush>,
        shell_provider: &dyn ShellProvider,
        event: PageframeKeyEvent,
        read_only: bool,
    ) -> Option<GeneratedTextInputEvent> {
        // Do nothing if it is a keyup event
        if !event.state.is_pressed() {
            return None;
        }

        let mods = event.modifiers;
        let shift = mods.contains(Modifiers::SHIFT);
        let action_mod = mods.contains(ACTION_MOD);

        let is_multiline = self.is_multiline;
        let editor = &mut self.editor;
        let password = &mut self.password;
        let mut driver = editor.driver(font_ctx, layout_ctx);
        match event.key {
            Key::Character(ch)
                if action_mod && matches!(ch.to_ascii_lowercase().as_str(), "c" | "x" | "v") =>
            {
                if read_only && !ch.eq_ignore_ascii_case("c") {
                    return None;
                }
                return apply_clipboard_shortcut(
                    &mut driver,
                    shell_provider,
                    &ch,
                    password.is_some(),
                );
            }
            Key::Character(ch) if action_mod && matches!(ch.to_lowercase().as_str(), "a") => {
                if shift {
                    driver.collapse_selection();
                } else {
                    driver.select_all();
                }
                return Some(GeneratedTextInputEvent::Select);
            }
            Key::Named(
                key @ (NamedKey::ArrowLeft
                | NamedKey::ArrowRight
                | NamedKey::ArrowUp
                | NamedKey::ArrowDown
                | NamedKey::Home
                | NamedKey::End),
            ) => {
                apply_navigation_key(&mut driver, key, mods, password.is_some());
                return Some(GeneratedTextInputEvent::Select);
            }
            Key::Named(NamedKey::Enter) if read_only && !is_multiline => {
                return Some(GeneratedTextInputEvent::Submit);
            }
            _ if read_only => return None,
            Key::Named(NamedKey::Delete) => {
                if action_mod && password.is_some() {
                    if driver.editor.raw_selection().is_collapsed() {
                        driver.select_to_text_end();
                    }
                    driver.delete_selection();
                } else if action_mod {
                    driver.delete_word();
                } else {
                    driver.delete();
                }
                return Some(GeneratedTextInputEvent::Input);
            }

            // On macOS this is handled by the apple standard keybindings
            #[cfg(not(target_os = "macos"))]
            Key::Named(NamedKey::Backspace) => {
                if action_mod && password.is_some() {
                    if driver.editor.raw_selection().is_collapsed() {
                        driver.select_to_text_start();
                    }
                    driver.delete_selection();
                } else if action_mod {
                    driver.backdelete_word();
                } else {
                    driver.backdelete();
                }
                return Some(GeneratedTextInputEvent::Input);
            }

            Key::Character(ch) if ch == "\n" => {
                if is_multiline {
                    insert_text(&mut driver, password, "\n");
                    return Some(GeneratedTextInputEvent::Input);
                }
                return Some(GeneratedTextInputEvent::Submit);
            }
            Key::Named(NamedKey::Enter) => {
                if is_multiline {
                    insert_text(&mut driver, password, "\n");
                    return Some(GeneratedTextInputEvent::Input);
                }
                return Some(GeneratedTextInputEvent::Submit);
            }
            Key::Character(text)
                if !mods.contains(Modifiers::CONTROL) && !mods.contains(Modifiers::META) =>
            {
                insert_text(&mut driver, password, &text);
                return Some(GeneratedTextInputEvent::Input);
            }
            _ => {}
        }

        None
    }

    pub(crate) fn apply_apple_standard_keybinding(
        &mut self,
        font_ctx: &mut FontContext,
        layout_ctx: &mut LayoutContext<TextBrush>,
        shell_provider: &dyn ShellProvider,
        command: &str,
        read_only: bool,
    ) -> Option<GeneratedTextInputEvent> {
        let editor = &mut self.editor;
        let password = &mut self.password;
        let mut driver = editor.driver(font_ctx, layout_ctx);
        let is_multiline = self.is_multiline;

        if read_only && (command != "insertNewline:" || is_multiline) {
            return apply_apple_motion_command(&mut driver, password.is_some(), command);
        }
        apply_apple_edit_command(&mut driver, password, shell_provider, is_multiline, command)
            .or_else(|| apply_apple_motion_command(&mut driver, password.is_some(), command))
    }

    pub(crate) fn apply_ime_event(
        &mut self,
        font_ctx: &mut FontContext,
        layout_ctx: &mut LayoutContext<TextBrush>,
        event: PageframeImeEvent,
    ) -> Option<GeneratedTextInputEvent> {
        let editor = &mut self.editor;
        let password = &mut self.password;
        let mut driver = editor.driver(font_ctx, layout_ctx);

        match event {
            PageframeImeEvent::Enabled => {
                // Do nothing
                None
            }
            PageframeImeEvent::Disabled => {
                driver.clear_compose();
                Some(GeneratedTextInputEvent::PreEditChange)
            }
            PageframeImeEvent::Commit(text) => {
                driver.clear_compose();
                insert_text(&mut driver, password, &text);
                Some(GeneratedTextInputEvent::Input)
            }
            PageframeImeEvent::Preedit(text, cursor) => {
                if text.is_empty() || password.is_some() {
                    driver.clear_compose();
                } else {
                    driver.set_compose(&text, cursor);
                }
                Some(GeneratedTextInputEvent::PreEditChange)
            }
            PageframeImeEvent::DeleteSurrounding {
                before_bytes,
                after_bytes,
            } => {
                let _ = before_bytes;
                let _ = after_bytes;
                // TODO
                None
            }
        }
    }
}

fn apply_clipboard_shortcut(
    driver: &mut PlainEditorDriver<'_, TextBrush>,
    shell_provider: &dyn ShellProvider,
    key: &str,
    is_password: bool,
) -> Option<GeneratedTextInputEvent> {
    match key.to_lowercase().as_str() {
        "c" | "x" if is_password => return None,
        "c" => {
            if let Some(text) = driver.editor.selected_text() {
                let _ = shell_provider.set_clipboard_text(text.to_owned());
            }
            return None;
        }
        "x" => {
            if let Some(text) = driver.editor.selected_text() {
                let _ = shell_provider.set_clipboard_text(text.to_owned());
                driver.delete_selection();
            }
        }
        "v" => {
            let _ = shell_provider.request_clipboard_text();
            return None;
        }
        _ => unreachable!(),
    }

    Some(GeneratedTextInputEvent::Input)
}

fn apply_navigation_key(
    driver: &mut PlainEditorDriver<'_, TextBrush>,
    key: NamedKey,
    mods: Modifiers,
    is_password: bool,
) {
    let shift = mods.contains(Modifiers::SHIFT);
    let action_mod = mods.contains(ACTION_MOD);
    match key {
        NamedKey::ArrowLeft => {
            if action_mod && is_password {
                if shift {
                    driver.select_to_text_start();
                } else {
                    driver.move_to_text_start();
                }
            } else if action_mod {
                if shift {
                    driver.select_word_left();
                } else {
                    driver.move_word_left();
                }
            } else if shift {
                driver.select_left();
            } else {
                driver.move_left();
            }
        }
        NamedKey::ArrowRight => {
            if action_mod && is_password {
                if shift {
                    driver.select_to_text_end();
                } else {
                    driver.move_to_text_end();
                }
            } else if action_mod {
                if shift {
                    driver.select_word_right();
                } else {
                    driver.move_word_right();
                }
            } else if shift {
                driver.select_right();
            } else {
                driver.move_right();
            }
        }
        NamedKey::ArrowUp => {
            if shift {
                driver.select_up();
            } else {
                driver.move_up();
            }
        }
        NamedKey::ArrowDown => {
            if shift {
                driver.select_down();
            } else {
                driver.move_down();
            }
        }
        NamedKey::Home => {
            if action_mod {
                if shift {
                    driver.select_to_text_start();
                } else {
                    driver.move_to_text_start();
                }
            } else if shift {
                driver.select_to_line_start();
            } else {
                driver.move_to_line_start();
            }
        }
        NamedKey::End => {
            if action_mod {
                if shift {
                    driver.select_to_text_end();
                } else {
                    driver.move_to_text_end();
                }
            } else if shift {
                driver.select_to_line_end();
            } else {
                driver.move_to_line_end();
            }
        }
        _ => {}
    }
}

fn apply_apple_edit_command(
    driver: &mut PlainEditorDriver<'_, TextBrush>,
    password: &mut Option<String>,
    shell_provider: &dyn ShellProvider,
    is_multiline: bool,
    command: &str,
) -> Option<GeneratedTextInputEvent> {
    match command {
        // Inserting Content
        "insertDoubleQuoteIgnoringSubstitution:" => {
            insert_text(driver, password, "\"");
            Some(GeneratedTextInputEvent::Input)
        }
        "insertLineBreak:" | "insertNewlineIgnoringFieldEditor:" | "insertParagraphSeparator:" => {
            insert_text(driver, password, "\n");
            Some(GeneratedTextInputEvent::Input)
        }
        "insertNewline:" => {
            if is_multiline {
                insert_text(driver, password, "\n");
                return Some(GeneratedTextInputEvent::Input);
            }
            Some(GeneratedTextInputEvent::Submit)
        }
        "insertSingleQuoteIgnoringSubstitution:" => {
            insert_text(driver, password, "'");
            Some(GeneratedTextInputEvent::Input)
        }
        // Deleting Content
        // TODO: handle deleteBackwardByDecomposingPreviousCharacter separately
        "deleteBackward:" | "deleteBackwardByDecomposingPreviousCharacter:" => {
            driver.backdelete();
            Some(GeneratedTextInputEvent::Input)
        }
        "deleteForward:" => {
            driver.delete();
            Some(GeneratedTextInputEvent::Input)
        }
        "deleteToBeginningOfLine:" => {
            if driver.editor.raw_selection().is_collapsed() {
                driver.select_to_line_start();
            }
            driver.delete_selection();
            Some(GeneratedTextInputEvent::Input)
        }
        "deleteToEndOfLine:" => {
            if driver.editor.raw_selection().is_collapsed() {
                driver.select_to_line_end();
            }
            driver.delete_selection();
            Some(GeneratedTextInputEvent::Input)
        }
        "deleteToBeginningOfParagraph:" => {
            if driver.editor.raw_selection().is_collapsed() {
                driver.select_to_hard_line_start();
            }
            driver.delete_selection();
            Some(GeneratedTextInputEvent::Input)
        }
        "deleteToEndOfParagraph:" => {
            if driver.editor.raw_selection().is_collapsed() {
                driver.select_to_hard_line_end();
            }
            driver.delete_selection();
            Some(GeneratedTextInputEvent::Input)
        }
        "deleteWordBackward:" => {
            if password.is_some() {
                if driver.editor.raw_selection().is_collapsed() {
                    driver.select_to_text_start();
                }
                driver.delete_selection();
            } else {
                driver.backdelete_word();
            }
            Some(GeneratedTextInputEvent::Input)
        }
        "deleteWordForward:" => {
            if password.is_some() {
                if driver.editor.raw_selection().is_collapsed() {
                    driver.select_to_text_end();
                }
                driver.delete_selection();
            } else {
                driver.delete_word();
            }
            Some(GeneratedTextInputEvent::Input)
        }
        "yank:" if password.is_none() => {
            let text = driver.editor.selected_text()?;
            let _ = shell_provider.set_clipboard_text(text.to_owned());
            driver.delete_selection();
            Some(GeneratedTextInputEvent::Input)
        }
        // Other NSStandardKeyBindingResponding commands (including `insertTab:`,
        // ignored for now seeing as parley has poor support for laying out tabs)
        // fall through to motion commands or no-op.
        _ => None,
    }
}

fn apply_apple_motion_command(
    driver: &mut PlainEditorDriver<'_, TextBrush>,
    is_password: bool,
    command: &str,
) -> Option<GeneratedTextInputEvent> {
    match command {
        // Moving the Insertion Pointer
        "moveBackward:" | "moveLeft:" => driver.move_left(),
        "moveDown:" => driver.move_down(),
        "moveForward:" | "moveRight:" => driver.move_right(),
        "moveUp:" => driver.move_up(),
        // Modifying the Selection
        "moveBackwardAndModifySelection:" | "moveLeftAndModifySelection:" => driver.select_left(),
        "moveDownAndModifySelection:" => driver.select_down(),
        "moveForwardAndModifySelection:" | "moveRightAndModifySelection:" => driver.select_right(),
        "moveUpAndModifySelection:" => driver.select_up(),
        // Changing the Selection
        "selectAll:" => driver.select_all(),
        "selectLine:" => {
            driver.move_to_line_start();
            driver.select_to_line_end();
        }
        "selectParagraph:" => {
            driver.move_to_hard_line_start();
            driver.select_to_hard_line_end();
        }
        // Moving the Selection in Documents
        "moveToBeginningOfDocument:" | "moveToLeftEndOfLine:" => driver.move_to_text_start(),
        "moveToBeginningOfDocumentAndModifySelection:" => driver.select_to_text_start(),
        "moveToEndOfDocument:" | "moveToEndOfDocumentAndModifySelection:" => {
            driver.move_to_text_end();
        }
        // Moving the Selection in Paragraphs
        "moveToBeginningOfParagraph:" => driver.move_to_hard_line_start(),
        "moveToBeginningOfParagraphAndModifySelection:" => driver.select_to_hard_line_start(),
        "moveToEndOfParagraph:" => driver.move_to_hard_line_end(),
        "moveToEndOfParagraphAndModifySelection:" => driver.select_to_hard_line_end(),
        // Moving the Selection in Lines of Text
        "moveToBeginningOfLine:" => driver.move_to_line_start(),
        "moveToBeginningOfLineAndModifySelection:" | "moveToLeftEndOfLineAndModifySelection:" => {
            driver.select_to_line_start();
        }
        "moveToEndOfLine:" | "moveToRightEndOfLine:" => driver.move_to_line_end(),
        "moveToEndOfLineAndModifySelection:" | "moveToRightEndOfLineAndModifySelection:" => {
            driver.select_to_line_end();
        }
        // Moving the Selection by Word Boundaries
        "moveWordBackward:" | "moveWordLeft:" => {
            if is_password {
                driver.move_to_text_start();
            } else {
                driver.move_word_left();
            }
        }
        "moveWordBackwardAndModifySelection:" | "moveWordLeftAndModifySelection:" => {
            if is_password {
                driver.select_to_text_start();
            } else {
                driver.select_word_left();
            }
        }
        "moveWordForward:" | "moveWordRight:" => {
            if is_password {
                driver.move_to_text_end();
            } else {
                driver.move_word_right();
            }
        }
        "moveWordForwardAndModifySelection:" | "moveWordRightAndModifySelection:" => {
            if is_password {
                driver.select_to_text_end();
            } else {
                driver.select_word_right();
            }
        }
        _ => return None,
    }
    Some(GeneratedTextInputEvent::Select)
}

fn insert_text(
    driver: &mut PlainEditorDriver<'_, TextBrush>,
    password: &mut Option<String>,
    text: &str,
) {
    let Some(password) = password else {
        driver.insert_or_replace_selection(text);
        return;
    };
    let shown = driver.editor.raw_text();
    let selection = driver.editor.raw_selection().text_range();
    let start = shown[..selection.start].chars().count();
    let end = shown[..selection.end].chars().count();
    replace_chars(password, start..end, text);
    driver.insert_or_replace_selection(&password_mask(text));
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
                );
                input.apply_ime_event(
                    &mut font_ctx,
                    &mut layout_ctx,
                    PageframeImeEvent::Commit(committed.into()),
                );
                assert_eq!(input.editor.text(), committed);
                input.apply_ime_event(&mut font_ctx, &mut layout_ctx, PageframeImeEvent::Disabled);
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
        );
        assert_eq!(input.editor.text(), "text");
    }
}
