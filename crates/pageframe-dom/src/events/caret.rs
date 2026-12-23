use keyboard_types::Key;
use pageframe_traits::events::DomEventData;

use crate::BaseDocument;
use crate::text_field::CaretPlace;
use crate::util::ACTION_MOD;

pub(super) struct CaretWatch {
    in_single_line: bool,
    place: Option<CaretPlace>,
}

impl CaretWatch {
    pub(super) fn before(doc: &BaseDocument, data: &DomEventData) -> Self {
        Self {
            in_single_line: may_move_caret(data),
            place: (takes_caret_along(data) && !steps_number(doc, data))
                .then(|| doc.caret_of_focused_field())
                .flatten(),
        }
    }

    pub(super) fn follow(self, doc: &mut BaseDocument) {
        if self.in_single_line
            && let Some(focused) = doc.focus_node_id
        {
            doc.follow_caret_of_single_line(focused);
        }
        if let Some(before) = self.place {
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
        DomEventData::PointerDown(event) => !event.buttons.is_empty(),
        _ => false,
    }
}

fn steps_number(doc: &BaseDocument, data: &DomEventData) -> bool {
    match data {
        DomEventData::KeyDown(event) => doc
            .focus_node_id
            .is_some_and(|focused| doc.steps_number(focused, event)),
        _ => false,
    }
}

fn takes_caret_along(data: &DomEventData) -> bool {
    match data {
        DomEventData::KeyDown(event) => {
            !(event.modifiers.contains(ACTION_MOD)
                && matches!(&event.key, Key::Character(ch) if ch.eq_ignore_ascii_case("a")))
        }
        DomEventData::AppleStandardKeybinding(command) => command.as_str() != "selectAll:",
        DomEventData::Ime(_) => true,
        _ => false,
    }
}
