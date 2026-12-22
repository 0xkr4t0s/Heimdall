//! Saved HTML as the reference reads it with selectolax (lexbor): parsed the way browsers parse it
//! (html5ever), queried with CSS selectors ([`crate::css`]), text taken from text nodes only.
//!
//! What lexbor does and this module copies: a query from a node matches the node itself and its
//! descendants, while the selector's ancestors may lie outside it; a document without a doctype is
//! in quirks mode, where ids and classes match without regard to ASCII case; type selectors and
//! HTML's case-insensitive attributes (`type`, `rel`, `lang`, …) match without regard to case; the
//! contents of a `<template>` are not part of the tree.

use html5ever::tendril::TendrilSink;
use html5ever::{QualName, ns, parse_document};
use markup5ever_rcdom::{Handle, NodeData, RcDom};

use crate::css::SelectorList;

/// One node of the parsed tree.
#[derive(Debug, Clone)]
pub struct Node {
    pub kind: Kind,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
}

#[derive(Debug, Clone)]
pub enum Kind {
    Document,
    Element {
        /// The local name as the parser wrote it (lower case for HTML).
        local: String,
        html: bool,
        /// In source order, the first of a repeated name only.
        attrs: Vec<(String, String)>,
    },
    Text(String),
    /// Comments, doctypes, processing instructions.
    Other,
}

/// A parsed document.
#[derive(Debug, Clone)]
pub struct Document {
    pub nodes: Vec<Node>,
    pub quirks: bool,
}

impl Document {
    pub fn parse(html: &str) -> Self {
        let dom = parse_document(RcDom::default(), Default::default()).one(html);
        let quirks = matches!(dom.quirks_mode.get(), html5ever::tree_builder::QuirksMode::Quirks);
        let mut doc = Document { nodes: Vec::new(), quirks };
        // In document order with a stack of its own, so that a page nested a million deep can't use up
        // the thread's.
        let mut todo: Vec<(Handle, Option<usize>)> = vec![(dom.document.clone(), None)];
        while let Some((handle, parent)) = todo.pop() {
            let id = doc.add(&handle, parent);
            if let Some(parent) = parent {
                doc.nodes[parent].children.push(id);
            }
            // A template's contents live in their own fragment, not among its children.
            todo.extend(handle.children.borrow().iter().rev().map(|child| (child.clone(), Some(id))));
        }
        doc
    }

    fn add(&mut self, handle: &Handle, parent: Option<usize>) -> usize {
        let kind = match &handle.data {
            NodeData::Document => Kind::Document,
            NodeData::Element { name, attrs, .. } => {
                let mut seen: Vec<(String, String)> = Vec::new();
                for a in attrs.borrow().iter() {
                    let key = attr_name(&a.name);
                    if !seen.iter().any(|(k, _)| *k == key) {
                        seen.push((key, a.value.to_string()));
                    }
                }
                Kind::Element { local: name.local.to_string(), html: name.ns == ns!(html), attrs: seen }
            }
            NodeData::Text { contents } => Kind::Text(contents.borrow().to_string()),
            _ => Kind::Other,
        };
        let id = self.nodes.len();
        self.nodes.push(Node { kind, parent, children: Vec::new() });
        id
    }

    pub fn root(&self) -> usize {
        0
    }

    pub fn is_element(&self, id: usize) -> bool {
        matches!(self.nodes[id].kind, Kind::Element { .. })
    }

    /// The value of an attribute, by its (lower-case) name.
    pub fn attr(&self, id: usize, name: &str) -> Option<&str> {
        match &self.nodes[id].kind {
            Kind::Element { attrs, .. } => attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str()),
            _ => None,
        }
    }

    /// The node and its descendants, in document order.
    pub fn subtree(&self, id: usize) -> Vec<usize> {
        let mut out = Vec::new();
        let mut stack = vec![id];
        while let Some(n) = stack.pop() {
            out.push(n);
            stack.extend(self.nodes[n].children.iter().rev());
        }
        out
    }

    /// `node.css(selector)`: matching elements among the node and its descendants.
    pub fn select(&self, id: usize, selector: &SelectorList) -> Vec<usize> {
        self.subtree(id).into_iter().filter(|n| self.is_element(*n) && selector.matches(self, *n)).collect()
    }

    /// `node.css_first(selector)`.
    pub fn select_first(&self, id: usize, selector: &SelectorList) -> Option<usize> {
        self.subtree(id).into_iter().find(|n| self.is_element(*n) && selector.matches(self, *n))
    }

    /// `node.text(deep=True, separator=sep)`: every text node under the node, joined.
    pub fn text(&self, id: usize, separator: &str) -> String {
        let parts: Vec<&str> = self
            .subtree(id)
            .into_iter()
            .filter_map(|n| match &self.nodes[n].kind {
                Kind::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        parts.join(separator)
    }
}

fn attr_name(name: &QualName) -> String {
    match name.prefix.as_ref() {
        Some(prefix) => format!("{prefix}:{}", name.local),
        None => name.local.to_string(),
    }
}
