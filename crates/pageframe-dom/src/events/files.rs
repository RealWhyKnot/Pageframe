use crate::{BaseDocument, node::SpecialElementData};
use markup5ever::local_name;
use pageframe_traits::{NodeId, events::DomEvent, shell::FileDialogFilter};
use std::path::PathBuf;

fn filter(accept: &str) -> Option<FileDialogFilter> {
    let mut extensions = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for item in accept.split(',') {
        let item = item.trim().to_ascii_lowercase();
        let allowed: &[&str] = match item.as_str() {
            "image/*" => &[
                "png", "jpg", "jpeg", "gif", "webp", "bmp", "avif", "svg", "ico", "tif", "tiff",
                "heif", "heic",
            ],
            "audio/*" => &["mp3", "wav", "flac", "ogg", "opus", "aac", "m4a"],
            "video/*" => &["mp4", "m4v", "webm", "mkv", "mov", "avi", "ogv"],
            "image/jpeg" => &["jpg", "jpeg"],
            "image/png" => &["png"],
            "image/gif" => &["gif"],
            "image/webp" => &["webp"],
            "image/avif" => &["avif"],
            "image/svg+xml" => &["svg"],
            "image/bmp" => &["bmp"],
            "text/plain" => &["txt"],
            "text/csv" => &["csv"],
            "application/json" => &["json"],
            "application/pdf" => &["pdf"],
            "application/zip" => &["zip"],
            "*/*" => return None,
            value => match value.strip_prefix('.') {
                Some(ext)
                    if ext.split('.').all(|part| {
                        !part.is_empty()
                            && part.bytes().all(|byte| {
                                byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')
                            })
                    }) =>
                {
                    &[ext]
                }
                _ => continue,
            },
        };
        for &ext in allowed {
            if seen.insert(ext.to_owned()) {
                extensions.push(ext.to_owned());
            }
        }
    }
    (!extensions.is_empty()).then(|| FileDialogFilter {
        name: "Supported files".into(),
        extensions,
    })
}

impl BaseDocument {
    #[must_use]
    pub fn is_file_input(&self, id: NodeId) -> bool {
        self.get_node(id)
            .and_then(crate::node::Node::element_data)
            .is_some_and(|el| {
                el.name.local == local_name!("input") && el.input_type().as_deref() == Some("file")
            })
    }

    #[must_use]
    pub fn file_input_value(&self, id: NodeId) -> Option<String> {
        if !self.is_file_input(id) {
            return None;
        }
        let files = self.get_node(id)?.element_data()?.file_data();
        let value = files
            .and_then(|list| list.first()?.file_name())
            .map_or_else(String::new, |name| {
                format!(r"C:\fakepath\{}", name.to_string_lossy())
            });
        Some(value)
    }

    pub fn clear_file_input(&mut self, id: NodeId) {
        if self.is_file_input(id) {
            self.update_files(id, Vec::new());
        }
    }

    fn update_files(&mut self, id: NodeId, files: Vec<PathBuf>) {
        let label = match files.as_slice() {
            [] => "No File Selected".into(),
            [file] => file
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            many => format!("{} Files Selected", many.len()),
        };
        if let Some(element) = self.nodes[id].element_data_mut() {
            element.special_data = if files.is_empty() {
                SpecialElementData::None
            } else {
                SpecialElementData::FileInput(Box::new(files.into()))
            };
        }
        if let Some(text) = self.nodes[id]
            .children
            .get(1)
            .and_then(|&label| self.get_node(label)?.children.first().copied())
            .filter(|&text| {
                self.get_node(text)
                    .is_some_and(crate::node::Node::is_text_node)
            })
        {
            self.mutate().set_node_text(text, &label);
        }
        self.flush_form_state(id);
        self.invalidate_paint_epochs_for_node(id);
    }
}

pub(super) fn choose(doc: &mut BaseDocument, id: NodeId, dispatch: &mut dyn FnMut(DomEvent)) {
    let Some(el) = doc.nodes[id].element_data() else {
        return;
    };
    let multiple = el.has_attr(local_name!("multiple"));
    let filter = el.attr(local_name!("accept")).and_then(filter);
    let mut files = doc.shell_provider.open_file_dialog(multiple, filter);
    if !multiple {
        files.truncate(1);
    }
    if files.is_empty()
        || el
            .file_data()
            .is_some_and(|previous| previous.as_slice() == files)
    {
        return;
    }
    doc.update_files(id, files);
    let value = doc.file_input_value(id).unwrap_or_default();
    super::dispatch_input_and_change(id, value, dispatch);
}
