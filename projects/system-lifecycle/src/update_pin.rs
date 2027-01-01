use anyhow::Result;
use system::system_id::SystemId;

const SYSTEM_PINS: PinStore = PinStore { noun: "update_pin" };
pub(crate) const FLEET_SCOPE: &str = "fleet";

#[orca::object(no_schema, verbatim, no_clone, no_debug)]
struct PinValue {
    version: Option<String>,
}

#[orca::object(verbatim, no_clone)]
pub struct UpdatePin {
    #[orca(description = "`fleet` for the fleet-wide pin, otherwise the pinned system's id.")]
    pub scope: String,
    #[orca(description = "The version the scope is held at.")]
    pub version: String,
}

pub(crate) fn scope_of(id: Option<&SystemId>) -> String {
    id.map_or_else(|| FLEET_SCOPE.to_owned(), ToString::to_string)
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct PinStore {
    pub(crate) noun: &'static str,
}

impl PinStore {
    pub(crate) fn held(self) -> Result<Vec<UpdatePin>> {
        let newest = db::pool::Db::process()
            .read(|c| db::config_store::newest_per_name::<PinValue>(c, self.noun))?;
        let mut pins: Vec<UpdatePin> = newest
            .into_iter()
            .filter_map(|(scope, pin)| pin.version.map(|version| UpdatePin { scope, version }))
            .collect();
        pins.sort_by(|a, b| a.scope.cmp(&b.scope));
        Ok(pins)
    }

    pub(crate) fn set(self, name: &str, version: &str, id: Option<&SystemId>) -> Result<()> {
        let version = parse_version(version)?;
        require_known_system(id)?;
        self.record(name, Some(version))
    }

    pub(crate) fn clear(self, name: &str, id: Option<&SystemId>) -> Result<()> {
        require_known_system(id)?;
        self.record(name, None)
    }

    fn record(self, name: &str, version: Option<String>) -> Result<()> {
        db::pool::Db::process()
            .write(|c| db::config_store::set_local(c, self.noun, name, &PinValue { version }))
    }
}

#[derive(Debug)]
pub struct PinTable(Vec<UpdatePin>);

impl PinTable {
    pub fn load() -> Result<Self> {
        SYSTEM_PINS.held().map(Self)
    }

    #[must_use]
    pub fn of(&self, system_id: &str) -> Option<&str> {
        let held = |scope: &str| self.0.iter().find(|p| p.scope == scope);
        held(system_id)
            .or_else(|| held(FLEET_SCOPE))
            .map(|p| p.version.as_str())
    }
}

pub fn pin_for(system_id: &str) -> Result<Option<String>> {
    Ok(PinTable::load()?.of(system_id).map(str::to_owned))
}

fn require_known_system(id: Option<&SystemId>) -> Result<()> {
    let Some(id) = id else {
        return Ok(());
    };
    let wanted = id.to_string();
    let known = db::pool::Db::process().read(|c| {
        let peers = db::mesh::list_peers(c)?;
        Ok(
            db::config_store::local_system_id(c).eq_ignore_ascii_case(&wanted)
                || peers
                    .iter()
                    .any(|p| p.departed_at.is_none() && p.peer_id.eq_ignore_ascii_case(&wanted)),
        )
    })?;
    if known {
        Ok(())
    } else {
        Err(crate::commands::invalid_args(format!(
            "no system with id {wanted}"
        )))
    }
}

fn parse_version(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    semver::Version::parse(trimmed.strip_prefix('v').unwrap_or(trimmed))
        .map(|v| format!("v{v}"))
        .map_err(|e| {
            crate::commands::invalid_args(format!("`{trimmed}` is not a semver version: {e}"))
        })
}

pub fn set_pin(version: &str, id: Option<&SystemId>) -> Result<()> {
    SYSTEM_PINS.set(&scope_of(id), version, id)
}

pub fn clear_pin(id: Option<&SystemId>) -> Result<()> {
    SYSTEM_PINS.clear(&scope_of(id), id)
}

#[orca::object(
    args,
    default,
    description = "Hold a system at one version, or release it."
)]
pub struct PinBody {
    #[arg(long)]
    #[orca(
        optional,
        description = "The version to hold the system at; omit to clear the pin."
    )]
    pub version: Option<String>,
}

#[orca::object(plain, sub_of = "systems/pin")]
#[derive(Debug, Clone, Copy)]
pub struct SystemPin;

impl contract::resource::SubResource for SystemPin {
    type Of = mesh::MeshInstance;
    type Body = PinBody;
    type Output = PinBody;
    const REQUIRED_ROLE: &'static str = "super-admin";

    fn post(
        key: mesh::systems::SystemKey,
        body: PinBody,
        ctx: &contract::ToolCtx,
    ) -> utils::BoxFuture<'_, Result<contract::api::Mutation<PinBody>>> {
        Box::pin(async move {
            if ctx.dry_run() {
                let summary = body.version.as_deref().map_or_else(
                    || format!("the pin on {} would be cleared", key.id),
                    |v| format!("{} would be held at {v}", key.id),
                );
                return Ok(contract::api::Mutation::planned(
                    <Self as contract::resource::SubResourceDecl>::TOOL.name,
                    "systems",
                    key.id.as_str(),
                    summary,
                    "set",
                ));
            }
            match body.version.as_deref() {
                Some(version) => set_pin(version, Some(&key.id))?,
                None => clear_pin(Some(&key.id))?,
            }
            Ok(contract::api::Mutation::Applied { value: body })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SYSTEM: &str = "019f0000-0000-7000-8000-0000000000d1";

    #[derive(Debug)]
    struct Listed {
        pins: Vec<UpdatePin>,
    }

    fn listed() -> Result<Listed> {
        Ok(Listed {
            pins: SYSTEM_PINS.held()?,
        })
    }

    fn system(id: &str) -> SystemId {
        id.parse().expect("system id")
    }

    fn set(version: &str, id: Option<&str>, _ctx: &contract::ToolCtx) -> Result<Listed> {
        set_pin(version, id.map(system).as_ref())?;
        listed()
    }

    fn clear(id: Option<&str>, _ctx: &contract::ToolCtx) -> Result<Listed> {
        clear_pin(id.map(system).as_ref())?;
        listed()
    }

    fn scopes(list: &Listed) -> Vec<(&str, &str)> {
        list.pins
            .iter()
            .map(|p| (p.scope.as_str(), p.version.as_str()))
            .collect()
    }

    fn error_code(err: &anyhow::Error) -> Option<&str> {
        err.downcast_ref::<contract::OrcaError>()
            .and_then(|e| e.code.as_deref())
    }

    async fn in_scratch_db<T>(run: impl AsyncFnOnce(&contract::ToolCtx) -> T) -> T {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ctx = contract::ToolCtx::new(std::sync::Arc::new(contract::config::Config::under(
            tmp.path(),
        )));
        db::with_db_path(tmp.path().join("orca.db"), async {
            db::pool::Db::process()
                .write(|c| db::settings::set(c, db::config_store::LOCAL_SYSTEM_ID_SETTING, SYSTEM))
                .expect("seed local id");
            run(&ctx).await
        })
        .await
    }

    fn write_row(owner: &str, tick: i64, version: Option<&str>) {
        let json = serde_json::json!({ "version": version }).to_string();
        let at = utils::time::now().to_rfc3339();
        let base = db::testing::mesh_row_update(&json, &at, owner, owner);
        db::pool::Db::process()
            .write(|c| {
                db::config_store::upsert_mesh_row(
                    c,
                    db::config_store::RowKey {
                        host_owner: owner,
                        noun: SYSTEM_PINS.noun,
                        name: FLEET_SCOPE,
                    },
                    db::config_store::MeshRowUpdate {
                        version: db::config_store::RowVersion {
                            stamp: base.version.stamp + tick,
                            origin: owner,
                        },
                        ..base
                    },
                )
            })
            .expect("write pin row");
    }

    #[tokio::test]
    async fn pins_set_clear_and_list_fleet_wide_and_per_system() {
        in_scratch_db(async |ctx| {
            assert_eq!(
                scopes(&set("1.0.0", None, ctx).unwrap()),
                [("fleet", "v1.0.0")]
            );
            assert_eq!(pin_for(SYSTEM).unwrap().as_deref(), Some("v1.0.0"));

            let both = set("v2.0.0", Some(SYSTEM), ctx).unwrap();
            assert_eq!(scopes(&both), [(SYSTEM, "v2.0.0"), ("fleet", "v1.0.0")]);
            assert_eq!(pin_for(SYSTEM).unwrap().as_deref(), Some("v2.0.0"));

            assert_eq!(
                scopes(&clear(Some(SYSTEM), ctx).unwrap()),
                [("fleet", "v1.0.0")]
            );
            assert_eq!(pin_for(SYSTEM).unwrap().as_deref(), Some("v1.0.0"));
            assert!(clear(None, ctx).unwrap().pins.is_empty());
            assert_eq!(pin_for(SYSTEM).unwrap(), None);
        })
        .await;
    }

    #[tokio::test]
    async fn a_version_that_is_not_semver_is_refused() {
        in_scratch_db(async |ctx| {
            for bad in ["  ", "latest", "1.2", "v1.x.0"] {
                let err = set(bad, None, ctx).expect_err("refused");
                assert_eq!(error_code(&err), Some("args.invalid"), "{bad}: {err}");
            }
        })
        .await;
    }

    #[tokio::test]
    async fn pinning_an_unknown_system_is_refused() {
        const UNKNOWN: &str = "019f0000-0000-7000-8000-0000000000d9";
        in_scratch_db(async |ctx| {
            for err in [
                set("1.0.0", Some(UNKNOWN), ctx).expect_err("set refused"),
                clear(Some(UNKNOWN), ctx).expect_err("clear refused"),
            ] {
                assert_eq!(error_code(&err), Some("args.invalid"), "{err}");
                assert!(
                    err.to_string()
                        .ends_with(&format!("no system with id {UNKNOWN}")),
                    "{err}"
                );
            }
        })
        .await;
    }

    #[tokio::test]
    async fn owners_writing_the_same_version_resolve_to_the_larger_origin() {
        let b_first = in_scratch_db(async |_| {
            write_row("host-b", 100, Some("v2.0.0"));
            write_row("host-a", 100, Some("v1.0.0"));
            pin_for(SYSTEM).unwrap()
        })
        .await;
        let a_first = in_scratch_db(async |_| {
            write_row("host-a", 100, Some("v1.0.0"));
            write_row("host-b", 100, Some("v2.0.0"));
            pin_for(SYSTEM).unwrap()
        })
        .await;
        assert_eq!(b_first.as_deref(), Some("v2.0.0"));
        assert_eq!(a_first, b_first);
    }

    #[tokio::test]
    async fn a_newer_clear_from_another_host_overrides_an_older_set() {
        in_scratch_db(async |_| {
            write_row("host-a", 100, Some("v1.0.0"));
            write_row("host-b", 200, None);
            assert_eq!(pin_for(SYSTEM).unwrap(), None);
        })
        .await;
    }

    #[tokio::test]
    async fn a_newer_set_overrides_an_older_clear() {
        in_scratch_db(async |_| {
            write_row("host-b", 100, None);
            write_row("host-a", 200, Some("v3.0.0"));
            assert_eq!(pin_for(SYSTEM).unwrap().as_deref(), Some("v3.0.0"));
        })
        .await;
    }
}
