use pageframe_dom::FocusReturn;

use crate::ui::Selection;

impl Selection<'_> {
    pub fn show_popover(&mut self) -> &mut Self {
        for &node in &self.nodes {
            self.doc.show_popover(node, None);
        }
        self
    }

    pub fn hide_popover(&mut self) -> &mut Self {
        for &node in &self.nodes {
            self.doc.hide_popover(node, FocusReturn::Previous);
        }
        self
    }

    pub fn toggle_popover(&mut self) -> &mut Self {
        for &node in &self.nodes {
            if self.doc.is_popover_open(node) {
                self.doc.hide_popover(node, FocusReturn::Previous);
            } else {
                self.doc.show_popover(node, None);
            }
        }
        self
    }

    pub fn show_modal(&mut self) -> &mut Self {
        if let Some(&node) = self.nodes.first() {
            self.doc.show_modal_dialog(node);
        }
        self
    }

    pub fn show_dialog(&mut self) -> &mut Self {
        for &node in &self.nodes {
            self.doc.show_dialog(node);
        }
        self
    }

    pub fn close_dialog(&mut self, return_value: Option<&str>) -> &mut Self {
        for &node in &self.nodes {
            self.doc.close_dialog(node, return_value);
        }
        self
    }

    #[must_use]
    pub fn is_open(&self) -> bool {
        self.nodes
            .first()
            .is_some_and(|&node| self.doc.is_popover_open(node) || self.doc.is_dialog_open(node))
    }

    #[must_use]
    pub fn return_value(&self) -> Option<String> {
        self.doc
            .dialog_return_value(*self.nodes.first()?)
            .map(str::to_owned)
    }
}
