use std::ops::Deref;

use pageframe_dom::node::StyleDataRef;
use style::properties::ComputedValues;
use style::servo_arc::Arc;

pub(super) enum CxStyle<'dom> {
    Node(StyleDataRef<'dom>),
    Owned(Arc<ComputedValues>),
}

impl CxStyle<'_> {
    pub(super) fn shared(&self) -> Self {
        let style: &Arc<ComputedValues> = self;
        Self::Owned(Arc::clone(style))
    }
}

impl Deref for CxStyle<'_> {
    type Target = Arc<ComputedValues>;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Node(styles) => styles,
            Self::Owned(style) => style,
        }
    }
}
