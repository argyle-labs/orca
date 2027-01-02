use std::os::unix::net::UnixStream;
use std::sync::Arc;

use plugin_loader::capability::CAPABILITIES;
use plugin_loader::supervisor::{CapCaller, handshake, invoke_on};
use plugin_toolkit::contract::config::OrcaEnv;
use plugin_toolkit::instances::{InstanceConfig, PluginInstance, instances};
use plugin_toolkit::plugin::PluginServer;
use plugin_toolkit::tool_manifest::minimal_ctx;
use plugin_toolkit::tool_registry::{INVENTORY_DISPATCHER, ToolDispatcher};
use secrets::holders;
use secrets::sources::DeclaredSource;
use secrets::vault_policy::{self, VaultPolicy};
use utils::json::JsonRpcValue;

use super::tests::{ctx, draft, in_db};
use super::*;

const VALUE: &str = "hunter2-Zq81";
const OP: &str = "alpha.__backend.reader.secret";

#[orca::object]
struct AlphaConfig {
    url: String,
}

impl InstanceConfig for AlphaConfig {
    const PLUGIN: &'static str = "alpha";
}

fn instance_held_by_plugin(id: &str) -> Result<PluginInstance<AlphaConfig>> {
    let mut ctx = minimal_ctx(OrcaEnv::default());
    ctx.set_plugin_principal(AlphaConfig::PLUGIN);
    Ok(instances::<AlphaConfig>(&ctx)?
        .into_iter()
        .find(|i| i.id == id)
        .unwrap_or_else(|| PluginInstance {
            id: id.to_owned(),
            name: "not-mine".to_owned(),
            config: AlphaConfig { url: String::new() },
            secrets: BTreeMap::new(),
            enabled: true,
        }))
}

fn read_in_plugin(args: &JsonRpcValue) -> Result<JsonRpcValue> {
    let text = |field: &str| args.get(field).and_then(JsonRpcValue::as_str).unwrap_or("");
    let instance = instance_held_by_plugin(text("id"))?;
    if text("call") == "optional" {
        let value = instance.optional_secret(text("key"))?;
        return Ok(serde_json::json!(value.is_some()));
    }
    let value = instance.secret(text("key"))?;
    assert!(!format!("{value:?} {instance:?}").contains(VALUE));
    Ok(serde_json::json!(value.expose_secret() == VALUE))
}

static NO_TOOLS: ToolDispatcher = ToolDispatcher {
    tool_manifest_json: || "[]".to_owned(),
    ..INVENTORY_DISPATCHER
};

fn call_plugin(call: &str, id: &str, key: &str) -> Result<JsonRpcValue> {
    let (plugin_end, mut orca_end) = UnixStream::pair()?;
    let plugin = std::thread::spawn(move || {
        let spec = PluginServer::named("alpha", "0.1.0")
            .backend(
                plugin_toolkit::abi::BackendDef {
                    domain: "alpha".to_owned(),
                    name: "reader".to_owned(),
                    invoke_prefix: "alpha.__backend.reader".to_owned(),
                    ..Default::default()
                },
                Box::new(|tool, args| {
                    (tool == OP).then(|| {
                        read_in_plugin(&args).map_err(|e| JsonRpcValue::String(format!("{e:#}")))
                    })
                }),
            )
            .into_spec(&NO_TOOLS)?;
        plugin_toolkit::serve::serve_on(plugin_end, spec)
    });
    handshake(&mut orca_end, CAPABILITIES)?;
    let out = invoke_on(
        &mut orca_end,
        1,
        OP,
        serde_json::json!({ "call": call, "id": id, "key": key }),
        CapCaller {
            principal: "alpha",
            inv: None,
            idle: std::time::Duration::from_secs(20),
        },
    );
    drop(orca_end);
    plugin.join().expect("plugin thread")?;
    out
}

fn read(id: &Id, key: &str) -> Result<bool> {
    Ok(serde_json::from_value(call_plugin(
        "required",
        id.as_str(),
        key,
    )?)?)
}

fn audited_failure(id: &str, key: &str) -> (String, String) {
    let sink = utils::shared_buffer::SharedBuffer::default();
    let outcome = scrub::sink::within(scrub::sink::capture(&sink), || {
        call_plugin("required", id, key)
    });
    let error = format!("{:#}", outcome.expect_err("the read must fail"));
    let log = sink.contents();
    assert!(
        !error.contains(VALUE) && !log.contains(VALUE),
        "{error}\n{log}"
    );
    (error, log)
}

fn refused(id: &str, key: &str) -> String {
    let (error, log) = audited_failure(id, key);
    assert!(
        error.contains("orca refused to read") && error.contains(&format!("`{key}`")),
        "{error}"
    );
    assert!(log.contains("authorization refused"), "{log}");
    log
}

fn reference(source: Option<&str>, path: &str) -> SecretRefDecl {
    serde_json::from_value(serde_json::json!({ "source": source, "path": path })).unwrap()
}

fn with_secret(reference: SecretRefDecl) -> InstanceDraft {
    let config = serde_json::json!({ "url": "https://example.test" });
    InstanceDraft {
        secrets: InstanceSecrets::from([("password".to_owned(), reference)]),
        ..draft("alpha", "main", config)
    }
}

async fn create(draft: InstanceDraft) -> Result<Instance> {
    match Instance::create(draft, &ctx()).await? {
        Mutation::Applied { value } => Ok(value),
        Mutation::Plan { .. } | Mutation::Unknown => anyhow::bail!("expected an applied create"),
    }
}

async fn instance_with(reference: SecretRefDecl) -> Instance {
    create(with_secret(reference)).await.unwrap()
}

fn store_named(name: &str, backend: &str, ref_path: &str) {
    db::pool::Db::process()
        .write(|conn| {
            secrets::upsert(conn, name, backend, ref_path, None)?;
            if backend == "inline" {
                secrets::write_inline_value(conn, name, VALUE)?;
            }
            Ok(())
        })
        .unwrap();
}

struct Vault(&'static str);

#[async_trait::async_trait]
impl contract::secrets_backend::SecretsBackend for Vault {
    fn name(&self) -> &str {
        self.0
    }

    async fn resolve(&self, ref_path: &str) -> Result<String> {
        if ref_path == format!("{}/alpha/password", self.0) {
            return Ok(VALUE.to_owned());
        }
        anyhow::bail!("connection refused")
    }
}

fn register(name: &'static str) {
    contract::secrets_backend::register_provider(Arc::new(Vault(name))).unwrap();
}

#[test]
fn a_plugin_reads_its_named_secret_through_the_local_source() {
    in_db(async || {
        store_named("alpha.main.password", "inline", "");
        for source in [None, Some("local")] {
            let made = instance_with(reference(source, "alpha/main/password")).await;
            assert!(read(&made.id, "password").unwrap(), "{source:?}");
            drop(
                Instance::delete(InstanceKey { id: made.id }, &ctx())
                    .await
                    .unwrap(),
            );
        }
    });
}

#[test]
fn a_named_secret_held_by_an_external_backend_is_read_through_the_local_source() {
    in_db(async || {
        register("named-vault");
        store_named(
            "alpha.main.password",
            "named-vault",
            "named-vault/alpha/password",
        );
        let made = instance_with(reference(Some("local"), "alpha/main/password")).await;
        assert!(read(&made.id, "password").unwrap());
        vault_policy::store("named-vault", &[policy("named-vault", "beta")]).unwrap();
        let log = refused(made.id.as_str(), "password");
        assert!(log.contains("may not resolve from vault"), "{log}");
    });
}

fn policy(vault: &str, domain: &str) -> VaultPolicy {
    VaultPolicy {
        vault: vault.parse().unwrap(),
        domains: vec![domain.parse().unwrap()],
    }
}

#[test]
fn the_named_source_decides_which_backend_is_read() {
    in_db(async || {
        register("vault-a");
        register("vault-b");
        let made = instance_with(reference(Some("vault-a"), "vault-a/alpha/password")).await;
        assert!(read(&made.id, "password").unwrap());
        let changes = InstanceChanges {
            secrets: Some(InstanceSecrets::from([(
                "password".to_owned(),
                reference(Some("vault-b"), "vault-a/alpha/password"),
            )])),
            ..InstanceChanges::default()
        };
        let key = InstanceKey {
            id: made.id.clone(),
        };
        drop(Instance::patch(key, changes, &ctx()).await.unwrap());
        let (error, log) = audited_failure(made.id.as_str(), "password");
        assert!(
            error.contains("`password` secret of instance `main` is unreadable")
                && error.contains("source vault-b"),
            "{error}"
        );
        assert!(log.contains("connection refused"), "{log}");
    });
}

fn declared(name: &str, default: bool, fallback: Option<&str>) -> DeclaredSource {
    DeclaredSource {
        name: name.to_owned(),
        plugin: name.to_owned(),
        default,
        fallback: fallback.map(str::to_owned),
    }
}

#[test]
fn an_unreadable_source_falls_back_and_a_refused_one_does_not() {
    in_db(async || {
        register("primary");
        register("spare");
        secrets::sources::install_catalog(Arc::new(|| {
            Ok(Some(vec![
                declared("primary", true, Some("spare")),
                declared("spare", false, None),
            ]))
        }));
        let made = instance_with(reference(None, "spare/alpha/password")).await;
        assert!(read(&made.id, "password").unwrap());
        vault_policy::store("primary", &[policy("spare", "beta")]).unwrap();
        refused(made.id.as_str(), "password");
        assert!(
            create(with_secret(reference(Some("ghost"), "a/b/c")))
                .await
                .is_err()
        );
    });
}

#[test]
fn a_vault_this_system_does_not_hold_stays_unreadable() {
    in_db(async || {
        register("held");
        db::pool::Db::process()
            .write(|conn| {
                conn.execute(
                    "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, 'here')",
                    [db::config_store::LOCAL_SYSTEM_ID_SETTING],
                )?;
                Ok(())
            })
            .unwrap();
        let made = instance_with(reference(Some("held"), "held/alpha/password")).await;
        assert!(read(&made.id, "password").unwrap());
        holders::attest("elsewhere", true, "isolated").unwrap();
        holders::declare(&"held".parse().unwrap(), "held", "elsewhere").unwrap();
        let (error, log) = audited_failure(made.id.as_str(), "password");
        assert!(error.contains("is unreadable"), "{error}");
        assert!(log.contains("does not hold vault"), "{log}");
    });
}

#[test]
fn a_foreign_disabled_or_unknown_instance_is_refused() {
    in_db(async || {
        store_named("alpha.main.password", "inline", "");
        store_named("beta.two.password", "inline", "");
        let mine = instance_with(reference(None, "alpha/main/password")).await;
        let config = serde_json::json!({ "url": "https://example.test" });
        let foreign = create(InstanceDraft {
            secrets: InstanceSecrets::from([(
                "password".to_owned(),
                reference(None, "beta/two/password"),
            )]),
            ..draft("beta", "two", config)
        })
        .await
        .unwrap();
        for id in [foreign.id.as_str(), "no-such-id", ""] {
            let log = refused(id, "password");
            assert!(log.contains("no instance with that id"), "{log}");
        }
        let off = InstanceChanges {
            enabled: Some(false),
            ..InstanceChanges::default()
        };
        let key = InstanceKey {
            id: mine.id.clone(),
        };
        drop(Instance::patch(key, off, &ctx()).await.unwrap());
        let log = refused(mine.id.as_str(), "password");
        assert!(log.contains("the instance is disabled"), "{log}");
    });
}

#[test]
fn an_unknown_key_is_missing_when_required_and_absent_when_optional() {
    in_db(async || {
        store_named("alpha.main.password", "inline", "");
        let made = instance_with(reference(None, "alpha/main/password")).await;
        let (error, _) = audited_failure(made.id.as_str(), "token");
        assert!(
            error.contains("instance `main` has no `token` secret"),
            "{error}"
        );
        let optional = |key| call_plugin("optional", made.id.as_str(), key).unwrap();
        assert_eq!(optional("token"), serde_json::json!(false));
        assert_eq!(optional("password"), serde_json::json!(true));
    });
}

#[test]
fn a_local_reference_names_only_the_instances_own_plugin() {
    in_db(async || {
        for path in ["beta/two/password", "orca/main/token", "alpha.x/main/token"] {
            for source in [None, Some("local"), Some("inline")] {
                let refused = create(with_secret(reference(source, path))).await;
                let error = refused.unwrap_err().to_string();
                assert!(error.contains("alpha/<instance>/<field>"), "{error}");
            }
        }
        let made = instance_with(reference(None, "alpha/main/password")).await;
        let changes = InstanceChanges {
            secrets: Some(InstanceSecrets::from([(
                "password".to_owned(),
                reference(None, "beta/two/password"),
            )])),
            ..InstanceChanges::default()
        };
        let key = InstanceKey {
            id: made.id.clone(),
        };
        assert!(Instance::patch(key, changes, &ctx()).await.is_err());
    });
}

#[test]
fn a_stored_reference_to_another_plugins_secret_is_still_refused_when_read() {
    in_db(async || {
        store_named("beta.two.password", "inline", "");
        let made = instance_with(reference(None, "alpha/main/password")).await;
        let mut row = row_of(&made).unwrap();
        row.secrets = r#"{"password":{"path":"beta/two/password"}}"#.to_owned();
        Consistent::<InstanceRow>::update(&row)
            .unwrap()
            .require("stored")
            .unwrap();
        let log = refused(made.id.as_str(), "password");
        assert!(
            log.contains("outside its namespace and not granted"),
            "{log}"
        );
    });
}
