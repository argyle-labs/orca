use db::ports::{PortsRow, read_row, resolve_uncached, write_row};

fn with_db(f: impl FnOnce(&rusqlite::Connection)) -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    db::with_thread_db_path(&dir.path().join("orca.db"), || {
        f(&db::open_default()?);
        Ok(())
    })
}

const fn ports(http: Option<u16>, https: Option<u16>, mesh: Option<u16>) -> PortsRow {
    PortsRow { http, https, mesh }
}

#[test]
fn a_partial_ports_write_keeps_the_fields_it_omits() {
    with_db(|conn| {
        write_row(
            conn,
            "testhost",
            ports(Some(18000), Some(18443), Some(18002)),
        )
        .unwrap();
        write_row(conn, "testhost", ports(None, None, Some(19002))).unwrap();
        let row = read_row(conn).unwrap().unwrap();
        assert_eq!(
            (row.http, row.https, row.mesh),
            (Some(18000), Some(18443), Some(19002))
        );
    })
    .unwrap();
}

#[test]
fn the_stored_ports_override_defaults_and_the_env_overrides_them() {
    with_db(|conn| {
        write_row(conn, "testhost", ports(Some(18000), None, None)).unwrap();
        assert_eq!(
            resolve_uncached(conn, &contract::config::OrcaEnv::default())
                .unwrap()
                .http,
            18000
        );
        let env = contract::config::OrcaEnv {
            http_port: Some(19000),
            ..Default::default()
        };
        assert_eq!(resolve_uncached(conn, &env).unwrap().http, 19000);
    })
    .unwrap();
}

#[test]
fn a_malformed_ports_row_errors_loudly() {
    with_db(|conn| {
        config_store::set(
            "testhost",
            config_store::RowKey {
                host_owner: "testhost",
                noun: "ports",
                name: "rest",
            },
            r#"{"http":"not-a-number"}"#,
            "test",
        )
        .unwrap();
        assert!(read_row(conn).is_err());
    })
    .unwrap();
}
