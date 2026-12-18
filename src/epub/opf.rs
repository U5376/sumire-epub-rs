//! OPF 解析：metadata / manifest / spine。

use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;

#[derive(Clone, Debug)]
pub struct ManifestItem {
    pub id: String,
    pub href: String,
    pub media_type: String,
    pub properties: String,
}

#[derive(Clone, Debug, Default)]
pub struct Opf {
    pub title: String,
    pub creator: String,
    pub language: String,
    pub identifier: String,
    pub cover_id: Option<String>,
    pub items: Vec<ManifestItem>,
    pub spine: Vec<String>,
    pub toc_id: Option<String>,
}

impl Opf {
    pub fn item_by_id(&self, id: &str) -> Option<&ManifestItem> {
        self.items.iter().find(|i| i.id == id)
    }

    pub fn cover_item(&self) -> Option<&ManifestItem> {
        if let Some(id) = &self.cover_id {
            if let Some(it) = self.item_by_id(id) {
                return Some(it);
            }
        }
        self.items
            .iter()
            .find(|i| i.properties.split_whitespace().any(|p| p == "cover-image"))
    }

    pub fn nav_item(&self) -> Option<&ManifestItem> {
        self.items
            .iter()
            .find(|i| i.properties.split_whitespace().any(|p| p == "nav"))
    }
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

pub fn parse(xml: &str) -> Opf {
    let mut opf = Opf::default();
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut capture: Option<u8> = None;
    let mut in_manifest = false;
    let mut in_spine = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let local = e.local_name().as_ref().to_string();
                match local.as_str() {
                    "manifest" => in_manifest = true,
                    "spine" => {
                        in_spine = true;
                        if let Some(t) = attr(&e, "toc") {
                            opf.toc_id = Some(t);
                        }
                    }
                    "item" => {
                        if in_manifest {
                            opf.items.push(ManifestItem {
                                id: attr(&e, "id").unwrap_or_default(),
                                href: attr(&e, "href").unwrap_or_default(),
                                media_type: attr(&e, "media-type").unwrap_or_default(),
                                properties: attr(&e, "properties").unwrap_or_default(),
                            });
                        }
                    }
                    "itemref" => {
                        if in_spine {
                            if let Some(idref) = attr(&e, "idref") {
                                opf.spine.push(idref);
                            }
                        }
                    }
                    "meta" => {
                        if attr(&e, "name").as_deref() == Some("cover") {
                            opf.cover_id = attr(&e, "content");
                        }
                    }
                    "title" => capture = Some(b't'),
                    "creator" => capture = Some(b'c'),
                    "language" => capture = Some(b'l'),
                    "identifier" => capture = Some(b'i'),
                    _ => {}
                }
            }
            Ok(Event::Empty(e)) => {
                let local = e.local_name().as_ref().to_string();
                match local.as_str() {
                    "item" => {
                        if in_manifest {
                            opf.items.push(ManifestItem {
                                id: attr(&e, "id").unwrap_or_default(),
                                href: attr(&e, "href").unwrap_or_default(),
                                media_type: attr(&e, "media-type").unwrap_or_default(),
                                properties: attr(&e, "properties").unwrap_or_default(),
                            });
                        }
                    }
                    "itemref" => {
                        if in_spine {
                            if let Some(idref) = attr(&e, "idref") {
                                opf.spine.push(idref);
                            }
                        }
                    }
                    "meta" => {
                        if attr(&e, "name").as_deref() == Some("cover") {
                            opf.cover_id = attr(&e, "content");
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Text(e)) => {
                if let Some(k) = capture {
                    if let Ok(raw) = quick_xml::escape::unescape(e.as_ref()) {
                        let t = raw.trim();
                        if !t.is_empty() {
                            match k {
                                b't' => opf.title.push_str(t),
                                b'c' => opf.creator.push_str(t),
                                b'l' => opf.language.push_str(t),
                                b'i' => opf.identifier.push_str(t),
                                _ => {}
                            }
                        }
                    }
                }
            }
            Ok(Event::End(e)) => {
                let local = e.local_name().as_ref().to_string();
                match local.as_str() {
                    "manifest" => in_manifest = false,
                    "spine" => in_spine = false,
                    "title" | "creator" | "language" | "identifier" => capture = None,
                    _ => {}
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
    }
    // 标题留空交给 `Book::open` 回退成文件名（去后缀），这里不做兜底。
    opf
}