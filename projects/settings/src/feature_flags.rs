use anyhow::Result;
use db::table::Table;
use utils::time::Timestamp;

#[orca::object(
    table = "feature_flags",
    index(name = "idx_feature_flags_uuidv7", columns = ["uuidv7"], unique),
    trigger(
        name = "feature_flags_uuidv7_autofill",
        sql = "CREATE TRIGGER feature_flags_uuidv7_autofill AFTER INSERT ON feature_flags WHEN NEW.uuidv7 IS NULL BEGIN UPDATE feature_flags SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid; END"
    )
)]
#[derive(Debug, Clone)]
pub struct FeatureFlagRow {
    #[orca(key)]
    pub name: String,
    pub enabled: bool,
    #[orca(default = now)]
    pub updated_at: Timestamp,
    pub uuidv7: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeatureFlag {
    UiEnabled,
    PublicSignup,
    UnrestrictedFiles,
}

impl FeatureFlag {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::UiEnabled => "ui.enabled",
            Self::PublicSignup => "auth.public_signup_enabled",
            Self::UnrestrictedFiles => "fs.allow_unrestricted",
        }
    }

    const fn unset(self) -> bool {
        matches!(self, Self::UiEnabled)
    }
}

type Flags = Table<FeatureFlagRow>;

#[must_use]
pub fn enabled(flag: FeatureFlag) -> bool {
    Flags::get(&flag.name())
        .ok()
        .flatten()
        .map_or_else(|| flag.unset(), |row| row.enabled)
}

pub fn set(flag: FeatureFlag, enabled: bool) -> Result<()> {
    let changes = FeatureFlagRowChanges {
        enabled: Some(enabled),
        updated_at: Some(utils::time::now()),
        ..FeatureFlagRowChanges::default()
    };
    if !Flags::update(&flag.name(), &changes)? {
        Flags::insert(&FeatureFlagRow {
            name: flag.name().to_owned(),
            enabled,
            updated_at: utils::time::now(),
            uuidv7: None,
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_lock_matches_the_declared_tables() {
        db::schema::check_drift(include_str!("../../../schema.lock")).unwrap();
    }

    #[test]
    fn flags_read_their_seeded_defaults_and_follow_a_set() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("orca.db"), || {
            drop(db::open_default().unwrap());
            assert!(enabled(FeatureFlag::UiEnabled));
            assert!(!enabled(FeatureFlag::PublicSignup));
            assert!(!enabled(FeatureFlag::UnrestrictedFiles));
            set(FeatureFlag::UnrestrictedFiles, true).unwrap();
            assert!(enabled(FeatureFlag::UnrestrictedFiles));
            set(FeatureFlag::UnrestrictedFiles, false).unwrap();
            assert!(!enabled(FeatureFlag::UnrestrictedFiles));
        });
    }
}
