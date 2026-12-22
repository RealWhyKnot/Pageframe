use markup5ever::local_name;
use pageframe_traits::events::{DomEvent, PageframeImeEvent};

use crate::BaseDocument;

pub(crate) fn handle_ime_event<F: FnMut(DomEvent)>(
    doc: &mut BaseDocument,
    event: PageframeImeEvent,
    dispatch_event: F,
) {
    if let Some(node_id) = doc.focus_node_id
        && (matches!(event, PageframeImeEvent::Disabled) || !doc.is_inert(node_id))
    {
        let node = &mut doc.nodes[node_id];
        let text_input_data = node
            .data
            .downcast_element_mut()
            .filter(|element| {
                !element.is_disabled()
                    && (!element.has_attr(local_name!("readonly"))
                        || matches!(event, PageframeImeEvent::Disabled))
            })
            .and_then(|el| {
                let max = el.text_maxlength();
                Some((el.text_input_data_mut()?, max))
            });
        if let Some((input_data, maxlength)) = text_input_data {
            let before = input_data.value_to_remember();
            let generated_event = input_data.apply_ime_event(
                &mut doc
                    .font_ctx
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
                &mut doc.layout_ctx,
                event,
                maxlength,
            );
            input_data.remember_edit(generated_event.as_ref(), before);

            if let Some(generated_event) = generated_event {
                doc.apply_generated_text_input_event(node_id, &generated_event, dispatch_event);
            }

            #[cfg(feature = "tracing")]
            tracing::debug!(node_id = ?node_id, "Sent ime event");
        }
    }
}
