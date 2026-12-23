mod attributes;
mod caret;
mod classic_scrollbar;
#[cfg(feature = "custom-widget")]
mod custom_widget;
mod element;
mod empty_span;
mod hit_probe;
mod hit_style;
mod inline_hit;
#[expect(
    clippy::module_inception,
    reason = "node::node holds Node and NodeData re-exported at node::*"
)]
mod node;
mod nv12;
mod paint_groups;
mod range_boxes;
pub(crate) mod resizer;
pub(crate) mod scrollbar;
mod serialize;
#[cfg(feature = "svg")]
pub(crate) use serialize::CurrentColor;
mod snap_keep;
mod stylo_data;
#[cfg(feature = "svg")]
mod svg;
mod text;

pub(crate) use attributes::is_inline_handler_attr;
pub use attributes::{Attribute, Attributes};
pub(crate) use classic_scrollbar::page_step;
pub use classic_scrollbar::{
    ClassicScrollbar, SCROLLBAR_ARROW_STEP, SCROLLBAR_PAGE_RATIO, ScrollbarArrow, ScrollbarPart,
};
#[cfg(feature = "custom-widget")]
pub use custom_widget::{
    ComputedStyles, CustomWidgetData, CustomWidgetStatus, ProxyRenderContext, Widget,
};
pub use element::{
    CanvasData, DateField, DateIndicator, DocumentData, ElementData, ElementRareData, GaugeRegion,
    ImageData, ImageFallback, ImageResourceData, LayoutColdData, LayoutData, ListItemLayout,
    ListItemLayoutPosition, Marker, MarkerShape, MarkerSymbol, NodeBoxTree, PixelFormat,
    RasterImageData, SpecialElementData, SpecialElementType, Status, UnsnappedBox,
};
pub(crate) use element::{parse_classes, parse_html_float};
pub use node::*;
pub use nv12::{Nv12Color, nv12_to_rgba};
pub use paint_groups::PaintGroups;
pub use resizer::{OverflowControl, RESIZER_SIZE, resizer_size};
pub use scrollbar::{ScrollbarColor, ScrollbarRef, ScrollbarWidth};
pub use snap_keep::{AxisKeep, SnapKeep};
pub(crate) use stylo_data::StyloData;
pub use stylo_data::{ComputedStyleRef, StyleDataRef};
#[cfg(feature = "svg")]
pub use svg::{SvgImageData, SvgIntrinsicDimensions};
#[cfg(feature = "floats")]
pub use text::ClearBreak;
pub(crate) use text::{BrokenLines, LineBreakInputs, LineBreakRequest};
pub use text::{
    GeneratedTextInputEvent, LineBudget, Placeholder, TextBrush, TextInputData, TextLayout,
};
