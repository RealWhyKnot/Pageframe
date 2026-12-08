use markup5ever::{QualName, local_name, ns};
use pageframe_traits::node_id::NodeId;
use style::Atom;
use thin_vec::ThinVec;

use crate::mutator::{AttrSource, DocumentMutator};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClassTokenEdit {
    Add,
    Remove,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClassTokenChange {
    pub old_value: Option<String>,
}

#[must_use]
pub fn is_plain_class_token(token: &str) -> bool {
    !token.is_empty() && !token.bytes().any(|byte| byte.is_ascii_whitespace())
}

fn joined<'a>(names: impl Iterator<Item = &'a str>) -> String {
    let mut out = String::new();
    for name in names {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(name);
    }
    out
}

impl DocumentMutator<'_> {
    pub fn edit_class_token(
        &mut self,
        node_id: NodeId,
        token: &str,
        edit: ClassTokenEdit,
    ) -> Option<ClassTokenChange> {
        if !is_plain_class_token(token) {
            return None;
        }
        let element = self.doc.get_node(node_id)?.element_data()?;
        let current = element.attr(local_name!("class"));
        let names = || current.unwrap_or_default().split_ascii_whitespace();
        let present = names().any(|name| name == token);
        let (value, classes): (String, ThinVec<Atom>) = match edit {
            ClassTokenEdit::Add if !present => {
                let mut classes = element.classes.clone();
                classes.push(Atom::from(token));
                (joined(names().chain([token])), classes)
            }
            ClassTokenEdit::Remove if present => (
                joined(names().filter(|name| *name != token)),
                element
                    .classes
                    .iter()
                    .filter(|class| &***class != token)
                    .cloned()
                    .collect(),
            ),
            ClassTokenEdit::Add | ClassTokenEdit::Remove => return None,
        };
        let old_value = current.map(str::to_owned);
        let name = QualName::new(None, ns!(), local_name!("class"));
        self.write_attribute(node_id, &name, &value, AttrSource::Classes(classes));
        Some(ClassTokenChange { old_value })
    }
}
