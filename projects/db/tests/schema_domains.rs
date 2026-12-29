const ROSTER_VERSIONS: [i64; 4] = [
    20_260_729_000_000,
    20_260_803_000_025,
    20_260_818_000_001,
    20_261_013_000_000,
];

#[test]
fn an_existing_database_migrates_through_the_roster_versions() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    db::with_thread_db_path(&dir.path().join("orca.db"), || {
        let registered = db::migration_domains()?;
        assert!(
            ROSTER_VERSIONS
                .iter()
                .all(|v| registered.contains(&(*v, "db")))
        );
        let [.., latest_roster] = ROSTER_VERSIONS;
        let newer = registered
            .iter()
            .filter(|(v, _)| *v >= latest_roster)
            .count();
        db::admin::migrate(db::MigrateDirection::Down, newer)?;
        let existing = db::admin::schema_fingerprint()?.applied;
        assert!(!existing.contains(&latest_roster));
        db::admin::migrate(db::MigrateDirection::Up, usize::MAX)?;
        let migrated = db::admin::schema_fingerprint()?.applied;
        let expected: Vec<i64> = registered.iter().map(|(v, _)| *v).collect();
        assert_eq!(migrated, expected);
        Ok(())
    })
}
