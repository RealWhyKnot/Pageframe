use std::time::Duration;

use markup5ever::local_name;
use pageframe_traits::node_id::NodeId;
use pageframe_traits::shell::ColorScheme;
use web_time::Instant;

use crate::BaseDocument;

pub(crate) const DEFAULT_TOOLTIP_DELAY: Duration = Duration::from_millis(500);

#[derive(Clone, Debug)]
pub(crate) struct PendingTooltip {
    node: NodeId,
    text: String,
    client_x: f32,
    client_y: f32,
    since: Instant,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TooltipLayout {
    pub text: String,
    pub client_x: f32,
    pub client_y: f32,
    pub dark: bool,
}

impl BaseDocument {
    pub fn set_tooltip_delay(&mut self, delay: Duration) {
        self.overlay.tooltip_delay = delay;
    }

    fn title_source(&self, start: NodeId) -> Option<(NodeId, String)> {
        let mut current = Some(start);
        while let Some(id) = current {
            let node = self.nodes.get(id)?;
            if let Some(element) = node.element_data()
                && let Some(title) = element.attr(local_name!("title"))
            {
                let text: String = title.replace('\t', " ").trim_end().to_owned();
                return (!text.trim().is_empty()).then_some((id, text));
            }
            current = node.parent;
        }
        None
    }

    pub(crate) fn update_tooltip(&mut self, client_x: f32, client_y: f32) {
        let source = self.hover_node_id.and_then(|id| self.title_source(id));
        let Some((node, text)) = source else {
            if self.overlay.tooltip.take().is_some() {
                self.shell_provider.request_redraw();
            }
            self.overlay.tooltip_suppressed = None;
            return;
        };
        if self.overlay.tooltip_suppressed == Some(node) {
            return;
        }
        self.overlay.tooltip_suppressed = None;
        let delay = self.overlay.tooltip_delay;
        match &mut self.overlay.tooltip {
            Some(tip) if tip.node == node && tip.text == text => {
                if tip.since.elapsed() < delay {
                    tip.client_x = client_x;
                    tip.client_y = client_y;
                }
            }
            _ => {
                self.overlay.tooltip = Some(PendingTooltip {
                    node,
                    text,
                    client_x,
                    client_y,
                    since: Instant::now(),
                });
                self.shell_provider.request_redraw();
            }
        }
    }

    pub(crate) fn dismiss_tooltip(&mut self) {
        if let Some(tip) = self.overlay.tooltip.take() {
            self.overlay.tooltip_suppressed = Some(tip.node);
            self.shell_provider.request_redraw();
        }
    }

    pub(crate) fn clear_tooltip(&mut self) {
        if self.overlay.tooltip.take().is_some() {
            self.shell_provider.request_redraw();
        }
        self.overlay.tooltip_suppressed = None;
    }

    pub(crate) fn tooltip_pending(&self) -> bool {
        self.overlay
            .tooltip
            .as_ref()
            .is_some_and(|tip| tip.since.elapsed() < self.overlay.tooltip_delay)
    }

    #[must_use]
    pub fn tooltip_layout(&self) -> Option<TooltipLayout> {
        let tip = self.overlay.tooltip.as_ref()?;
        if tip.since.elapsed() < self.overlay.tooltip_delay {
            return None;
        }
        let in_document = self
            .nodes
            .get(tip.node)
            .is_some_and(|node| node.flags.is_in_document());
        if !in_document
            || self
                .title_source(tip.node)
                .is_none_or(|(_, text)| text != tip.text)
        {
            return None;
        }
        Some(TooltipLayout {
            text: tip.text.clone(),
            client_x: tip.client_x,
            client_y: tip.client_y,
            dark: matches!(self.viewport.color_scheme, ColorScheme::Dark),
        })
    }
}
