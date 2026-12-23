use std::sync::PoisonError;

use keyboard_types::{Key, Modifiers, NamedKey};
use markup5ever::{LocalName, local_name};
use pageframe_traits::events::{DomEvent, PageframeKeyEvent};
use pageframe_traits::node_id::NodeId;

use crate::BaseDocument;
use crate::events::dispatch_input_and_change;
use crate::form_validation::{allowed_step, is_near_whole, parse_float, step_base};
use crate::node::ElementData;
use crate::range_input::format_input_number;

struct NumberSteps {
    minimum: Option<f64>,
    maximum: Option<f64>,
    step: Option<f64>,
    base: f64,
    decimals: usize,
}

fn decimal_places(text: &str) -> usize {
    if parse_float(text).is_none() {
        return 0;
    }
    let (mantissa, exponent) = text.split_once(['e', 'E']).unwrap_or((text, "0"));
    let fraction = mantissa.split_once('.').map_or(0, |(_, part)| part.len());
    let shift = exponent.parse::<isize>().unwrap_or(0);
    fraction
        .saturating_add_signed(shift.saturating_neg())
        .min(324)
}

impl NumberSteps {
    fn of(element: &ElementData, text: &str) -> Self {
        let number = |name: LocalName| element.attr(name).and_then(parse_float);
        let minimum = number(local_name!("min"));
        let step = allowed_step(element);
        let places = |name: LocalName| element.attr(name).map_or(0, decimal_places);
        let base_places = if minimum.is_some() {
            places(local_name!("min"))
        } else {
            places(local_name!("value"))
        };
        let decimals = if step.is_some() {
            places(local_name!("step")).max(base_places)
        } else {
            decimal_places(text)
        };
        Self {
            minimum,
            maximum: number(local_name!("max")),
            step,
            base: step_base(element, minimum),
            decimals,
        }
    }

    fn without_noise(&self, value: f64) -> f64 {
        format!("{value:.*}", self.decimals)
            .parse()
            .unwrap_or(value)
    }

    fn start(&self, delta: f64) -> f64 {
        let start = self
            .minimum
            .map_or(0.0, |minimum| (minimum - delta).max(0.0));
        self.maximum
            .map_or(start, |maximum| start.min(maximum - delta))
    }

    fn line_after(&self, value: f64, step: f64, is_up: bool) -> f64 {
        let lines = (value - self.base) / step;
        let line = match (is_near_whole(lines), is_up) {
            (true, true) => lines.round() + 1.0,
            (true, false) => lines.round() - 1.0,
            (false, true) => lines.ceil(),
            (false, false) => lines.floor(),
        };
        self.base + line * step
    }

    fn last_line(&self, maximum: f64) -> f64 {
        let Some(step) = self.step else {
            return maximum;
        };
        let lines = (maximum - self.base) / step;
        let line = if is_near_whole(lines) {
            lines.round()
        } else {
            lines.floor()
        };
        self.base + line * step
    }

    fn after(&self, current: Option<f64>, is_up: bool) -> Option<f64> {
        let step = self.step.unwrap_or(1.0);
        let delta = if is_up { step } else { -step };
        let value = current.unwrap_or_else(|| self.start(delta));
        let next = match (is_up, self.minimum, self.maximum) {
            (true, Some(minimum), _) if value < minimum => minimum,
            (false, _, Some(maximum)) if value > maximum => maximum,
            (true, _, Some(maximum)) if value >= maximum => return None,
            (false, Some(minimum), _) if value <= minimum => return None,
            _ => {
                let next = match self.step {
                    Some(step) => self.line_after(value, step, is_up),
                    None => value + delta,
                };
                match (is_up, self.minimum, self.maximum) {
                    (true, _, Some(maximum)) if next > maximum => {
                        self.without_noise(self.last_line(maximum))
                    }
                    (false, Some(minimum), _) if next < minimum => minimum,
                    _ => self.without_noise(next),
                }
            }
        };
        (current != Some(next) && next.is_finite()).then_some(next)
    }
}

impl BaseDocument {
    pub(crate) fn steps_number(&self, target: NodeId, event: &PageframeKeyEvent) -> bool {
        matches!(
            event.key,
            Key::Named(NamedKey::ArrowUp | NamedKey::ArrowDown)
        ) && event.state.is_pressed()
            && !event.is_composing
            && self
                .nodes
                .get(target)
                .and_then(crate::Node::element_data)
                .is_some_and(|element| {
                    element.input_type().as_deref() == Some("number")
                        && !element.is_disabled()
                        && !element.has_attr(local_name!("readonly"))
                })
    }

    pub(crate) fn number_key(
        &mut self,
        target: NodeId,
        event: &PageframeKeyEvent,
        dispatch_event: &mut dyn FnMut(DomEvent),
    ) -> bool {
        if self.focus_node_id != Some(target) || !self.steps_number(target, event) {
            return false;
        }
        let Some(element) = self.nodes[target].element_data() else {
            return false;
        };
        let Some(input) = element.text_input_data() else {
            return false;
        };
        let is_up = event.key == Key::Named(NamedKey::ArrowUp);
        let text = input.value();
        let next = NumberSteps::of(element, text).after(parse_float(text), is_up);
        if event.modifiers.contains(Modifiers::ALT) && self.scroll_by_key(target, event) {
            return true;
        }
        if let Some(next) = next {
            self.type_number(target, &format_input_number(next), dispatch_event);
        }
        true
    }

    fn type_number(
        &mut self,
        target: NodeId,
        text: &str,
        dispatch_event: &mut dyn FnMut(DomEvent),
    ) {
        let Some(input) = self.nodes[target]
            .element_data_mut()
            .and_then(ElementData::text_input_data_mut)
        else {
            return;
        };
        let mut fonts = self.font_ctx.lock().unwrap_or_else(PoisonError::into_inner);
        input.set_text(&mut fonts, &mut self.layout_ctx, text);
        input
            .editor
            .driver(&mut fonts, &mut self.layout_ctx)
            .move_to_text_end();
        input.before_edit = None;
        drop(fonts);
        self.note_user_edit(target);
        self.flush_form_state(target);
        dispatch_input_and_change(target, text.to_owned(), dispatch_event);
        self.shell_provider.request_redraw();
    }
}
