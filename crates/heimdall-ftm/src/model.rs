//! The FollowTheMoney model with Heimdall's `Hd*` extension schemata (03 §2, ADR-0005).
//!
//! [`model()`] is FollowTheMoney's own schema set plus `schema/heimdall.yml`, read from the YAML
//! files compiled into the crate and generated together, so the extension schemata can extend and
//! reference FollowTheMoney's and get its reverse properties. It is built once, on first use, the
//! way the `followthemoney` library builds it: properties are inherited from every ancestor, and
//! an entity-typed property with a `reverse` adds a stub property on the schema it points at.

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::sync::{Arc, LazyLock};

use serde::Deserialize;
use serde::de::{MapAccess, Visitor};

use crate::types::PropertyType;

include!(concat!(env!("OUT_DIR"), "/schema_files.rs"));

/// The extension file, kept next to FollowTheMoney's own.
pub const EXTENSION_YAML: &str = include_str!("../schema/heimdall.yml");
/// Every extension schema's name starts with this, so a FollowTheMoney release can't clash.
pub const EXTENSION_PREFIX: &str = "Hd";

/// Property names FollowTheMoney keeps for the entity itself.
const RESERVED: [&str; 6] = ["id", "caption", "schema", "schemata", "referents", "datasets"];

/// The schema files don't describe a valid model. The message names the culprit.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ModelError(pub String);

/// Two schemata that share no line of descent (`Person` and `Company`), or an unknown name.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct NoCommonSchema(pub String);

/// One property of a schema: its own, inherited, or a reverse stub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Property {
    pub name: String,
    /// `<schema that defines it>:<name>`.
    pub qname: String,
    /// The schema that defines it; descendants share the same property.
    pub schema: String,
    pub label: String,
    pub description: Option<String>,
    pub prop_type: PropertyType,
    /// A reverse property generated from the other side (`Person.ownershipOwner`). It can be
    /// read off the graph but never written.
    pub stub: bool,
    pub matchable: bool,
    pub hidden: bool,
    pub deprecated: bool,
    pub max_length: usize,
    pub format: Option<String>,
    /// For entity-typed properties, the schema the value must be.
    pub range: Option<String>,
    /// The qualified name of the property on the other side.
    pub reverse: Option<String>,
}

/// One schema of the model, with everything inherited already folded in.
#[derive(Debug, Clone)]
pub struct Schema {
    pub name: String,
    pub label: String,
    pub plural: String,
    pub description: Option<String>,
    /// Abstract schemata (`Thing`, `Interval`) can't be emitted.
    pub is_abstract: bool,
    pub hidden: bool,
    pub generated: bool,
    pub matchable: bool,
    pub deprecated: bool,
    pub featured: Vec<String>,
    pub required: Vec<String>,
    /// The properties tried, in order, for an entity's caption.
    pub caption: Vec<String>,
    /// Direct parents.
    pub extends: BTreeSet<String>,
    /// The schema's own name and every ancestor's.
    pub schemata: BTreeSet<String>,
    pub descendants: BTreeSet<String>,
    /// A relationship schema (`Ownership`): it has a source and a target property.
    pub edge: bool,
    pub edge_source: Option<String>,
    pub edge_target: Option<String>,
    pub edge_directed: bool,
    pub edge_caption: Vec<String>,
    pub edge_label: String,
    pub temporal_start: Vec<String>,
    pub temporal_end: Vec<String>,
    order: Vec<String>,
    properties: HashMap<String, Arc<Property>>,
}

impl Schema {
    /// The property this schema answers to under `name`, inherited and stub properties included.
    pub fn get(&self, name: &str) -> Option<&Property> {
        self.properties.get(name).map(Arc::as_ref)
    }

    /// Every property, own ones first, then inherited ones and stubs in the order they arrived.
    pub fn properties(&self) -> impl Iterator<Item = &Property> {
        self.order.iter().filter_map(|name| self.get(name))
    }

    /// Whether the schema is `other` or descends from it.
    pub fn is_a(&self, other: &str) -> bool {
        self.schemata.contains(other)
    }

    pub fn source_prop(&self) -> Option<&Property> {
        self.get(self.edge_source.as_deref()?)
    }

    pub fn target_prop(&self) -> Option<&Property> {
        self.get(self.edge_target.as_deref()?)
    }
}

/// The schema set.
#[derive(Debug)]
pub struct Model {
    order: Vec<String>,
    schemata: HashMap<String, Schema>,
    qnames: HashMap<String, Arc<Property>>,
}

impl Model {
    /// Build a model from FollowTheMoney's schema files, given as `(file name, YAML)`, and one
    /// extension file. The files load in name order, as the library loads them.
    pub fn load(ftm_files: &[(&str, &str)], extension: &str) -> Result<Self, ModelError> {
        let mut files: Vec<&(&str, &str)> = ftm_files.iter().collect();
        files.sort_by_key(|(name, _)| *name);
        let mut builder = Builder::default();
        for (name, text) in files {
            builder.add_file(name, text)?;
        }
        let clashes: Vec<&str> = sorted(
            builder.schemata.iter().map(|s| s.name.as_str()).filter(|n| n.starts_with(EXTENSION_PREFIX)),
        );
        if !clashes.is_empty() {
            return Err(ModelError(format!(
                "FtM now defines {}; rename the Heimdall extension schemata",
                py_list(&clashes)
            )));
        }
        let names: Ordered<SchemaSpec> = parse("heimdall.yml", extension)?;
        let unprefixed: Vec<&str> =
            sorted(names.0.iter().map(|(n, _)| n.as_str()).filter(|n| !n.starts_with(EXTENSION_PREFIX)));
        if !unprefixed.is_empty() {
            return Err(ModelError(format!(
                "extension schemata must start with '{EXTENSION_PREFIX}': {}",
                py_list(&unprefixed)
            )));
        }
        builder.add_specs(names)?;
        builder.generate()?;
        Ok(builder.finish())
    }

    pub fn get(&self, name: &str) -> Option<&Schema> {
        self.schemata.get(name)
    }

    /// Every schema, in load order.
    pub fn schemata(&self) -> impl Iterator<Item = &Schema> {
        self.order.iter().filter_map(|name| self.schemata.get(name))
    }

    /// A property by its qualified name (`Thing:name`).
    pub fn get_qname(&self, qname: &str) -> Option<&Property> {
        self.qnames.get(qname).map(Arc::as_ref)
    }

    /// The names of the `Hd*` schemata, sorted.
    pub fn extension_schemata(&self) -> Vec<&str> {
        sorted(self.order.iter().map(String::as_str).filter(|n| n.starts_with(EXTENSION_PREFIX)))
    }

    /// The names of the relationship schemata, sorted.
    pub fn edge_schemata(&self) -> Vec<&str> {
        sorted(self.schemata().filter(|s| s.edge).map(|s| s.name.as_str()))
    }

    /// The more specific of two schemata on one line of descent: what an entity becomes when it
    /// is stated once as `LegalEntity` and once as `Company`. A name the model doesn't know
    /// stands for the other one, as in the library.
    pub fn common_schema(&self, left: &str, right: &str) -> Result<&Schema, NoCommonSchema> {
        let left_schema = self.get(left).or_else(|| self.get(right));
        let right_schema = self.get(right).or_else(|| self.get(left));
        let (Some(a), Some(b)) = (left_schema, right_schema) else {
            return Err(NoCommonSchema("Invalid schema".to_owned()));
        };
        if a.is_a(&b.name) {
            Ok(a)
        } else if b.is_a(&a.name) {
            Ok(b)
        } else {
            Err(NoCommonSchema(format!("No common schema: {left} and {right}")))
        }
    }
}

/// FollowTheMoney's own schema files as vendored in this crate: `(file name, YAML text)`, in the
/// order the library loads them.
pub fn ftm_schema_files() -> &'static [(&'static str, &'static str)] {
    FTM_SCHEMA_FILES
}

static MODEL: LazyLock<Model> = LazyLock::new(|| match Model::load(FTM_SCHEMA_FILES, EXTENSION_YAML) {
    Ok(model) => model,
    // The files are part of the crate, and the tests load them.
    Err(err) => panic!("the compiled-in schema files are invalid: {err}"),
});

/// The Heimdall model: FollowTheMoney's schemata plus the `Hd*` extension.
pub fn model() -> &'static Model {
    &MODEL
}

fn sorted<'a>(names: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let mut out: Vec<&str> = names.collect();
    out.sort_unstable();
    out
}

fn py_list(names: &[&str]) -> String {
    format!("[{}]", names.iter().map(|n| crate::pystr::repr(n)).collect::<Vec<_>>().join(", "))
}

// ---------- the YAML ----------

/// A YAML mapping in file order.
struct Ordered<T>(Vec<(String, T)>);

impl<T> Default for Ordered<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Ordered<T> {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        struct V<T>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for V<T> {
            type Value = Ordered<T>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a mapping")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut out = Vec::new();
                while let Some(entry) = map.next_entry::<String, T>()? {
                    out.push(entry);
                }
                Ok(Ordered(out))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(Ordered(Vec::new()))
            }
        }
        de.deserialize_any(V(std::marker::PhantomData))
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct EdgeSpec {
    source: Option<String>,
    target: Option<String>,
    caption: Vec<String>,
    label: Option<String>,
    directed: Option<bool>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct TemporalSpec {
    start: Vec<String>,
    end: Vec<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ReverseSpec {
    name: Option<String>,
    label: Option<String>,
    hidden: Option<bool>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct PropertySpec {
    label: Option<String>,
    description: Option<String>,
    #[serde(rename = "type")]
    prop_type: Option<String>,
    hidden: Option<bool>,
    matchable: Option<bool>,
    deprecated: Option<bool>,
    max_length: Option<usize>,
    range: Option<String>,
    format: Option<String>,
    reverse: Option<ReverseSpec>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct SchemaSpec {
    label: Option<String>,
    plural: Option<String>,
    description: Option<String>,
    extends: Vec<String>,
    properties: Ordered<Option<PropertySpec>>,
    featured: Vec<String>,
    required: Vec<String>,
    caption: Vec<String>,
    edge: Option<EdgeSpec>,
    temporal_extent: Option<TemporalSpec>,
    #[serde(rename = "abstract")]
    is_abstract: Option<bool>,
    hidden: Option<bool>,
    generated: Option<bool>,
    matchable: Option<bool>,
    deprecated: Option<bool>,
}

fn parse(file: &str, text: &str) -> Result<Ordered<SchemaSpec>, ModelError> {
    serde_saphyr::from_str(text).map_err(|err| ModelError(format!("{file}: {err}")))
}

// ---------- generation, as `followthemoney.model` does it ----------

struct PropBuild {
    prop: Property,
    range_name: Option<String>,
    reverse_spec: Option<ReverseSpec>,
}

struct SchemaBuild {
    name: String,
    spec: SchemaSpec,
    label: String,
    extends_done: BTreeSet<usize>,
    schemata: BTreeSet<usize>,
    descendants: BTreeSet<usize>,
    order: Vec<String>,
    properties: HashMap<String, usize>,
}

impl SchemaBuild {
    fn put(&mut self, name: &str, prop: usize) {
        if self.properties.insert(name.to_owned(), prop).is_none() {
            self.order.push(name.to_owned());
        }
    }
}

#[derive(Default)]
struct Builder {
    schemata: Vec<SchemaBuild>,
    index: HashMap<String, usize>,
    props: Vec<PropBuild>,
    /// Properties in the order the model first saw them.
    registered: Vec<usize>,
}

impl Builder {
    fn add_file(&mut self, file: &str, text: &str) -> Result<(), ModelError> {
        self.add_specs(parse(file, text)?)
    }

    fn add_specs(&mut self, specs: Ordered<SchemaSpec>) -> Result<(), ModelError> {
        for (name, mut spec) in specs.0 {
            let id = self.index.get(&name).copied().unwrap_or(self.schemata.len());
            let label = spec.label.clone().unwrap_or_else(|| name.clone());
            let mut schema = SchemaBuild {
                name: name.clone(),
                label,
                extends_done: BTreeSet::new(),
                schemata: BTreeSet::from([id]),
                descendants: BTreeSet::new(),
                order: Vec::new(),
                properties: HashMap::new(),
                spec: SchemaSpec::default(),
            };
            for (prop_name, prop_spec) in std::mem::take(&mut spec.properties).0 {
                let prop = self.new_property(&name, &prop_name, prop_spec.unwrap_or_default())?;
                schema.put(&prop_name, prop);
            }
            schema.spec = spec;
            // A schema defined twice replaces the earlier one, as a Python dict would.
            match self.index.get(&name) {
                Some(&existing) => self.schemata[existing] = schema,
                None => {
                    self.index.insert(name, id);
                    self.schemata.push(schema);
                }
            }
        }
        Ok(())
    }

    fn new_property(&mut self, schema: &str, name: &str, spec: PropertySpec) -> Result<usize, ModelError> {
        let valid = name.starts_with(|c: char| c.is_ascii_lowercase())
            && name.chars().all(|c| c.is_ascii_alphanumeric())
            && !RESERVED.contains(&name);
        if !valid {
            return Err(ModelError(format!("Invalid name: {name}")));
        }
        let type_name = spec.prop_type.as_deref().filter(|t| !t.is_empty()).unwrap_or("string");
        let prop_type = PropertyType::from_name(type_name)
            .ok_or_else(|| ModelError(format!("Invalid type: {type_name}")))?;
        let prop = Property {
            name: name.to_owned(),
            qname: format!("{schema}:{name}"),
            schema: schema.to_owned(),
            label: spec.label.unwrap_or_else(|| name.to_owned()),
            description: spec.description,
            prop_type,
            stub: false,
            matchable: spec.matchable.unwrap_or_else(|| prop_type.matchable()),
            hidden: spec.hidden.unwrap_or(false),
            deprecated: spec.deprecated.unwrap_or(false),
            max_length: spec.max_length.filter(|&n| n > 0).unwrap_or_else(|| prop_type.max_length()),
            format: spec.format,
            range: None,
            reverse: None,
        };
        self.props.push(PropBuild { prop, range_name: spec.range, reverse_spec: spec.reverse });
        Ok(self.props.len() - 1)
    }

    fn generate(&mut self) -> Result<(), ModelError> {
        for id in 0..self.schemata.len() {
            self.generate_schema(id)?;
        }
        // Stubs added to a schema after a descendant was generated reach the descendant here.
        for at in 0..self.registered.len() {
            let prop = self.registered[at];
            let name = self.props[prop].prop.name.clone();
            let Some(&owner) = self.index.get(&self.props[prop].prop.schema) else { continue };
            for descendant in self.schemata[owner].descendants.clone() {
                if !self.schemata[descendant].properties.contains_key(&name) {
                    self.schemata[descendant].put(&name, prop);
                }
            }
        }
        Ok(())
    }

    fn generate_schema(&mut self, id: usize) -> Result<(), ModelError> {
        for extends in self.schemata[id].spec.extends.clone() {
            let parent = *self
                .index
                .get(&extends)
                .ok_or_else(|| ModelError(format!("Invalid extends: '{extends}'")))?;
            self.generate_schema(parent)?;
            let inherited: Vec<(String, usize)> = {
                let parent = &self.schemata[parent];
                parent.order.iter().map(|name| (name.clone(), parent.properties[name])).collect()
            };
            for (name, prop) in inherited {
                if !self.schemata[id].properties.contains_key(&name) {
                    self.schemata[id].put(&name, prop);
                }
            }
            self.schemata[id].extends_done.insert(parent);
            for ancestor in self.schemata[parent].schemata.clone() {
                self.schemata[id].schemata.insert(ancestor);
                self.schemata[ancestor].descendants.insert(id);
            }
        }
        let own: Vec<usize> = {
            let schema = &self.schemata[id];
            schema.order.iter().map(|name| schema.properties[name]).collect()
        };
        for prop in own {
            self.generate_property(prop)?;
        }
        let schema = &self.schemata[id];
        for featured in &schema.spec.featured {
            if !schema.properties.contains_key(featured) {
                return Err(ModelError(format!("Missing featured property: {featured}")));
            }
        }
        for caption in &schema.spec.caption {
            let Some(&prop) = schema.properties.get(caption) else {
                return Err(ModelError(format!("Missing caption property: {caption}")));
            };
            if self.props[prop].prop.prop_type == PropertyType::Entity {
                return Err(ModelError(format!("Caption cannot be entity: {caption}")));
            }
        }
        for required in &schema.spec.required {
            if !schema.properties.contains_key(required) {
                return Err(ModelError(format!("Missing required property: {required}")));
            }
        }
        if let Some(EdgeSpec { source: Some(source), target: Some(target), .. }) = &schema.spec.edge {
            if !schema.properties.contains_key(source) {
                return Err(ModelError(format!("Missing edge source: {source}")));
            }
            if !schema.properties.contains_key(target) {
                return Err(ModelError(format!("Missing edge target: {target}")));
            }
        }
        Ok(())
    }

    fn generate_property(&mut self, id: usize) -> Result<(), ModelError> {
        if !self.registered.contains(&id) {
            self.registered.push(id);
        }
        if self.props[id].prop.prop_type != PropertyType::Entity {
            return Ok(());
        }
        if self.props[id].prop.range.is_none()
            && let Some(range) = self.props[id].range_name.clone()
            && self.index.contains_key(&range)
        {
            self.props[id].prop.range = Some(range);
        }
        let Some(range) = self.props[id].prop.range.clone() else { return Ok(()) };
        if self.props[id].prop.reverse.is_none()
            && let Some(spec) = self.props[id].reverse_spec.take()
        {
            let reverse = self.add_reverse(self.index[&range], spec, id)?;
            self.props[id].prop.reverse = Some(self.props[reverse].prop.qname.clone());
        }
        Ok(())
    }

    /// The property on `schema` that points back at `other`: the one already there under the
    /// reverse's name, or a new stub.
    fn add_reverse(&mut self, schema: usize, spec: ReverseSpec, other: usize) -> Result<usize, ModelError> {
        let Some(name) = spec.name else {
            return Err(ModelError(format!("Unnamed reverse: {}", self.props[other].prop.qname)));
        };
        if let Some(&existing) = self.schemata[schema].properties.get(&name) {
            return Ok(existing);
        }
        let (other_name, other_schema, other_hidden) = {
            let prop = &self.props[other].prop;
            (prop.name.clone(), prop.schema.clone(), prop.hidden)
        };
        let stub_spec = PropertySpec {
            // A reverse without a label has none in the library; every one in the files has one.
            label: Some(spec.label.unwrap_or_else(|| name.clone())),
            prop_type: Some("entity".to_owned()),
            range: Some(other_schema),
            hidden: Some(spec.hidden.unwrap_or(other_hidden)),
            reverse: Some(ReverseSpec { name: Some(other_name), ..ReverseSpec::default() }),
            ..PropertySpec::default()
        };
        let schema_name = self.schemata[schema].name.clone();
        let stub = self.new_property(&schema_name, &name, stub_spec)?;
        self.props[stub].prop.stub = true;
        self.generate_property(stub)?;
        self.schemata[schema].put(&name, stub);
        Ok(stub)
    }

    /// A schema's temporal extent: its own, or the first parent's that has one.
    fn temporal(&self, id: usize, start: bool) -> Vec<String> {
        let schema = &self.schemata[id];
        let own = schema.spec.temporal_extent.as_ref().map(|t| if start { &t.start } else { &t.end });
        if let Some(own) = own.filter(|names| !names.is_empty()) {
            return own.clone();
        }
        for extends in &schema.spec.extends {
            if let Some(&parent) = self.index.get(extends) {
                let inherited = self.temporal(parent, start);
                if !inherited.is_empty() {
                    return inherited;
                }
            }
        }
        Vec::new()
    }

    fn finish(self) -> Model {
        let props: Vec<Arc<Property>> = self.props.iter().map(|p| Arc::new(p.prop.clone())).collect();
        let names = |ids: &BTreeSet<usize>| ids.iter().map(|&i| self.schemata[i].name.clone()).collect();
        let mut schemata = HashMap::new();
        let mut order = Vec::new();
        for (id, build) in self.schemata.iter().enumerate() {
            let spec = &build.spec;
            let edge = spec.edge.as_ref();
            let edge_source = edge.and_then(|e| e.source.clone());
            let edge_target = edge.and_then(|e| e.target.clone());
            let is_abstract = spec.is_abstract.unwrap_or(false);
            let schema = Schema {
                name: build.name.clone(),
                label: build.label.clone(),
                plural: spec.plural.clone().unwrap_or_else(|| build.label.clone()),
                description: spec.description.clone(),
                is_abstract,
                hidden: spec.hidden.unwrap_or(false) && !is_abstract,
                generated: spec.generated.unwrap_or(false),
                matchable: spec.matchable.unwrap_or(true),
                deprecated: spec.deprecated.unwrap_or(false),
                featured: spec.featured.clone(),
                required: spec.required.clone(),
                caption: spec.caption.clone(),
                extends: names(&build.extends_done),
                schemata: names(&build.schemata),
                descendants: names(&build.descendants),
                edge: edge_source.is_some() && edge_target.is_some(),
                edge_source,
                edge_target,
                edge_directed: edge.and_then(|e| e.directed).unwrap_or(true),
                edge_caption: edge.map(|e| e.caption.clone()).unwrap_or_default(),
                edge_label: edge.and_then(|e| e.label.clone()).unwrap_or_else(|| build.label.clone()),
                temporal_start: self.temporal(id, true),
                temporal_end: self.temporal(id, false),
                order: build.order.clone(),
                properties: build
                    .properties
                    .iter()
                    .map(|(name, &p)| (name.clone(), Arc::clone(&props[p])))
                    .collect(),
            };
            order.push(build.name.clone());
            schemata.insert(build.name.clone(), schema);
        }
        let qnames =
            self.registered.iter().map(|&p| (props[p].qname.clone(), Arc::clone(&props[p]))).collect();
        Model { order, schemata, qnames }
    }
}
