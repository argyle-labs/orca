use anyhow::Result;
use contract::OrcaError;
use schemars::JsonSchema;
use utils::json::{JsonRpcObject, JsonRpcValue, JsonSchemaDoc};

const DEFINITIONS: &str = "#/$defs/";

enum Scalar {
    Text,
    Integer,
    Number,
    Boolean,
    Choice(Vec<String>),
}

enum QueryType {
    One(Scalar),
    Many(Scalar),
}

pub(super) struct QuerySchema {
    pub(super) root: JsonSchemaDoc,
}

impl QuerySchema {
    pub(super) fn of<T: JsonSchema>() -> Self {
        Self {
            root: schemars::SchemaGenerator::default()
                .into_root_schema_for::<T>()
                .to_value(),
        }
    }

    pub(super) fn resolve<'s>(&'s self, mut schema: &'s JsonSchemaDoc) -> &'s JsonSchemaDoc {
        loop {
            let referenced = schema
                .get("$ref")
                .and_then(JsonSchemaDoc::as_str)
                .and_then(|reference| reference.strip_prefix(DEFINITIONS))
                .and_then(|name| self.root.get("$defs")?.get(name));
            if let Some(next) = referenced {
                schema = next;
                continue;
            }
            let only_branch = ["anyOf", "oneOf", "allOf"]
                .iter()
                .find_map(|key| schema.get(key).and_then(JsonSchemaDoc::as_array))
                .and_then(|branches| {
                    let mut live = branches
                        .iter()
                        .filter(|branch| primary_type(branch) != Some("null"));
                    live.next().filter(|_| live.next().is_none())
                });
            match only_branch {
                Some(next) => schema = next,
                None => return schema,
            }
        }
    }

    fn query_type(&self, key: &str) -> Option<QueryType> {
        let field = key
            .split('.')
            .try_fold(self.resolve(&self.root), |schema, segment| {
                schema
                    .get("properties")?
                    .get(segment)
                    .map(|field| self.resolve(field))
            })?;
        if primary_type(field) == Some("array") {
            return scalar(self.resolve(field.get("items")?)).map(QueryType::Many);
        }
        scalar(field).map(QueryType::One)
    }
}

fn primary_type(schema: &JsonSchemaDoc) -> Option<&str> {
    match schema.get("type")? {
        JsonSchemaDoc::String(name) => Some(name),
        JsonSchemaDoc::Array(names) => names
            .iter()
            .filter_map(JsonSchemaDoc::as_str)
            .find(|name| *name != "null"),
        JsonSchemaDoc::Null
        | JsonSchemaDoc::Bool(_)
        | JsonSchemaDoc::Number(_)
        | JsonSchemaDoc::Object(_) => None,
    }
}

fn choices(schema: &JsonSchemaDoc) -> Option<Vec<String>> {
    if let Some(value) = schema.get("const").and_then(JsonSchemaDoc::as_str) {
        return Some(vec![value.to_owned()]);
    }
    if let Some(values) = schema.get("enum").and_then(JsonSchemaDoc::as_array) {
        return values
            .iter()
            .map(|value| value.as_str().map(str::to_owned))
            .collect();
    }
    schema
        .get("oneOf")
        .and_then(JsonSchemaDoc::as_array)?
        .iter()
        .map(|variant| variant.get("const")?.as_str().map(str::to_owned))
        .collect()
}

fn scalar(schema: &JsonSchemaDoc) -> Option<Scalar> {
    if let Some(allowed) = choices(schema) {
        return Some(Scalar::Choice(allowed));
    }
    Some(match primary_type(schema)? {
        "string" => Scalar::Text,
        "integer" => Scalar::Integer,
        "number" => Scalar::Number,
        "boolean" => Scalar::Boolean,
        _ => return None,
    })
}

impl Scalar {
    fn decode(&self, key: &str, raw: &str) -> Result<JsonRpcValue> {
        let value = match self {
            Self::Text => Some(JsonRpcValue::from(raw)),
            Self::Choice(allowed) => allowed
                .iter()
                .any(|choice| choice == raw)
                .then(|| raw.into()),
            Self::Integer => raw
                .parse::<i64>()
                .map(JsonRpcValue::from)
                .ok()
                .or_else(|| raw.parse::<u64>().ok().map(JsonRpcValue::from)),
            Self::Number => raw
                .parse::<f64>()
                .ok()
                .and_then(serde_json::Number::from_f64)
                .map(JsonRpcValue::Number),
            Self::Boolean => raw.parse::<bool>().ok().map(JsonRpcValue::from),
        };
        value.ok_or_else(|| invalid(key, &format!("is `{raw}`, not {}", self.expected())))
    }

    fn expected(&self) -> String {
        match self {
            Self::Text => "a string".to_owned(),
            Self::Integer => "an integer".to_owned(),
            Self::Number => "a number".to_owned(),
            Self::Boolean => "`true` or `false`".to_owned(),
            Self::Choice(allowed) => format!("one of `{}`", allowed.join("`, `")),
        }
    }
}

fn invalid(key: &str, problem: &str) -> anyhow::Error {
    OrcaError::invalid(format!("the query parameter `{key}` {problem}"))
        .with_code(contract::ErrorCode::ArgsInvalid)
        .with_field(key)
        .into()
}

fn collides(args: &JsonRpcObject, key: &str) -> bool {
    let mut level = args;
    let mut segments = key.split('.').peekable();
    while let Some(segment) = segments.next() {
        match level.get(segment) {
            None => return false,
            Some(JsonRpcValue::Object(next)) if segments.peek().is_some() => level = next,
            Some(_) => return true,
        }
    }
    false
}

fn insert_at(args: &mut JsonRpcObject, key: &str, value: JsonRpcValue) {
    let (parents, leaf) = key.rsplit_once('.').unwrap_or(("", key));
    let mut level = args;
    for segment in parents.split('.').filter(|segment| !segment.is_empty()) {
        let next = level
            .entry(segment.to_owned())
            .or_insert_with(|| JsonRpcObject::new().into());
        let JsonRpcValue::Object(next) = next else {
            return;
        };
        level = next;
    }
    level.insert(leaf.to_owned(), value);
}

fn grouped(query: Vec<(String, String)>) -> Vec<(String, Vec<String>)> {
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for (key, raw) in query {
        match groups.iter_mut().find(|(seen, _)| *seen == key) {
            Some((_, raws)) => raws.push(raw),
            None => groups.push((key, vec![raw])),
        }
    }
    groups
}

fn raw(value: &JsonRpcValue) -> Option<String> {
    match value {
        JsonRpcValue::String(text) => Some(text.clone()),
        JsonRpcValue::Bool(_) | JsonRpcValue::Number(_) => Some(value.to_string()),
        JsonRpcValue::Null | JsonRpcValue::Array(_) | JsonRpcValue::Object(_) => None,
    }
}

fn encode_into(pairs: &mut Vec<(String, String)>, prefix: &str, level: &JsonRpcObject) {
    for (key, value) in level {
        let key = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        match value {
            JsonRpcValue::Object(next) => encode_into(pairs, &key, next),
            JsonRpcValue::Array(items) => {
                pairs.extend(items.iter().filter_map(raw).map(|text| (key.clone(), text)));
            }
            scalar @ (JsonRpcValue::Null
            | JsonRpcValue::Bool(_)
            | JsonRpcValue::Number(_)
            | JsonRpcValue::String(_)) => pairs.extend(raw(scalar).map(|text| (key, text))),
        }
    }
}

pub(super) fn encode(args: &JsonRpcObject) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    encode_into(&mut pairs, "", args);
    pairs
}

pub(super) fn merge<T: JsonSchema>(
    args: &mut JsonRpcObject,
    query: Vec<(String, String)>,
    reserved: Option<&str>,
) -> Result<()> {
    if query.is_empty() {
        return Ok(());
    }
    if let Some((key, _)) = query
        .iter()
        .find(|(key, _)| collides(args, key) || reserved == Some(key.as_str()))
    {
        return Err(OrcaError::invalid(format!(
            "the query parameter `{key}` collides with the path or the body"
        ))
        .with_code(contract::ErrorCode::ArgsConflict)
        .with_field(key)
        .into());
    }
    let schema = QuerySchema::of::<T>();
    for (key, raws) in grouped(query) {
        let query_type = if key == contract::plan::DRY_RUN_FIELD {
            Some(QueryType::One(Scalar::Boolean))
        } else {
            schema.query_type(&key)
        };
        let value = match query_type {
            None => return Err(invalid(&key, "is not a field of this operation")),
            Some(QueryType::One(scalar)) => match raws.as_slice() {
                [raw] => scalar.decode(&key, raw)?,
                _ => return Err(invalid(&key, "is given more than once")),
            },
            Some(QueryType::Many(scalar)) => JsonRpcValue::Array(
                raws.iter()
                    .map(|raw| scalar.decode(&key, raw))
                    .collect::<Result<_>>()?,
            ),
        };
        insert_at(args, &key, value);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use contract::channel::Channel;

    use super::*;

    #[orca_macros::object(description = "The deepest level.")]
    struct Leaf {
        level: u32,
        ratio: f64,
    }

    #[orca_macros::object(description = "The middle level.")]
    struct Middle {
        leaf: Leaf,
    }

    #[orca_macros::object(description = "Every kind of query field.")]
    struct Probe {
        #[orca(optional)]
        name: Option<String>,
        on: bool,
        channel: Channel,
        #[orca(default)]
        tags: Vec<String>,
        #[orca(default)]
        sizes: Vec<u32>,
        middle: Middle,
    }

    fn merged(query: &[(&str, &str)]) -> Result<JsonRpcObject> {
        let mut args = JsonRpcObject::new();
        let query = query
            .iter()
            .map(|(key, raw)| ((*key).to_owned(), (*raw).to_owned()))
            .collect();
        merge::<Probe>(&mut args, query, None).map(|()| args)
    }

    fn code(result: &Result<JsonRpcObject>) -> Option<String> {
        result
            .as_ref()
            .err()?
            .downcast_ref::<OrcaError>()
            .and_then(|e| e.code.as_ref().map(ToString::to_string))
    }

    #[test]
    fn each_value_is_decoded_as_its_field_type() {
        let args = merged(&[
            ("name", "42"),
            ("on", "true"),
            ("channel", "beta"),
            ("tags", "a"),
            ("tags", "b"),
            ("sizes", "3"),
            ("middle.leaf.level", "7"),
            ("middle.leaf.ratio", "0.5"),
            ("dryRun", "false"),
        ])
        .unwrap_or_default();
        assert_eq!(
            JsonRpcValue::Object(args),
            serde_json::json!({
                "name": "42",
                "on": true,
                "channel": "beta",
                "tags": ["a", "b"],
                "sizes": [3],
                "middle": { "leaf": { "level": 7, "ratio": 0.5 } },
                "dryRun": false,
            })
        );
    }

    #[test]
    fn a_value_that_does_not_fit_its_type_is_refused() {
        for query in [
            [("on", "yes")],
            [("middle.leaf.level", "seven")],
            [("channel", "nightly")],
            [("sizes", "-1.5")],
            [("middle", "{}")],
            [("missing", "x")],
        ] {
            assert_eq!(
                code(&merged(&query)).as_deref(),
                Some("args.invalid"),
                "{query:?}"
            );
        }
    }

    #[test]
    fn a_repeated_scalar_is_refused() {
        let result = merged(&[("on", "true"), ("on", "false")]);
        assert_eq!(code(&result).as_deref(), Some("args.invalid"));
    }

    #[test]
    fn a_nested_key_already_in_the_body_collides() {
        let mut args = JsonRpcObject::new();
        insert_at(&mut args, "middle.leaf.level", 1.into());
        let query = vec![("middle.leaf.level".to_owned(), "2".to_owned())];
        let err = merge::<Probe>(&mut args, query, None).err();
        let code = err
            .as_ref()
            .and_then(|e| e.downcast_ref::<OrcaError>())
            .and_then(|e| e.code.as_deref());
        assert_eq!(code, Some("args.conflict"));
    }
}
