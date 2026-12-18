//! 目录解析：NCX `navMap` 与 EPUB3 `nav.xhtml`。

use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;

#[derive(Clone, Debug, Default)]
pub struct TocNode {
    pub title: String,
    pub href: String,
    pub children: Vec<TocNode>,
}

#[allow(deprecated)]
fn attr(e: &BytesStart, name: &str) -> Option<String> {
    for a in e.attributes().flatten() {
        if a.key.local_name().as_ref() == name {
            if let Ok(v) = a.unescape_value() {
                return Some(v.into_owned());
            }
        }
    }
    None
}

pub fn parse_ncx(xml: &str) -> Vec<TocNode> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut stack: Vec<TocNode> = Vec::new();
    let mut roots: Vec<TocNode> = Vec::new();
    let mut in_text = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let local = e.local_name().as_ref().to_string();
                match local.as_str() {
                    "navPoint" => stack.push(TocNode::default()),
                    "text" => in_text = true,
                    "content" => {
                        if let Some(node) = stack.last_mut() {
                            if node.href.is_empty() {
                                node.href = attr(&e, "src").unwrap_or_default();
                            }
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(e)) => {
                if e.local_name().as_ref() == "content" {
                    if let Some(node) = stack.last_mut() {
                        if node.href.is_empty() {
                            node.href = attr(&e, "src").unwrap_or_default();
                        }
                    }
                }
            }
            Ok(Event::Text(e)) => {
                if in_text {
                    if let Ok(raw) = quick_xml::escape::unescape(e.as_ref()) {
                        if let Some(node) = stack.last_mut() {
                            node.title.push_str(raw.trim());
                        }
                    }
                }
            }
            Ok(Event::End(e)) => {
                let local = e.local_name().as_ref().to_string();
                match local.as_str() {
                    "text" => in_text = false,
                    "navPoint" => {
                        if let Some(node) = stack.pop() {
                            match stack.last_mut() {
                                Some(parent) => parent.children.push(node),
                                None => roots.push(node),
                            }
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
    }
    roots
}

/// 解析 EPUB3 nav.xhtml 里的目录（`<nav epub:type="toc">` 下的 `ol/li/a`）。
///
/// 与参考实现一致：优先取 `epub:type="toc"` 的 nav，没有时退回第一个 nav
/// （landmarks 等其它 nav 里的条目不算目录）。
pub fn parse_nav(xml: &str) -> Vec<TocNode> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut lists: Vec<Vec<TocNode>> = vec![Vec::new()];
    let mut pending: Vec<TocNode> = Vec::new();
    let mut in_anchor = false;
    let mut navs: Vec<(bool, Vec<TocNode>)> = Vec::new();
    let mut nav_flags: Vec<bool> = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let local = e.local_name().as_ref().to_string();
                match local.as_str() {
                    "nav" => {
                        let is_toc = attr(&e, "type").map(|v| v == "toc").unwrap_or(false);
                        nav_flags.push(is_toc);
                        lists.push(Vec::new());
                    }
                    "ol" => lists.push(Vec::new()),
                    "li" => {
                        if nav_flags.last() == Some(&true) {
                            pending.push(TocNode::default());
                        }
                    }
                    "a" => {
                        if nav_flags.last() == Some(&true) {
                            in_anchor = true;
                            if let Some(node) = pending.last_mut() {
                                node.href = attr(&e, "href").unwrap_or_default();
                            }
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Text(e)) => {
                if in_anchor {
                    if let Ok(raw) = quick_xml::escape::unescape(e.as_ref()) {
                        if let Some(node) = pending.last_mut() {
                            node.title.push_str(raw.trim());
                        }
                    }
                }
            }
            Ok(Event::End(e)) => {
                let local = e.local_name().as_ref().to_string();
                match local.as_str() {
                    "a" => in_anchor = false,
                    "li" => {
                        if let Some(node) = pending.pop() {
                            if !node.href.is_empty() || !node.title.is_empty() {
                                if let Some(list) = lists.last_mut() {
                                    list.push(node);
                                }
                            }
                        }
                    }
                    "ol" => {
                        let kids = lists.pop().unwrap_or_default();
                        if let Some(node) = pending.last_mut() {
                            node.children.extend(kids);
                        } else if let Some(list) = lists.last_mut() {
                            list.extend(kids);
                        }
                    }
                    "nav" => {
                        let is_toc = nav_flags.pop().unwrap_or(false);
                        let kids = lists.pop().unwrap_or_default();
                        navs.push((is_toc, kids));
                    }
                    _ => {}
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
    }
    let pick = navs
        .iter()
        .find(|(is_toc, _)| *is_toc)
        .or_else(|| navs.first())
        .map(|(_, nodes)| nodes.clone());
    pick.unwrap_or_default()
}