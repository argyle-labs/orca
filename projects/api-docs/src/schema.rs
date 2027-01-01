use std::collections::{BTreeMap, BTreeSet};

use wire::json_schema::{InstanceType, JsonLiteral};

use crate::spec::{SpecNode, SpecSchema, SpecType};

const COMPONENT_PREFIXES: [&str; 2] = ["#/components/schemas/", "#/$defs/"];
const MAX_REF_HOPS: usize = 8;

pub(crate) struct SchemaField {
    pub(crate) name: String,
    pub(crate) kind: String,
    pub(crate) required: bool,
    pub(crate) description: String,
}

pub(crate) struct Schemas<'a> {
    components: &'a BTreeMap<String, SpecNode>,
}

fn object(node: &SpecNode) -> Option<&SpecSchema> {
    match node {
        SpecNode::Schema(object) => Some(object),
        SpecNode::Bool(_) => None,
    }
}

#[must_use]
pub(crate) fn ref_name(node: &SpecNode) -> Option<&str> {
    let reference = object(node)?.reference.as_deref()?;
    COMPONENT_PREFIXES
        .iter()
        .find_map(|prefix| reference.strip_prefix(prefix))
}

const fn instance_name(instance: InstanceType) -> &'static str {
    match instance {
        InstanceType::Null => "null",
        InstanceType::Boolean => "boolean",
        InstanceType::Object => "object",
        InstanceType::Array => "array",
        InstanceType::Number => "number",
        InstanceType::Integer => "integer",
        InstanceType::String => "string",
    }
}

fn literal(value: &JsonLiteral) -> String {
    match value {
        JsonLiteral::String(text) => text.clone(),
        JsonLiteral::Null => "null".to_owned(),
        JsonLiteral::Bool(flag) => flag.to_string(),
        JsonLiteral::Number(number) => number.to_string(),
        JsonLiteral::Array(_) | JsonLiteral::Object(_) => {
            serde_json::to_string(value).unwrap_or_default()
        }
    }
}

#[must_use]
pub(crate) fn cell(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace('|', "\\|")
}

fn joined(names: impl Iterator<Item = String>) -> String {
    let mut seen = BTreeSet::new();
    names
        .filter(|name| seen.insert(name.clone()))
        .collect::<Vec<_>>()
        .join(" or ")
}

fn variants(schema: &SpecSchema) -> impl Iterator<Item = &SpecNode> {
    schema.any_of.iter().chain(schema.one_of.iter()).flatten()
}

impl<'a> Schemas<'a> {
    #[must_use]
    pub(crate) const fn new(components: &'a BTreeMap<String, SpecNode>) -> Self {
        Self { components }
    }

    #[must_use]
    pub(crate) fn component(&self, name: &str) -> Option<&'a SpecNode> {
        self.components.get(name)
    }

    fn resolve<'n>(&self, mut node: &'n SpecNode) -> Option<&'n SpecSchema>
    where
        'a: 'n,
    {
        for _ in 0..MAX_REF_HOPS {
            match ref_name(node).and_then(|name| self.components.get(name)) {
                Some(target) => node = target,
                None => return object(node),
            }
        }
        object(node)
    }

    #[must_use]
    pub(crate) fn type_name(node: &SpecNode) -> String {
        let Some(schema) = object(node) else {
            return "any".to_owned();
        };
        if let Some(name) = ref_name(node) {
            return name.to_owned();
        }
        if let Some(value) = &schema.constant {
            return format!("\"{}\"", literal(value));
        }
        if schema.any_of.is_some() || schema.one_of.is_some() {
            return joined(variants(schema).map(Self::type_name));
        }
        if let Some([single]) = schema.all_of.as_deref() {
            return Self::type_name(single);
        }
        match &schema.instance {
            Some(SpecType::Single(InstanceType::Array)) => schema.items.as_ref().map_or_else(
                || "array".to_owned(),
                |item| format!("{}[]", Self::type_name(item)),
            ),
            Some(SpecType::Single(InstanceType::Object)) => match &schema.additional_properties {
                Some(value)
                    if matches!(**value, SpecNode::Schema(_)) && schema.properties.is_none() =>
                {
                    format!("map<string, {}>", Self::type_name(value))
                }
                _ => "object".to_owned(),
            },
            Some(SpecType::Single(instance)) => schema.format.as_ref().map_or_else(
                || instance_name(*instance).to_owned(),
                |format| format!("{} ({format})", instance_name(*instance)),
            ),
            Some(SpecType::Multi(instances)) => {
                joined(instances.iter().map(|i| instance_name(*i).to_owned()))
            }
            None if schema.properties.is_some() => "object".to_owned(),
            None => "any".to_owned(),
        }
    }

    fn enum_values(&self, node: &SpecNode) -> Vec<String> {
        let Some(schema) = self.resolve(node) else {
            return Vec::new();
        };
        if let Some(values) = &schema.values {
            return values.iter().map(literal).collect();
        }
        if let Some(item) = &schema.items {
            return self.enum_values(item);
        }
        let consts: Option<Vec<String>> = variants(schema)
            .map(|variant| object(variant)?.constant.as_ref().map(literal))
            .collect();
        match consts {
            Some(values) if !values.is_empty() => values,
            _ => variants(schema)
                .filter(|variant| ref_name(variant).is_some())
                .flat_map(|variant| self.enum_values(variant))
                .collect(),
        }
    }

    #[must_use]
    pub(crate) fn description(&self, node: &SpecNode) -> String {
        let own = object(node).and_then(|schema| schema.description.as_deref());
        let resolved = self
            .resolve(node)
            .and_then(|schema| schema.description.as_deref());
        let mut text = cell(own.or(resolved).unwrap_or_default());
        let values = self.enum_values(node);
        if !values.is_empty() {
            let listed: Vec<String> = values.iter().map(|value| format!("`{value}`")).collect();
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str("One of: ");
            text.push_str(&listed.join(", "));
            text.push('.');
        }
        text
    }

    fn collect(
        &self,
        node: &SpecNode,
        all_required: bool,
        fields: &mut BTreeMap<String, SchemaField>,
    ) {
        let Some(schema) = self.resolve(node) else {
            return;
        };
        let required: BTreeSet<&str> = schema
            .required
            .iter()
            .flatten()
            .map(String::as_str)
            .collect();
        for (name, field) in schema.properties.iter().flatten() {
            fields.entry(name.clone()).or_insert_with(|| SchemaField {
                name: name.clone(),
                kind: Self::type_name(field),
                required: all_required && required.contains(name.as_str()),
                description: self.description(field),
            });
        }
        for member in schema.all_of.iter().flatten() {
            self.collect(member, all_required, fields);
        }
        for variant in variants(schema) {
            self.collect(variant, false, fields);
        }
    }

    #[must_use]
    pub(crate) fn fields(&self, node: &SpecNode) -> Vec<SchemaField> {
        let mut fields = BTreeMap::new();
        self.collect(node, true, &mut fields);
        fields.into_values().collect()
    }

    fn field_refs(node: &SpecNode, into: &mut BTreeSet<String>) {
        if let Some(name) = ref_name(node) {
            into.insert(name.to_owned());
            return;
        }
        let Some(schema) = object(node) else {
            return;
        };
        if let Some(item) = &schema.items {
            Self::field_refs(item, into);
        }
        if let Some(value) = &schema.additional_properties {
            Self::field_refs(value, into);
        }
        for variant in variants(schema).chain(schema.all_of.iter().flatten()) {
            Self::field_refs(variant, into);
        }
    }

    #[must_use]
    pub(crate) fn referenced(&self, node: &SpecNode) -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        let Some(schema) = self.resolve(node) else {
            return names;
        };
        for field in schema.properties.iter().flatten().map(|(_, field)| field) {
            Self::field_refs(field, &mut names);
        }
        for member in variants(schema).chain(schema.all_of.iter().flatten()) {
            names.extend(self.referenced(member));
        }
        names
    }
}
