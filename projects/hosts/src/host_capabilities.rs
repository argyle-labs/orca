use anyhow::Result;
use db::schema::{Column, ColumnKind};
use db::table::Table;

#[orca::object(copy, eq, no_schema, rename_all = "lowercase")]
pub enum CapabilityState {
    Available,
    Absent,
    Disabled,
}

impl Column for CapabilityState {
    const KIND: ColumnKind = ColumnKind::Text;
}

#[orca::object(table = "host_capabilities")]
#[derive(Debug, Clone)]
pub struct HostCapability {
    #[orca(key)]
    pub provider: String,
    pub state: CapabilityState,
    pub last_probed: i64,
    pub reason: Option<String>,
    pub detail: Option<String>,
}

pub fn upsert(row: &HostCapability) -> Result<()> {
    Table::<HostCapability>::upsert(row)
}

pub fn get(provider: &str) -> Result<Option<HostCapability>> {
    Table::<HostCapability>::get(provider)
}

pub fn list_all() -> Result<Vec<HostCapability>> {
    let mut rows = Table::<HostCapability>::all()?;
    rows.sort_by(|a, b| a.provider.cmp(&b.provider));
    Ok(rows)
}

pub fn delete(provider: &str) -> Result<bool> {
    Table::<HostCapability>::delete(provider)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capability(provider: &str, state: CapabilityState, detail: Option<&str>) -> HostCapability {
        HostCapability {
            provider: provider.into(),
            state,
            last_probed: 1,
            reason: None,
            detail: detail.map(Into::into),
        }
    }

    fn in_scratch_db(f: impl FnOnce()) {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("orca.db"), f);
    }

    #[test]
    fn upsert_get_list_delete() {
        in_scratch_db(|| {
            upsert(&capability(
                "docker",
                CapabilityState::Available,
                Some("v1"),
            ))
            .unwrap();
            upsert(&capability("docker", CapabilityState::Absent, None)).unwrap();
            let got = get("docker").unwrap().unwrap();
            assert_eq!(got.state, CapabilityState::Absent);
            assert!(got.detail.is_none());

            for p in ["proxmox", "unraid"] {
                upsert(&capability(p, CapabilityState::Disabled, None)).unwrap();
            }
            let names: Vec<_> = list_all()
                .unwrap()
                .into_iter()
                .map(|r| r.provider)
                .collect();
            assert_eq!(names, ["docker", "proxmox", "unraid"]);

            assert!(delete("docker").unwrap());
            assert!(get("docker").unwrap().is_none());
            assert!(!delete("docker").unwrap());
        });
    }

    #[test]
    fn parse_round_trips() {
        for s in ["available", "absent", "disabled"] {
            assert_eq!(CapabilityState::parse(s).unwrap().as_str(), s);
        }
        assert!(CapabilityState::parse("wat").is_err());
    }
}
