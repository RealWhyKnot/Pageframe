use super::{GeneratedTextInputEvent, TextBrush, TextInputData, password_mask, replace_chars};
use crate::util::ACTION_MOD;
use keyboard_types::{Key, Modifiers, NamedKey};
use pageframe_traits::{
    events::{PageframeImeEvent, PageframeKeyEvent},
    shell::ShellProvider,
};
use parley::{FontContext, LayoutContext, PlainEditorDriver};
use std::borrow::Cow;

impl TextInputData {
    pub(crate) fn apply_keypress_event(
        &mut self,
        font_ctx: &mut FontContext,
        layout_ctx: &mut LayoutContext<TextBrush>,
        shell_provider: &dyn ShellProvider,
        event: PageframeKeyEvent,
        read_only: bool,
        maxlength: Option<usize>,
    ) -> Option<GeneratedTextInputEvent> {
        if !event.state.is_pressed() {
            return None;
        }

        let mods = event.modifiers;
        let is_for_the_system = !cfg!(target_os = "macos")
            && mods.intersects(Modifiers::ALT | Modifiers::META)
            && !mods.contains(Modifiers::CONTROL);
        if is_for_the_system {
            return None;
        }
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
                    return insert_text(&mut driver, password, "\n", is_multiline, maxlength);
                }
                return Some(GeneratedTextInputEvent::Submit);
            }
            Key::Named(NamedKey::Enter) => {
                if is_multiline {
                    return insert_text(&mut driver, password, "\n", is_multiline, maxlength);
                }
                return Some(GeneratedTextInputEvent::Submit);
            }
            Key::Character(text)
                if !mods.contains(Modifiers::CONTROL) && !mods.contains(Modifiers::META) =>
            {
                return insert_text(&mut driver, password, &text, is_multiline, maxlength);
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
        maxlength: Option<usize>,
    ) -> Option<GeneratedTextInputEvent> {
        let editor = &mut self.editor;
        let password = &mut self.password;
        let mut driver = editor.driver(font_ctx, layout_ctx);
        let is_multiline = self.is_multiline;

        if read_only && (command != "insertNewline:" || is_multiline) {
            return apply_apple_motion_command(&mut driver, password.is_some(), command);
        }
        apply_apple_edit_command(
            &mut driver,
            password,
            shell_provider,
            is_multiline,
            maxlength,
            command,
        )
        .or_else(|| apply_apple_motion_command(&mut driver, password.is_some(), command))
    }

    pub(crate) fn apply_ime_event(
        &mut self,
        font_ctx: &mut FontContext,
        layout_ctx: &mut LayoutContext<TextBrush>,
        event: PageframeImeEvent,
        maxlength: Option<usize>,
    ) -> Option<GeneratedTextInputEvent> {
        let editor = &mut self.editor;
        let password = &mut self.password;
        let mut driver = editor.driver(font_ctx, layout_ctx);

        match event {
            PageframeImeEvent::Enabled => None,
            PageframeImeEvent::Disabled => {
                driver.clear_compose();
                Some(GeneratedTextInputEvent::PreEditChange)
            }
            PageframeImeEvent::Commit(text) => {
                driver.clear_compose();
                insert_text(&mut driver, password, &text, self.is_multiline, maxlength)
                    .or(Some(GeneratedTextInputEvent::PreEditChange))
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
    maxlength: Option<usize>,
    command: &str,
) -> Option<GeneratedTextInputEvent> {
    match command {
        "insertDoubleQuoteIgnoringSubstitution:" => {
            insert_text(driver, password, "\"", is_multiline, maxlength)
        }
        "insertLineBreak:" | "insertNewlineIgnoringFieldEditor:" | "insertParagraphSeparator:" => {
            insert_text(driver, password, "\n", is_multiline, maxlength)
        }
        "insertNewline:" => {
            if is_multiline {
                return insert_text(driver, password, "\n", is_multiline, maxlength);
            }
            Some(GeneratedTextInputEvent::Submit)
        }
        "insertSingleQuoteIgnoringSubstitution:" => {
            insert_text(driver, password, "'", is_multiline, maxlength)
        }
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
        _ => None,
    }
}

fn apply_apple_motion_command(
    driver: &mut PlainEditorDriver<'_, TextBrush>,
    is_password: bool,
    command: &str,
) -> Option<GeneratedTextInputEvent> {
    match command {
        "moveBackward:" | "moveLeft:" => driver.move_left(),
        "moveDown:" => driver.move_down(),
        "moveForward:" | "moveRight:" => driver.move_right(),
        "moveUp:" => driver.move_up(),
        "moveBackwardAndModifySelection:" | "moveLeftAndModifySelection:" => driver.select_left(),
        "moveDownAndModifySelection:" => driver.select_down(),
        "moveForwardAndModifySelection:" | "moveRightAndModifySelection:" => driver.select_right(),
        "moveUpAndModifySelection:" => driver.select_up(),
        "selectAll:" => driver.select_all(),
        "selectLine:" => {
            driver.move_to_line_start();
            driver.select_to_line_end();
        }
        "selectParagraph:" => {
            driver.move_to_hard_line_start();
            driver.select_to_hard_line_end();
        }
        "moveToBeginningOfDocument:" | "moveToLeftEndOfLine:" => driver.move_to_text_start(),
        "moveToBeginningOfDocumentAndModifySelection:" => driver.select_to_text_start(),
        "moveToEndOfDocument:" | "moveToEndOfDocumentAndModifySelection:" => {
            driver.move_to_text_end();
        }
        "moveToBeginningOfParagraph:" => driver.move_to_hard_line_start(),
        "moveToBeginningOfParagraphAndModifySelection:" => driver.select_to_hard_line_start(),
        "moveToEndOfParagraph:" => driver.move_to_hard_line_end(),
        "moveToEndOfParagraphAndModifySelection:" => driver.select_to_hard_line_end(),
        "moveToBeginningOfLine:" => driver.move_to_line_start(),
        "moveToBeginningOfLineAndModifySelection:" | "moveToLeftEndOfLineAndModifySelection:" => {
            driver.select_to_line_start();
        }
        "moveToEndOfLine:" | "moveToRightEndOfLine:" => driver.move_to_line_end(),
        "moveToEndOfLineAndModifySelection:" | "moveToRightEndOfLineAndModifySelection:" => {
            driver.select_to_line_end();
        }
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
    multiline: bool,
    maxlength: Option<usize>,
) -> Option<GeneratedTextInputEvent> {
    let normalized = if !multiline && text.contains(['\r', '\n']) {
        Cow::Owned(text.replace(['\r', '\n'], ""))
    } else if multiline && text.contains('\r') {
        Cow::Owned(text.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        Cow::Borrowed(text)
    };
    let shown = driver.editor.raw_text();
    let selection = driver.editor.raw_selection().text_range();
    let mut text = normalized.as_ref();
    if let Some(max) = maxlength
        && shown
            .len()
            .saturating_sub(selection.len())
            .saturating_add(text.len())
            > max
    {
        let remaining = if let Some(secret) = password.as_deref() {
            let start = shown[..selection.start].chars().count();
            let end = shown[..selection.end].chars().count();
            secret
                .chars()
                .enumerate()
                .filter(|(index, _)| *index < start || *index >= end)
                .map(|(_, ch)| ch.len_utf16())
                .sum()
        } else {
            shown[..selection.start].encode_utf16().count()
                + shown[selection.end..].encode_utf16().count()
        };
        let mut available = max.saturating_sub(remaining);
        for (index, ch) in text.char_indices() {
            if ch.len_utf16() > available {
                text = &text[..index];
                break;
            }
            available -= ch.len_utf16();
        }
    }
    if text.is_empty() {
        return None;
    }
    if let Some(password) = password {
        let start = shown[..selection.start].chars().count();
        let end = shown[..selection.end].chars().count();
        replace_chars(password, start..end, text);
        driver.insert_or_replace_selection(&password_mask(text));
    } else {
        driver.insert_or_replace_selection(text);
    }
    Some(GeneratedTextInputEvent::Input)
}
