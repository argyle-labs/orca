use contract::api::Mutation;
use contract::plan::{FieldChange, PlannedChange};
use contract::resource::{Method, Resource};
use contract::{SECRET_EXTENSION, ToolCtx};
use utils::json::{JsonRpcObject, JsonRpcValue, JsonSchemaDoc};

use super::query::QuerySchema;
use super::{ID_FIELD, keyed_id};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Omitted {
    Kept,
    Cleared,
}

#[derive(Debug)]
pub(super) struct EditTarget {
    id: String,
    item: Option<JsonRpcValue>,
    revision: Option<String>,
}

fn field_names(schema: &QuerySchema) -> Vec<&str> {
    properties(schema, &schema.root)
        .map(|(name, _)| name)
        .collect()
}

fn properties<'s>(
    schema: &'s QuerySchema,
    of: &'s JsonSchemaDoc,
) -> impl Iterator<Item = (&'s str, &'s JsonSchemaDoc)> {
    schema
        .resolve(of)
        .get("properties")
        .and_then(JsonSchemaDoc::as_object)
        .into_iter()
        .flatten()
        .map(|(name, field)| (name.as_str(), field))
}

fn revision_of<R: Resource>(item: &JsonRpcValue) -> Option<String> {
    let changes = QuerySchema::of::<R::Changes>();
    let draft = QuerySchema::of::<R::Draft>();
    let mut names = field_names(&changes);
    names.extend(field_names(&draft));
    names.sort_unstable();
    names.dedup();
    let settable: Vec<(&str, &JsonRpcValue)> = names
        .into_iter()
        .filter_map(|name| Some((name, item.get(name)?)))
        .collect();
    let text = serde_json::to_string(&settable).ok()?;
    Some(utils::hash::sha256_hex(text.as_bytes()))
}

impl EditTarget {
    pub(super) async fn read<R: Resource>(key: &JsonRpcValue, ctx: &ToolCtx) -> Self {
        let item = match serde_json::from_value::<R::Key>(key.clone()) {
            Ok(key) if R::declares(Method::Get) => R::get(key, ctx).await.ok(),
            Ok(_) | Err(_) => None,
        };
        let item = item.and_then(|item| serde_json::to_value(item).ok());
        Self {
            id: keyed_id(key),
            revision: item.as_ref().and_then(revision_of::<R>),
            item,
        }
    }

    pub(super) async fn by_id<R: Resource>(id: &str, ctx: &ToolCtx) -> Self {
        let key = JsonRpcObject::from_iter([(ID_FIELD.to_owned(), id.into())]);
        Self::read::<R>(&key.into(), ctx).await
    }

    pub(super) fn into_revision(self) -> Option<String> {
        self.revision
    }

    pub(super) fn change<R: Resource>(&self, fields: Vec<FieldChange>) -> PlannedChange {
        let target = if self.id.is_empty() {
            R::NAME.to_owned()
        } else {
            format!("{}/{}", R::NAME, self.id)
        };
        PlannedChange::new(target, "patch").with_fields(fields)
    }

    pub(super) fn fields<C: schemars::JsonSchema + serde::Serialize>(
        &self,
        changes: &C,
        omitted: Omitted,
    ) -> Vec<FieldChange> {
        let schema = QuerySchema::of::<C>();
        let after = serde_json::to_value(changes).unwrap_or_default();
        FieldComparison {
            schema: &schema,
            omitted,
        }
        .compare(&schema.root, "", self.item.as_ref(), &after)
    }

    pub(super) fn describe<R: Resource>(
        self,
        mutation: Mutation<R::Item>,
        fields: Vec<FieldChange>,
    ) -> Mutation<R::Item> {
        let Mutation::Plan { mut plan } = mutation else {
            return mutation;
        };
        if !fields.is_empty() {
            match plan.changes.as_mut_slice() {
                [only] => only.fields = fields,
                _ => plan.changes.insert(0, self.change::<R>(fields)),
            }
        }
        plan.revision = self.revision;
        Mutation::Plan { plan }
    }
}

struct FieldComparison<'s> {
    schema: &'s QuerySchema,
    omitted: Omitted,
}

impl FieldComparison<'_> {
    fn is_secret(&self, field: &JsonSchemaDoc) -> bool {
        let marked = |schema: &JsonSchemaDoc| {
            schema.get(SECRET_EXTENSION) == Some(&JsonSchemaDoc::Bool(true))
        };
        let resolved = self.schema.resolve(field);
        marked(field)
            || marked(resolved)
            || resolved
                .get("items")
                .is_some_and(crate::erased::carries_secret)
    }

    fn compare(
        &self,
        of: &JsonSchemaDoc,
        prefix: &str,
        before: Option<&JsonRpcValue>,
        after: &JsonRpcValue,
    ) -> Vec<FieldChange> {
        let mut fields = Vec::new();
        for (name, field) in properties(self.schema, of) {
            let path = if prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix}.{name}")
            };
            let was = before.and_then(|item| item.get(name));
            let next = after.get(name).filter(|value| !value.is_null());
            if next.is_none() && self.omitted == Omitted::Kept {
                continue;
            }
            if self.is_secret(field) {
                if next.is_some_and(|value| !is_blank(value)) {
                    fields.push(FieldChange::secret(path));
                }
                continue;
            }
            match next {
                Some(next)
                    if next.is_object() && properties(self.schema, field).next().is_some() =>
                {
                    fields.extend(self.compare(field, &path, was, next));
                }
                _ if same(was, next) => {}
                _ => fields.push(FieldChange::new(path, was.cloned(), next.cloned())),
            }
        }
        fields
    }
}

fn is_blank(value: &JsonRpcValue) -> bool {
    match value {
        JsonRpcValue::Null => true,
        JsonRpcValue::String(text) => text.is_empty(),
        JsonRpcValue::Array(items) => items.is_empty(),
        JsonRpcValue::Object(fields) => fields.is_empty(),
        JsonRpcValue::Bool(_) | JsonRpcValue::Number(_) => false,
    }
}

fn same(was: Option<&JsonRpcValue>, next: Option<&JsonRpcValue>) -> bool {
    was.filter(|value| !is_blank(value)) == next.filter(|value| !is_blank(value))
}
