use keyboard_types::Key;
use pageframe_traits::events::DomEventData;

use crate::BaseDocument;
use crate::text_field::CaretPlace;
use crate::util::ACTION_MOD;

pub(super) struct CaretWatch {
    in_single_line: bool,
    in_textarea: Option<CaretPlace>,
}

impl CaretWatch {
    pub(super) fn before(doc: &BaseDocument, data: &DomEventData) -> Self {
        Self {
            in_single_line: may_move_caret(data),
            in_textarea: may_move_textarea_caret(data)
                .then(|| doc.caret_of_focused_textarea())
                .flatten(),
        }
    }

    pub(super) fn follow(self, doc: &mut BaseDocument) {
        if self.in_single_line
            && let Some(focused) = doc.focus_node_id
        {
            doc.follow_caret_of_single_line(focused);
        }
        if let Some(before) = self.in_textarea {
            doc.follow_moved_caret(before);
        }
    }
}

fn may_move_caret(data: &DomEventData) -> bool {
    match data {
        DomEventData::KeyDown(_)
        | DomEventData::AppleStandardKeybinding(_)
        | DomEventData::Ime(_)
        | DomEventData::Click(_) => true,
        DomEventData::PointerDown(event) | DomEventData::PointerMove(event) => {
            !event.buttons.is_empty()
        }
        _ => false,
    }
}

fn may_move_textarea_caret(data: &DomEventData) -> bool {
    match data {
        DomEventData::KeyDown(event) => {
            !(event.modifiers.contains(ACTION_MOD)
                && matches!(&event.key, Key::Character(ch) if ch.eq_ignore_ascii_case("a")))
        }
        DomEventData::AppleStandardKeybinding(command) => command.as_str() != "selectAll:",
        DomEventData::Ime(_) => true,
        DomEventData::PointerMove(event) => !event.buttons.is_empty(),
        _ => false,
    }
}
