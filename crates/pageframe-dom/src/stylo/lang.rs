use crate::node::{ElementData, Node};
use markup5ever::{local_name, ns};

pub(super) fn lang_attr(element: &ElementData) -> Option<&str> {
    let accepts_lang = element.name.ns == ns!(html) || element.name.ns == ns!(svg);
    let mut lang = None;
    for attr in element.attrs() {
        if attr.name.local != local_name!("lang") {
            continue;
        }
        if attr.name.ns == ns!(xml) {
            return Some(attr.value.as_str());
        }
        if attr.name.ns == ns!() && accepts_lang {
            lang = Some(attr.value.as_str());
        }
    }
    lang
}

pub(super) fn inherited_lang(node: &Node) -> Option<&str> {
    let mut current = node;
    loop {
        if let Some(lang) = current.element_data().and_then(lang_attr) {
            return Some(lang);
        }
        current = current
            .parent
            .map(|id| current.with(id))
            .filter(|parent| parent.is_element())?;
    }
}

pub(super) fn matches_range(lang: Option<&str>, range: &str) -> bool {
    let tag = lang.map_or("", |lang| lang.trim_ascii());
    let range = range.trim_ascii();
    !tag.is_empty() && !range.is_empty() && extended_filter(tag, range)
}

fn extended_filter(tag: &str, range: &str) -> bool {
    let mut tag_subtags = tag.split('-');
    let mut range_subtags = range.split('-');
    let (Some(first_tag), Some(first_range)) = (tag_subtags.next(), range_subtags.next()) else {
        return false;
    };
    if first_range != "*" && !first_range.eq_ignore_ascii_case(first_tag) {
        return false;
    }
    let mut pending_tag = tag_subtags.next();
    for range_subtag in range_subtags {
        if range_subtag == "*" {
            continue;
        }
        loop {
            let Some(tag_subtag) = pending_tag else {
                return false;
            };
            pending_tag = tag_subtags.next();
            if tag_subtag.eq_ignore_ascii_case(range_subtag) {
                break;
            }
            if tag_subtag.len() == 1 {
                return false;
            }
        }
    }
    true
}
