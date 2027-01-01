#![expect(
    clippy::disallowed_types,
    reason = "secret args are found and swapped in the raw JSON args before the typed parse"
)]

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use utils::sync::LockExt;

use anyhow::Result;
use contract::SECRET_EXTENSION;
use contract::secret_arg::{SecretRefArg, SecretRefResolver};
use contract::{OrcaError, ToolCtx};
use serde_json::Value;

fn is_secret(property: &Value) -> bool {
    property.get(SECRET_EXTENSION) == Some(&Value::Bool(true))
}

fn secret_ref_branch() -> Value {
    let generator = schemars::generate::SchemaSettings::draft2020_12()
        .with(|s| s.inline_subschemas = true)
        .into_generator();
    let mut branch = generator.into_root_schema_for::<SecretRefArg>();
    branch.remove("$schema");
    branch.remove("title");
    branch.to_value()
}

pub fn advertise(mut schema: Value) -> Value {
    let Some(props) = schema.get_mut("properties").and_then(Value::as_object_mut) else {
        return schema;
    };
    for property in props.values_mut().filter(|p| is_secret(p)) {
        let mut plain = property.take();
        let description = plain.as_object_mut().and_then(|o| {
            o.remove(SECRET_EXTENSION);
            o.remove("description")
        });
        let mut wrapped = serde_json::json!({
            "anyOf": [plain, secret_ref_branch()],
            SECRET_EXTENSION: true,
        });
        if let (Some(d), Some(o)) = (description, wrapped.as_object_mut()) {
            o.insert("description".to_owned(), d);
        }
        *property = wrapped;
    }
    schema
}

type SecretFields = Arc<[String]>;

fn secret_fields(tool: &'static str, schema: impl FnOnce() -> Value) -> SecretFields {
    static CACHE: LazyLock<Mutex<HashMap<&'static str, SecretFields>>> =
        LazyLock::new(Default::default);
    let mut cache = CACHE.locked();
    Arc::clone(
        cache
            .entry(tool)
            .or_insert_with(|| fields_in(&schema()).cloned().collect()),
    )
}

fn fields_in(schema: &Value) -> impl Iterator<Item = &String> {
    schema
        .get("properties")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(_, p)| is_secret(p))
        .map(|(k, _)| k)
}

pub fn strip(schema: &Value, inputs: &mut Value) -> bool {
    let fields: Vec<&String> = fields_in(schema).collect();
    if let Some(obj) = inputs.as_object_mut() {
        for field in &fields {
            obj.remove(field.as_str());
        }
    }
    !fields.is_empty()
}

pub fn redact(tool: &'static str, schema: impl FnOnce() -> Value, inputs: &mut Value) {
    let fields = secret_fields(tool, schema);
    let Some(obj) = inputs.as_object_mut() else {
        return;
    };
    for field in fields.iter() {
        if let Some(v) = obj.get_mut(field).filter(|v| !v.is_null()) {
            *v = Value::String(scrub::REDACTED.to_owned());
        }
    }
}

pub async fn resolve(
    tool: &'static str,
    schema: impl FnOnce() -> Value,
    args: &mut Value,
    dry_run: bool,
    ctx: &ToolCtx,
) -> Result<()> {
    let fields = secret_fields(tool, schema);
    let Some(obj) = args.as_object_mut() else {
        return Ok(());
    };
    for field in fields.iter() {
        let Some(slot) = obj.get_mut(field).filter(|v| v.is_object()) else {
            continue;
        };
        let arg: SecretRefArg = serde_json::from_value(slot.take()).map_err(|e| {
            OrcaError::invalid(format!("invalid args for {tool}: `{field}`: {e}"))
                .with_code(contract::ErrorCode::ArgsInvalid)
                .with_field(field.clone())
        })?;
        if dry_run {
            *slot = Value::String(arg.secret_ref.to_string());
            continue;
        }
        let resolver = ctx.service::<Arc<dyn SecretRefResolver>>().map_err(|_| {
            OrcaError::unavailable(format!(
                "{tool}: `{field}` is a secret reference, but this host resolves none"
            ))
            .with_code(contract::ErrorCode::SecretsResolverMissing)
        })?;
        *slot = Value::String(resolver.resolve(&arg.secret_ref, ctx).await?);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn args_schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "name": { "type": "string" },
                "apiKey": { "type": ["string", "null"], "description": "The key.", SECRET_EXTENSION: true },
            }
        })
    }

    struct Echo;

    impl SecretRefResolver for Echo {
        fn resolve<'a>(
            &'a self,
            secret: &'a utils::secret::SecretRef,
            _ctx: &'a ToolCtx,
        ) -> contract::BoxFuture<'a, Result<String>> {
            Box::pin(async move { Ok(format!("value-of-{secret}")) })
        }
    }

    #[test]
    fn strip_drops_secret_fields_and_reports_whether_any_exist() {
        let mut inputs = json!({ "name": "n", "apiKey": "k" });
        assert!(strip(&args_schema(), &mut inputs));
        assert_eq!(inputs, json!({ "name": "n" }));
        let plain = json!({ "type": "object", "properties": { "name": { "type": "string" } } });
        assert!(!strip(&plain, &mut inputs));
        assert_eq!(inputs, json!({ "name": "n" }));
    }

    #[test]
    fn a_secret_field_also_accepts_a_reference() {
        let schema = advertise(args_schema());
        let key = &schema["properties"]["apiKey"];
        assert_eq!(key[SECRET_EXTENSION], true);
        assert_eq!(key["description"], "The key.");
        assert_eq!(key["anyOf"][0]["type"], json!(["string", "null"]));
        assert_eq!(key["anyOf"][1]["required"], json!(["secretRef"]));
        assert_eq!(
            key["anyOf"][1]["properties"]["secretRef"][utils::extension::REF_EXTENSION],
            "secret"
        );
        assert_eq!(schema["properties"]["name"], json!({ "type": "string" }));
    }

    #[tokio::test]
    async fn a_reference_is_resolved_before_the_verb_and_plaintext_passes() {
        let mut ctx = crate::test_ctx();
        let resolver: Arc<dyn SecretRefResolver> = Arc::new(Echo);
        ctx.register_service(resolver);
        let mut args = json!({ "name": "m", "apiKey": { "secretRef": "model.anthropic.key" } });
        resolve("secretargs.test.a", args_schema, &mut args, false, &ctx)
            .await
            .unwrap();
        assert_eq!(args["apiKey"], "value-of-model.anthropic.key");
        let mut plain = json!({ "apiKey": "sk-plain" });
        resolve("secretargs.test.a", args_schema, &mut plain, false, &ctx)
            .await
            .unwrap();
        assert_eq!(plain["apiKey"], "sk-plain");
    }

    #[tokio::test]
    async fn a_dry_run_never_resolves_a_reference() {
        let mut ctx = crate::test_ctx();
        let resolver: Arc<dyn SecretRefResolver> = Arc::new(Echo);
        ctx.register_service(resolver);
        let mut args = json!({ "apiKey": { "secretRef": "model.anthropic.key" } });
        resolve("secretargs.test.d", args_schema, &mut args, true, &ctx)
            .await
            .unwrap();
        assert_eq!(args["apiKey"], "model.anthropic.key");
    }

    #[test]
    fn plan_inputs_are_redacted_by_secret_field_not_key_name() {
        let mut inputs = json!({ "name": "m", "apiKey": "CANARY-PLAIN" });
        redact("secretargs.test.e", args_schema, &mut inputs);
        assert_eq!(inputs["apiKey"], scrub::REDACTED);
        assert_eq!(inputs["name"], "m");
    }

    #[tokio::test]
    async fn a_reference_without_a_resolver_is_refused() {
        let ctx = crate::test_ctx();
        let mut args = json!({ "apiKey": { "secretRef": "model.anthropic.key" } });
        let err = resolve("secretargs.test.b", args_schema, &mut args, false, &ctx)
            .await
            .unwrap_err();
        let oe = err.downcast_ref::<OrcaError>().unwrap();
        assert_eq!(oe.code.as_deref(), Some("secrets.resolver_missing"));
    }

    #[tokio::test]
    async fn a_malformed_reference_names_its_field() {
        let ctx = crate::test_ctx();
        let mut args = json!({ "apiKey": { "secretRef": "not a ref" } });
        let err = resolve("secretargs.test.c", args_schema, &mut args, false, &ctx)
            .await
            .unwrap_err();
        let oe = err.downcast_ref::<OrcaError>().unwrap();
        assert_eq!(oe.field.as_deref(), Some("apiKey"));
    }
}
