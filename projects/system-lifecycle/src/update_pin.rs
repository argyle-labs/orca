use anyhow::Result;
use derive_tool::orca_tool;
use system::system_id::SystemId;

const SYSTEM_PINS: PinStore = PinStore { noun: "update_pin" };
pub(crate) const FLEET_SCOPE: &str = "fleet";

#[derive::orca_struct(no_schema, verbatim, no_clone, no_debug)]
struct PinValue {
    version: Option<String>,
}

#[derive::orca_struct(verbatim, no_clone)]
pub struct UpdatePin {
    #[orca(description = "`fleet` for the fleet-wide pin, otherwise the pinned system's id.")]
    pub scope: String,
    #[orca(description = "The version the scope is held at.")]
    pub version: String,
}

#[derive::orca_struct(no_clone)]
pub struct UpdatePins {
    pub pins: Vec<UpdatePin>,
    #[orca(
        skip_if_none,
        description = "Opaque cursor for the next page, or absent on the last page."
    )]
    pub next_cursor: Option<String>,
    #[orca(skip_if_none, description = "Total rows across all pages.")]
    pub total: Option<u64>,
}

#[derive::orca_struct(args, no_clone)]
#[orca(default)]
pub struct UpdatePinSetArgs {
    #[arg(value_name = "VERSION")]
    #[orca(description = "Version to hold at (semver, leading `v` optional).")]
    pub version: String,
    #[orca(optional)]
    #[arg(long)]
    #[orca(description = "System to pin. Omit to pin every system, replicated fleet-wide.")]
    pub id: Option<SystemId>,
}

#[derive::orca_struct(args, no_clone)]
#[orca(default)]
pub struct UpdatePinClearArgs {
    #[orca(optional)]
    #[arg(long)]
    #[orca(description = "System whose pin to clear. Omit to clear the fleet-wide pin.")]
    pub id: Option<SystemId>,
}

#[derive::orca_struct(args, no_clone)]
#[orca(default)]
pub struct UpdatePinListArgs {
    #[arg(long)]
    #[orca(description = "Only pins whose scope or version contains this text.")]
    pub search: Option<String>,
    #[arg(long)]
    #[orca(description = "Max items to return this page (clamped to [1, 200]; default 50).")]
    pub limit: Option<u32>,
    #[arg(long)]
    #[orca(
        description = "Opaque cursor from a previous page's `nextCursor`. Omit for the first page."
    )]
    pub cursor: Option<String>,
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

pub(crate) const fn list_query(
    search: Option<String>,
    limit: Option<u32>,
    cursor: Option<String>,
) -> contract::paging::ListQuery {
    contract::paging::ListQuery {
        search,
        page: contract::paging::PageParams { limit, cursor },
    }
}

fn listed(pins: PinTable, args: UpdatePinListArgs) -> UpdatePins {
    let query = list_query(args.search, args.limit, args.cursor);
    let page = query.apply(pins.0, |p| [p.scope.as_str(), p.version.as_str()]);
    UpdatePins {
        pins: page.items,
        next_cursor: page.next_cursor,
        total: page.total,
    }
}

#[orca_tool(
    id = "019f6a52-3c1e-7b4d-9a2f-5e8c0d1b7a31",
    domain = "system",
    verb = "update.pin.set",
    description = "Hold a system, or the whole fleet, at one version. A pinned system is skipped by auto-update and by unpinned rolls, and `system.update --id` refuses it until the pin is cleared or `--version` is passed. The pin is replicated to every system."
)]
pub(crate) fn update_pin_set(
    args: UpdatePinSetArgs,
    _ctx: &contract::ToolCtx,
) -> Result<UpdatePins> {
    let UpdatePinSetArgs { version, id } = args;
    SYSTEM_PINS.set(&scope_of(id.as_ref()), &version, id.as_ref())?;
    Ok(listed(PinTable::load()?, UpdatePinListArgs::default()))
}

#[orca_tool(
    id = "019f6a52-3c1e-7b4d-9a2f-5e8c0d1b7a32",
    domain = "system",
    verb = "update.pin.clear",
    description = "Release a pin set by `system.update.pin.set`, fleet-wide or for one system, so unpinned rolls and auto-update reach it again."
)]
pub(crate) fn update_pin_clear(
    args: UpdatePinClearArgs,
    _ctx: &contract::ToolCtx,
) -> Result<UpdatePins> {
    let UpdatePinClearArgs { id } = args;
    SYSTEM_PINS.clear(&scope_of(id.as_ref()), id.as_ref())?;
    Ok(listed(PinTable::load()?, UpdatePinListArgs::default()))
}

#[orca_tool(
    id = "019f6a52-3c1e-7b4d-9a2f-5e8c0d1b7a33",
    domain = "system",
    verb = "update.pin.list",
    description = "List the active version pins: the fleet-wide pin, if any, and every per-system pin."
)]
pub(crate) fn update_pin_list(
    args: UpdatePinListArgs,
    _ctx: &contract::ToolCtx,
) -> Result<UpdatePins> {
    Ok(listed(PinTable::load()?, args))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SYSTEM: &str = "019f0000-0000-7000-8000-0000000000d1";

    fn set(version: &str, id: Option<&str>, ctx: &contract::ToolCtx) -> Result<UpdatePins> {
        update_pin_set(
            UpdatePinSetArgs {
                version: version.into(),
                id: id.map(|i| i.parse().expect("system id")),
            },
            ctx,
        )
    }

    fn clear(id: Option<&str>, ctx: &contract::ToolCtx) -> Result<UpdatePins> {
        update_pin_clear(
            UpdatePinClearArgs {
                id: id.map(|i| i.parse().expect("system id")),
            },
            ctx,
        )
    }

    fn scopes(list: &UpdatePins) -> Vec<(&str, &str)> {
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

            let listed = update_pin_list(
                UpdatePinListArgs {
                    search: Some("FLEET".into()),
                    ..Default::default()
                },
                ctx,
            )
            .unwrap();
            assert_eq!(scopes(&listed), [("fleet", "v1.0.0")]);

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
