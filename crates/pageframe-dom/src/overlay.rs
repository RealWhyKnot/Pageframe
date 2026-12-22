use std::collections::HashMap;
use std::time::Duration;

use pageframe_traits::events::DomEvent;
use pageframe_traits::node_id::NodeId;

use crate::scroll_report::ScrollReport;
use crate::tooltip::{DEFAULT_TOOLTIP_DELAY, PendingTooltip};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct PopoverPress {
    pub(crate) popover: Option<NodeId>,
}

pub(crate) struct OverlayState {
    pub(crate) popover_invokers: HashMap<NodeId, NodeId>,
    pub(crate) popover_focus_return: HashMap<NodeId, NodeId>,
    pub(crate) popover_pointerdown: Option<PopoverPress>,
    pub(crate) dialog_return_values: HashMap<NodeId, String>,
    pub(crate) queued_events: Vec<DomEvent>,
    pub(crate) scroll_report: ScrollReport,
    pub(crate) tooltip: Option<PendingTooltip>,
    pub(crate) tooltip_suppressed: Option<NodeId>,
    pub(crate) tooltip_delay: Duration,
    pub(crate) drag_target: Option<NodeId>,
    pub(crate) drag_page_accepts: bool,
}

impl Default for OverlayState {
    fn default() -> Self {
        Self {
            popover_invokers: HashMap::new(),
            popover_focus_return: HashMap::new(),
            popover_pointerdown: None,
            dialog_return_values: HashMap::new(),
            queued_events: Vec::new(),
            scroll_report: ScrollReport::default(),
            tooltip: None,
            tooltip_suppressed: None,
            tooltip_delay: DEFAULT_TOOLTIP_DELAY,
            drag_target: None,
            drag_page_accepts: false,
        }
    }
}
