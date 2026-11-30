//! A small XML tree, enough for SoundMaker's project, sound set and bank files.

use std::fmt;

use quick_xml::events::{BytesStart, Event};
use quick_xml::reader::Reader;

/// An XML element with its attributes, text and children.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Node {
    /// Element name, without a namespace prefix.
    pub name: String,
    /// Attributes, in order, without namespace prefixes.
    pub attributes: Vec<(String, String)>,
    /// Text directly inside the element.
    pub text: String,
    /// Child elements.
    pub children: Vec<Node>,
}

impl Node {
    /// The first child with this name.
    pub fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.name == name)
    }

    /// Every child with this name.
    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> {
        self.children.iter().filter(move |c| c.name == name)
    }

    /// The value of an attribute.
    pub fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    /// The child found by following the names in `path`.
    pub fn path(&self, path: &[&str]) -> Option<&Node> {
        path.iter().try_fold(self, |n, name| n.child(name))
    }

    /// The trimmed text of a SoundMaker item's parameter.
    pub fn param(&self, name: &str) -> Option<&str> {
        Some(self.child("Parameters")?.child(name)?.text.trim())
    }

    /// False only if the item's `IsEnabled` parameter is `False`.
    pub fn enabled(&self) -> bool {
        self.param("IsEnabled") != Some("False")
    }

    /// The enabled SoundMaker items of this node with the given element name.
    pub fn items<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> {
        self.child("Items")
            .into_iter()
            .flat_map(move |i| i.all(name))
            .filter(|n| n.enabled())
    }
}

fn element(e: &BytesStart<'_>) -> Result<Node, String> {
    let mut attributes = Vec::new();
    for a in e.attributes() {
        let a = a.map_err(|e| format!("XML attribute: {e}"))?;
        let value = a
            .unescape_value()
            .map_err(|e| format!("XML attribute: {e}"))?;
        attributes.push((
            String::from_utf8_lossy(a.key.local_name().as_ref()).into_owned(),
            value.into_owned(),
        ));
    }
    Ok(Node {
        name: String::from_utf8_lossy(e.local_name().as_ref()).into_owned(),
        attributes,
        ..Node::default()
    })
}

/// Why XML text could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XmlError(String);

impl XmlError {
    /// The message, which is also what [`Display`](fmt::Display) prints.
    pub fn message(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for XmlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for XmlError {}

/// Reads XML text into a tree under an unnamed root node.
pub fn parse(text: &str) -> Result<Node, XmlError> {
    parse_text(text).map_err(XmlError)
}

fn parse_text(text: &str) -> Result<Node, String> {
    let mut reader = Reader::from_str(text);
    let mut stack = vec![Node::default()];
    loop {
        let event = reader
            .read_event()
            .map_err(|e| format!("XML at byte {}: {e}", reader.buffer_position()))?;
        match event {
            Event::Start(e) => stack.push(element(&e)?),
            Event::Empty(e) => {
                let node = element(&e)?;
                if let Some(top) = stack.last_mut() {
                    top.children.push(node);
                }
            }
            Event::Text(t) => {
                let s = t.decode().map_err(|e| format!("XML text: {e}"))?;
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&s);
                }
            }
            Event::GeneralRef(r) => {
                let name = r.decode().map_err(|e| format!("XML text: {e}"))?;
                let c = match name.as_ref() {
                    "lt" => "<",
                    "gt" => ">",
                    "amp" => "&",
                    "apos" => "'",
                    "quot" => "\"",
                    other => return Err(format!("unknown XML entity `&{other};`")),
                };
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(c);
                }
            }
            Event::End(_) => {
                let node = stack.pop().ok_or("XML closes more than it opens")?;
                match stack.last_mut() {
                    Some(top) => top.children.push(node),
                    None => return Err("XML closes more than it opens".into()),
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    match stack.pop() {
        Some(root) if stack.is_empty() => Ok(root),
        _ => Err("XML ends inside an element".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_attributes_text_and_items() {
        let root = parse(
            r#"<?xml version="1.0"?><a:Set xmlns:a="x"><Items>
            <Item Name="ONE"><Parameters><IsEnabled>True</IsEnabled><Volume> 96 </Volume></Parameters></Item>
            <Item Name="OFF"><Parameters><IsEnabled>False</IsEnabled></Parameters></Item>
            <Ref Target="A &amp; B" />
            </Items></a:Set>"#,
        )
        .unwrap();
        let set = root.child("Set").unwrap();
        let items: Vec<_> = set.items("Item").collect();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].attribute("Name"), Some("ONE"));
        assert_eq!(items[0].param("Volume"), Some("96"));
        assert_eq!(
            set.path(&["Items", "Ref"]).unwrap().attribute("Target"),
            Some("A & B")
        );
        assert!(parse("<a><b></a>").is_err());
    }
}
