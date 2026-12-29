use markup5ever::local_name;
use pageframe_traits::node_id::NodeId;
use style::computed_values::direction::T as Direction;
use style::properties::generated::longhands::position::computed_value::T as Position;
use style::values::computed::{Overflow, ScrollbarColor, Size};
use stylo_taffy::CopyStyleGetters as _;
use stylo_taffy::gutter::{BarSizes, ShownScrollbars};

use crate::BaseDocument;
use crate::node::ScrollbarWidth;

const OVERFLOW_TOLERANCE: f32 = 0.5;
const EXTRA_PASSES: usize = 3;
const LONG_PAGE_NODES: usize = 500;
const CLEARLY_LONGER: f32 = 1.5;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ViewportBars {
    pub(crate) root: Option<NodeId>,
    pub(crate) custom_source: Option<NodeId>,
    pub(crate) shown: ShownScrollbars,
    pub(crate) is_on_left: bool,
    pub(crate) is_right_to_left: bool,
    pub(crate) insets: taffy::Rect<f32>,
    pub(crate) content: taffy::Size<f32>,
}

impl ViewportBars {
    pub(crate) fn thickness(&self) -> taffy::Size<f32> {
        taffy::Size {
            width: match (self.shown.block, self.is_on_left) {
                (true, true) => self.insets.left,
                (true, false) => self.insets.right,
                (false, _) => 0.0,
            },
            height: if self.shown.inline {
                self.insets.bottom
            } else {
                0.0
            },
        }
    }

    pub(crate) const NONE: Self = Self {
        root: None,
        custom_source: None,
        shown: ShownScrollbars {
            block: false,
            inline: false,
            custom: None,
        },
        is_on_left: false,
        is_right_to_left: false,
        insets: taffy::Rect::ZERO,
        content: taffy::Size::ZERO,
    };
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BarPolicy {
    Never,
    WhenNeeded,
    Always,
}

impl BarPolicy {
    fn new(overflow: Overflow) -> Self {
        match overflow {
            Overflow::Hidden | Overflow::Clip => Self::Never,
            Overflow::Visible | Overflow::Auto => Self::WhenNeeded,
            Overflow::Scroll => Self::Always,
        }
    }

    fn shows(self, is_needed: bool) -> bool {
        self == Self::Always || (self == Self::WhenNeeded && is_needed)
    }
}

impl BaseDocument {
    pub fn resolve_layout(&mut self) {
        let (custom_source, custom) = self.custom_viewport_bars().unzip();
        let (policy_x, policy_y) = self.viewport_bar_policies(custom);
        let before = self.nodes.viewport_bars().shown;
        let mut shown = ShownScrollbars {
            block: policy_y.shows(before.block),
            inline: policy_x.shows(before.inline),
            custom,
        };
        let expects_bar =
            self.expects_a_long_page() && !shown.block && policy_y == BarPolicy::WhenNeeded;
        let mut insets = None;
        if expects_bar {
            let guess = ShownScrollbars {
                block: true,
                ..shown
            };
            let guessed = self.lay_out_viewport(guess);
            let height = self.viewport_content_size().height;
            if height > self.nodes.viewport_size().height * CLEARLY_LONGER {
                shown = guess;
                insets = Some(guessed);
            }
        }
        let mut insets = match insets {
            Some(insets) => insets,
            None => self.lay_out_viewport(shown),
        };
        for pass in 0..EXTRA_PASSES {
            let bare = self.viewport_insets(shown.hidden());
            let content = self.viewport_content_size();
            let full = self.nodes.viewport_size();
            let exceeds = |insets: taffy::Rect<f32>| {
                (
                    content.width - (full.width - insets.left - insets.right) > OVERFLOW_TOLERANCE,
                    content.height - (full.height - insets.top - insets.bottom)
                        > OVERFLOW_TOLERANCE,
                )
            };
            let (over_x, over_y) = exceeds(insets);
            let fits_bare = pass == 0 && exceeds(bare) == (false, false);
            let was_shown = |shown: bool| pass > 0 && shown;
            let needed = ShownScrollbars {
                block: policy_y.shows(!fits_bare && (over_y || was_shown(shown.block))),
                inline: policy_x.shows(!fits_bare && (over_x || was_shown(shown.inline))),
                custom,
            };
            if needed == shown {
                break;
            }
            shown = needed;
            insets = self.lay_out_viewport(shown);
        }
        let bars = ViewportBars {
            root: self.try_root_element().map(|root| root.id),
            custom_source,
            shown,
            is_on_left: self.viewport_bar_is_on_left(),
            is_right_to_left: self.page_is_right_to_left(),
            insets,
            content: self.viewport_content_size(),
        };
        self.nodes.set_viewport_bars(bars);
    }

    fn expects_a_long_page(&mut self) -> bool {
        let before = std::mem::replace(&mut self.scratch.laid_out_nodes, self.nodes.len());
        let now = self.scratch.laid_out_nodes;
        if now < LONG_PAGE_NODES || now < before * 2 {
            return false;
        }
        let flows = |node: &crate::Node| {
            node.primary_styles().is_none_or(|style| {
                matches!(style.get_position().height, Size::Auto)
                    && style.clone_position() != Position::Fixed
            })
        };
        self.try_root_element().is_some_and(|root| {
            let children = |node: &crate::Node| {
                node.children
                    .iter()
                    .filter_map(|&child| self.nodes.get(child))
                    .collect::<Vec<_>>()
            };
            flows(root)
                && children(root)
                    .into_iter()
                    .all(|child| flows(child) && children(child).into_iter().all(flows))
        })
    }

    pub(crate) fn forget_sizes_for_another_view(&mut self, view: taffy::Size<f32>) {
        if self.scratch.laid_out_view == view {
            return;
        }
        self.scratch.laid_out_view = view;
        let Some(root) = self.try_root_element().map(|root| root.id) else {
            return;
        };
        let measured: Vec<NodeId> = self.nodes[root].hoisted_children().to_vec();
        for id in measured {
            if let Some(node) = self.nodes.get_mut(id) {
                node.clear_layout_cache();
            }
        }
    }

    fn viewport_bar_policies(&self, custom: Option<BarSizes>) -> (BarPolicy, BarPolicy) {
        let (overflow_x, overflow_y) = self.viewport_overflow();
        let is_vertical = self
            .try_root_element()
            .and_then(crate::Node::primary_styles)
            .is_some_and(|style| style.writing_mode.is_vertical());
        if is_vertical {
            let block = if overflow_y == Overflow::Scroll {
                BarPolicy::Always
            } else {
                BarPolicy::Never
            };
            return (BarPolicy::Never, block);
        }
        let room = self.viewport_insets(ShownScrollbars {
            block: true,
            inline: true,
            custom,
        });
        let policy = |overflow, room: f32| {
            if room > 0.0 {
                BarPolicy::new(overflow)
            } else {
                BarPolicy::Never
            }
        };
        (
            policy(overflow_x, room.bottom),
            policy(overflow_y, room.left.max(room.right)),
        )
    }

    fn custom_viewport_bars(&self) -> Option<(NodeId, BarSizes)> {
        let root = self.try_root_element()?;
        let style = root.primary_styles()?;
        if style.clone_scrollbar_width() != ScrollbarWidth::Auto
            || !matches!(style.get_scrollbar_color(), ScrollbarColor::Auto)
        {
            return None;
        }
        root.children
            .iter()
            .filter_map(|&child| self.nodes.get(child))
            .find(|child| child.data.is_element_with_tag_name(&local_name!("body")))
            .into_iter()
            .chain([root])
            .find_map(|node| Some((node.id, node.custom_scrollbar()?.sizes)))
    }

    pub(crate) fn page_is_right_to_left(&self) -> bool {
        self.find_body_node()
            .or_else(|| self.try_root_element())
            .and_then(crate::Node::primary_styles)
            .is_some_and(|style| {
                style.clone_direction() == Direction::Rtl && !style.writing_mode.is_vertical()
            })
    }

    fn viewport_bar_is_on_left(&self) -> bool {
        self.subdocument_depth > 0 && self.page_is_right_to_left()
    }

    pub(crate) fn viewport_insets(&self, shown: ShownScrollbars) -> taffy::Rect<f32> {
        let scale = self.viewport.scale();
        let insets = self
            .try_root_element()
            .and_then(crate::Node::primary_styles)
            .map_or(taffy::Rect::ZERO, |style| {
                stylo_taffy::gutter::viewport(&style, shown)
                    .map(|px| stylo_taffy::layout_unit_px(px, scale))
            });
        if self.viewport_bar_is_on_left() {
            return taffy::Rect {
                left: insets.right,
                right: insets.left,
                ..insets
            };
        }
        insets
    }
}
