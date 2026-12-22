//! The types and properties a query can name, for a screen that builds one. Each property is
//! listed once, with the type that defines it; the kinds of that type have it too.

use heimdall_ftm::model;
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Vocabulary {
    pub types: Vec<Type>,
    pub properties: Vec<Prop>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Type {
    pub name: &'static str,
    pub label: &'static str,
    pub plural: &'static str,
    /// Everything it is a kind of, itself left out.
    pub kind_of: Vec<&'static str>,
    /// Only its kinds occur, never it.
    pub is_abstract: bool,
    /// The properties FollowTheMoney shows first, in order: a start for a table's columns.
    pub featured: Vec<&'static str>,
    /// For a relationship, its two ends.
    pub link: Option<Ends>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Ends {
    /// The property at the end the link runs from (`owner`).
    pub from: &'static str,
    pub to: &'static str,
    pub directed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Prop {
    pub name: &'static str,
    pub label: &'static str,
    /// The type that defines it.
    pub of: &'static str,
    /// The kind of value (`email`, `date`, `entity`).
    pub kind: &'static str,
    /// For a property that names another entity, the type of it.
    pub range: Option<&'static str>,
}

pub fn vocabulary() -> Vocabulary {
    let model = model();
    let mut types = Vec::new();
    let mut properties = Vec::new();
    for schema in model.schemata() {
        let link = match (schema.edge, &schema.edge_source, &schema.edge_target) {
            (true, Some(from), Some(to)) => Some(Ends { from, to, directed: schema.edge_directed }),
            _ => None,
        };
        types.push(Type {
            name: &schema.name,
            label: &schema.label,
            plural: &schema.plural,
            kind_of: schema
                .schemata
                .iter()
                .filter(|name| **name != schema.name)
                .map(String::as_str)
                .collect(),
            is_abstract: schema.is_abstract,
            featured: schema.featured.iter().map(String::as_str).collect(),
            link,
        });
        properties.extend(schema.properties().filter(|p| !p.stub && p.schema == schema.name).map(|p| Prop {
            name: &p.name,
            label: &p.label,
            of: &p.schema,
            kind: p.prop_type.name(),
            range: p.range.as_deref(),
        }));
    }
    types.sort_by_key(|t| t.name);
    properties.sort_by_key(|p| (p.name, p.of));
    Vocabulary { types, properties }
}
