mod testprov {
    use plugin_toolkit::endpoint_resource;

    #[endpoint_resource(plugin = "testprov")]
    pub struct TestEndpoint {
        pub name: String,
        pub base_url: String,
        pub token_id: String,
        pub insecure: bool,
        pub enabled: bool,
    }
}

mod otherprov {
    use plugin_toolkit::endpoint_resource;

    #[endpoint_resource(plugin = "otherprov")]
    pub struct OtherEndpoint {
        pub name: String,
        pub base_url: String,
        pub enabled: bool,
    }
}

use testprov::EndpointRow;

fn mk(name: &str, url: &str, token: &str, insecure: bool) -> EndpointRow {
    EndpointRow {
        name: name.to_owned(),
        base_url: url.to_owned(),
        token_id: token.to_owned(),
        insecure,
        routes: utils::route::Routes::default(),
        enabled: true,
    }
}

#[test]
fn shared_mode_crud_is_provider_scoped_and_id_keyed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("shared.db");
    db::with_thread_db_path(&path, || {
        let conn = db::open_default().expect("open temp db");
        drop(conn);

        testprov::endpoint_db::insert(&mk("dunmo", "https://10.0.0.7:8006", "root@pam!orca", true))
            .expect("insert");

        otherprov::endpoint_db::insert(&otherprov::EndpointRow {
            name: "dunmo".to_owned(),
            base_url: "https://elsewhere".to_owned(),
            routes: utils::route::Routes::default(),
            enabled: true,
        })
        .expect("other insert");

        let ours = testprov::endpoint_db::list().expect("list");
        assert_eq!(ours.len(), 1, "testprov sees only its own row");
        assert_eq!(ours[0].name, "dunmo");
        assert_eq!(ours[0].token_id, "root@pam!orca");
        assert!(ours[0].insecure);
        assert_eq!(ours[0].base_url, "https://10.0.0.7:8006");

        let theirs = otherprov::endpoint_db::list().expect("other list");
        assert_eq!(theirs.len(), 1, "otherprov sees only its own row");
        assert_eq!(theirs[0].base_url, "https://elsewhere");

        assert!(testprov::endpoint_db::get("dunmo").expect("get").is_some());
        assert!(
            testprov::endpoint_db::get("nope")
                .expect("get missing")
                .is_none(),
            "unknown name is None"
        );

        let mut row = testprov::endpoint_db::get("dunmo")
            .expect("get")
            .expect("some");
        row.insecure = false;
        assert!(testprov::endpoint_db::update(&row).expect("update"));
        assert!(
            !testprov::endpoint_db::get("dunmo")
                .expect("get")
                .expect("some")
                .insecure
        );
        assert_eq!(otherprov::endpoint_db::list().expect("other list").len(), 1);

        assert!(testprov::endpoint_db::remove("dunmo").expect("remove"));
        assert!(testprov::endpoint_db::get("dunmo").expect("get").is_none());
        assert_eq!(
            otherprov::endpoint_db::list().expect("other list").len(),
            1,
            "removing testprov's row leaves otherprov's same-named row"
        );
    });
}

mod secretprov {
    use plugin_toolkit::endpoint_resource;

    #[endpoint_resource(plugin = "secretprov")]
    pub struct SecretEndpoint {
        pub name: String,
        pub url: String,
        pub username: String,
        pub port: Option<u32>,
        #[secret]
        pub password: Option<String>,
        pub enabled: bool,
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use plugin_toolkit::secrets;

        fn ctx() -> contract::ToolCtx {
            contract::ToolCtx::new(std::sync::Arc::new(contract::config::Config::isolated()))
        }

        fn rt() -> tokio::runtime::Runtime {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime")
        }

        fn create_args(name: &str, password: Option<&str>) -> SecretprovCreateArgs {
            SecretprovCreateArgs {
                name: name.to_owned(),
                url: "http://10.0.0.5:8080".to_owned(),
                username: "admin".to_owned(),
                port: Some(8080),
                password: password.map(str::to_owned),
                routes: Vec::new(),
            }
        }

        const KEY: &str = "secretprov.qb1.password";

        fn stored_secret(key: &str) -> Option<String> {
            secrets::get(key)
                .expect("get")
                .as_ref()
                .map(|s| s.expose_secret().clone())
        }

        #[test]
        fn secrets_stored_scoped_and_config_round_trips() {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join("secretprov.db");
            db::with_thread_db_path(&path, || {
                db::settings::set(
                    &db::open_default().expect("open temp db"),
                    &::secrets::ref_allowlist::setting("inline"),
                    "secretprov",
                )
                .expect("allow plaintext bootstrap");
                let ctx = ctx();
                let rt = rt();
                create_keeps_the_password_out_of_config(&rt, &ctx);
                update_rotates_only_the_password(&rt, &ctx);
                delete_removes_the_secret(&rt, &ctx);
                invalid_names_are_refused(&rt, &ctx);
            });
        }

        struct FakeVault;

        #[async_trait::async_trait]
        impl contract::secrets_backend::SecretsBackend for FakeVault {
            fn name(&self) -> &'static str {
                "e2e-vault"
            }
            async fn resolve(&self, ref_path: &str) -> anyhow::Result<String> {
                anyhow::ensure!(ref_path == "op://orca/x/y", "unknown ref {ref_path}");
                Ok("resolved-from-vault".to_owned())
            }
            async fn schemes(&self) -> Vec<String> {
                vec!["op".to_owned()]
            }
            async fn ref_scope(&self, ref_path: &str) -> anyhow::Result<Vec<String>> {
                Ok(ref_path.split('/').skip(2).map(str::to_owned).collect())
            }
        }

        #[test]
        fn a_reference_is_bound_and_resolves_without_storing_a_value() {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join("secretprov-ref.db");
            db::with_thread_db_path(&path, || {
                drop(db::open_default().expect("open temp db"));
                contract::secrets_backend::register_provider(std::sync::Arc::new(FakeVault))
                    .expect("register");
                let out = rt()
                    .block_on(secretprov_create(
                        create_args("qb2", Some("op://orca/x/y")),
                        &ctx(),
                    ))
                    .expect("create");
                assert!(out.endpoint.has_password);
                let conn = db::open_default().expect("open");
                let row = ::secrets::get(&conn, "secretprov.qb2.password")
                    .expect("row")
                    .expect("some");
                assert_eq!(row.backend, "e2e-vault");
                assert_eq!(row.ref_path, "op://orca/x/y");
                assert!(
                    ::secrets::read_inline_value(&conn, "secretprov.qb2.password")
                        .expect("inline")
                        .is_none()
                );
                let resolved =
                    secrets::resolve_scoped("secretprov", "qb2", "password").expect("resolve");
                assert_eq!(resolved.expose_secret(), "resolved-from-vault");
                assert!(contract::secrets_backend::deregister_provider("e2e-vault"));
            });
        }

        fn create_keeps_the_password_out_of_config(
            rt: &tokio::runtime::Runtime,
            ctx: &contract::ToolCtx,
        ) {
            let out = rt
                .block_on(secretprov_create(
                    create_args("qb1", Some("s3cret-one")),
                    ctx,
                ))
                .expect("create");
            assert_eq!(stored_secret(KEY).as_deref(), Some("s3cret-one"));
            assert!(out.endpoint.has_password);
            let json = serde_json::to_string(&out).expect("json");
            assert!(!json.contains("s3cret-one"));

            let row = endpoint_db::get("qb1").expect("get").expect("some");
            assert_eq!(row.url, "http://10.0.0.5:8080");
            assert_eq!(row.username, "admin");
            assert_eq!(row.port, Some(8080));
            assert_eq!(row.password, None);
            let cfg: String = db::open_default()
                .expect("open")
                .query_row("SELECT config FROM endpoints WHERE name = 'qb1'", [], |r| {
                    r.get(0)
                })
                .expect("config");
            assert!(!cfg.contains("s3cret-one"));
            assert!(!cfg.contains("password"));
        }

        fn update_rotates_only_the_password(rt: &tokio::runtime::Runtime, ctx: &contract::ToolCtx) {
            let upd = rt
                .block_on(secretprov_update(
                    SecretprovUpdateArgs {
                        name: "qb1".to_owned(),
                        password: Some("s3cret-two".to_owned()),
                        ..Default::default()
                    },
                    ctx,
                ))
                .expect("update");
            assert_eq!(upd.applied, vec!["password".to_owned()]);
            assert!(
                !serde_json::to_string(&upd)
                    .expect("json")
                    .contains("s3cret-two")
            );
            assert_eq!(stored_secret(KEY).as_deref(), Some("s3cret-two"));
            assert_eq!(
                endpoint_db::get("qb1")
                    .expect("get")
                    .expect("some")
                    .username,
                "admin"
            );
        }

        fn delete_removes_the_secret(rt: &tokio::runtime::Runtime, ctx: &contract::ToolCtx) {
            rt.block_on(secretprov_delete(
                SecretprovDeleteArgs {
                    name: "qb1".to_owned(),
                },
                ctx,
            ))
            .expect("delete");
            assert!(!secrets::exists(KEY).expect("exists"));
        }

        fn invalid_names_are_refused(rt: &tokio::runtime::Runtime, ctx: &contract::ToolCtx) {
            for bad in ["", "Qb", "a.b", "-x", "a\nb", &"a".repeat(65)] {
                assert!(
                    rt.block_on(secretprov_create(create_args(bad, Some("x")), ctx))
                        .is_err(),
                    "{bad:?} must be rejected"
                );
            }
            assert!(endpoint_db::list().expect("list").is_empty());

            let legacy = EndpointRow {
                name: "a.b".to_owned(),
                url: String::new(),
                username: String::new(),
                port: None,
                password: None,
                routes: utils::route::Routes::default(),
                enabled: true,
            };
            endpoint_db::insert(&legacy).expect("insert legacy");
            assert!(
                rt.block_on(secretprov_update(
                    SecretprovUpdateArgs {
                        name: "a.b".to_owned(),
                        password: Some("x".to_owned()),
                        ..Default::default()
                    },
                    ctx,
                ))
                .is_err()
            );
            assert!(!secrets::exists("secretprov.a.b.password").expect("exists"));
            assert!(endpoint_db::remove("a.b").expect("remove"));
        }
    }
}
