use std::collections::{BTreeMap, BTreeSet};

use dispatch::openapi::OpenApiToolRegistration;
use serde::de::IgnoredAny;

#[derive::orca_struct(
    deserialize_only,
    no_schema,
    default,
    no_clone,
    rename_all = "camelCase"
)]
struct ObjectSchema {
    #[orca(default)]
    properties: BTreeMap<String, Box<IgnoredAny>>,
    #[orca(default)]
    required: BTreeSet<String>,
    #[orca(default)]
    all_of: Vec<Self>,
}

impl ObjectSchema {
    fn fields(&self, out: &mut BTreeMap<String, bool>) {
        for name in self.properties.keys() {
            out.insert(name.clone(), self.required.contains(name));
        }
        for part in &self.all_of {
            part.fields(out);
        }
    }
}

fn leg_fields(tool: &str) -> BTreeMap<String, bool> {
    let entry = inventory::iter::<OpenApiToolRegistration>
        .into_iter()
        .find(|e| e.name == tool);
    assert!(entry.is_some(), "{tool} is registered");
    let mut fields = BTreeMap::new();
    if let Some(entry) = entry {
        let schema: serde_json::Result<ObjectSchema> =
            serde_json::from_value((entry.args_schema)());
        assert!(schema.is_ok(), "{tool} args schema decodes");
        if let Ok(schema) = schema {
            schema.fields(&mut fields);
        }
    }
    fields
}

#[test]
fn update_leg_args_only_ever_add_optional_fields() {
    let snapshot: BTreeMap<String, BTreeSet<String>> =
        serde_json::from_str(include_str!("../fixtures/update_leg_fields.json")).unwrap();
    for (tool, known) in &snapshot {
        let fields = leg_fields(tool);
        let names: BTreeSet<String> = fields.keys().cloned().collect();
        let gone: Vec<&String> = known.difference(&names).collect();
        assert!(
            gone.is_empty(),
            "{tool} dropped or renamed {gone:?}: older peers would be stranded. Add a \
             LegEncoding branch for the new shape, then update the snapshot to {names:?}"
        );
        let required_new: Vec<&String> = fields
            .iter()
            .filter(|(name, required)| **required && !known.contains(*name))
            .map(|(name, _)| name)
            .collect();
        assert!(
            required_new.is_empty(),
            "{tool} added required {required_new:?}: new fields must be optional"
        );
        assert_eq!(
            &names, known,
            "{tool} added optional fields; record them in the snapshot"
        );
    }
}
