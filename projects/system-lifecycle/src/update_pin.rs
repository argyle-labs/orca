use anyhow::Result;
use derive_tool::orca_tool;
use system::system_id::SystemId;

const PIN_NOUN: &str = "update_pin";
const FLEET_SCOPE: &str = "fleet";

#[derive(serde::Serialize, serde::Deserialize)]
struct PinRecord {
    version: Option<String>,
    set_at_ms: i64,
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

fn scope_of(id: Option<SystemId>) -> String {
    id.map_or_else(|| FLEET_SCOPE.to_owned(), |id| id.to_string())
}

fn latest_records() -> Result<Vec<(String, PinRecord)>> {
    let rows = db::pool::Db::process().read(|c| db::config_store::list(c, Some(PIN_NOUN), None))?;
    let mut latest: Vec<(String, PinRecord)> = Vec::new();
    for row in rows {
        let record: PinRecord = serde_json::from_str(&row.json)?;
        match latest.iter_mut().find(|(scope, _)| *scope == row.name) {
            Some((_, held)) if held.set_at_ms >= record.set_at_ms => {}
            Some((_, held)) => *held = record,
            None => latest.push((row.name, record)),
        }
    }
    Ok(latest)
}

fn active_pins() -> Result<Vec<UpdatePin>> {
    let mut pins: Vec<UpdatePin> = latest_records()?
        .into_iter()
        .filter_map(|(scope, record)| record.version.map(|version| UpdatePin { scope, version }))
        .collect();
    pins.sort_by(|a, b| a.scope.cmp(&b.scope));
    Ok(pins)
}

pub fn pin_for(system_id: &str) -> Result<Option<String>> {
    let pins = active_pins()?;
    let held = |scope: &str| pins.iter().find(|p| p.scope == scope);
    Ok(held(system_id)
        .or_else(|| held(FLEET_SCOPE))
        .map(|p| p.version.clone()))
}

fn record_pin(scope: &str, version: Option<String>) -> Result<()> {
    let record = PinRecord {
        version,
        set_at_ms: utils::time::now_millis_since_epoch(),
    };
    let json = serde_json::to_string(&record)?;
    db::pool::Db::process().write(|c| {
        let owner = db::config_store::local_system_id(c);
        db::config_store::set(
            c,
            &owner,
            db::config_store::RowKey {
                host_owner: &owner,
                noun: PIN_NOUN,
                name: scope,
            },
            &json,
            &owner,
        )?;
        Ok(())
    })
}

fn listed(pins: Vec<UpdatePin>, args: UpdatePinListArgs) -> UpdatePins {
    let wanted: Vec<UpdatePin> = match args.search.as_deref() {
        Some(needle) => pins
            .into_iter()
            .filter(|p| p.scope.contains(needle) || p.version.contains(needle))
            .collect(),
        None => pins,
    };
    let params = contract::paging::PageParams {
        limit: args.limit,
        cursor: args.cursor,
    };
    let page = contract::paging::Page::from_slice(wanted, &params);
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
    let version = args.version.trim();
    if version.is_empty() {
        return Err(crate::commands::invalid_args("pin set needs a version"));
    }
    record_pin(
        &scope_of(args.id),
        Some(crate::commands::normalise_version(version)),
    )?;
    Ok(listed(active_pins()?, UpdatePinListArgs::default()))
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
    record_pin(&scope_of(args.id), None)?;
    Ok(listed(active_pins()?, UpdatePinListArgs::default()))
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
    Ok(listed(active_pins()?, args))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SYSTEM: &str = "019f0000-0000-7000-8000-0000000000d1";

    fn set(version: &str, id: Option<&str>, ctx: &contract::ToolCtx) -> UpdatePins {
        update_pin_set(
            UpdatePinSetArgs {
                version: version.into(),
                id: id.map(|i| i.parse().expect("system id")),
            },
            ctx,
        )
        .expect("pin set")
    }

    fn clear(id: Option<&str>, ctx: &contract::ToolCtx) -> UpdatePins {
        update_pin_clear(
            UpdatePinClearArgs {
                id: id.map(|i| i.parse().expect("system id")),
            },
            ctx,
        )
        .expect("pin clear")
    }

    fn scopes(list: &UpdatePins) -> Vec<(&str, &str)> {
        list.pins
            .iter()
            .map(|p| (p.scope.as_str(), p.version.as_str()))
            .collect()
    }

    #[tokio::test]
    async fn pins_set_clear_and_list_fleet_wide_and_per_system() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ctx = contract::ToolCtx::new(std::sync::Arc::new(contract::config::Config::under(
            tmp.path(),
        )));
        db::with_db_path(tmp.path().join("orca.db"), async {
            assert_eq!(scopes(&set("1.0.0", None, &ctx)), [("fleet", "v1.0.0")]);
            assert_eq!(pin_for(SYSTEM).unwrap().as_deref(), Some("v1.0.0"));

            let both = set("v2.0.0", Some(SYSTEM), &ctx);
            assert_eq!(scopes(&both), [(SYSTEM, "v2.0.0"), ("fleet", "v1.0.0")]);
            assert_eq!(pin_for(SYSTEM).unwrap().as_deref(), Some("v2.0.0"));

            let listed = update_pin_list(
                UpdatePinListArgs {
                    search: Some("fleet".into()),
                    ..Default::default()
                },
                &ctx,
            )
            .unwrap();
            assert_eq!(scopes(&listed), [("fleet", "v1.0.0")]);

            assert_eq!(scopes(&clear(Some(SYSTEM), &ctx)), [("fleet", "v1.0.0")]);
            assert_eq!(pin_for(SYSTEM).unwrap().as_deref(), Some("v1.0.0"));
            assert!(clear(None, &ctx).pins.is_empty());
            assert_eq!(pin_for(SYSTEM).unwrap(), None);
        })
        .await;
    }

    #[test]
    fn a_blank_version_is_refused() {
        let ctx = contract::ToolCtx::new(std::sync::Arc::new(contract::config::Config::isolated()));
        let args = UpdatePinSetArgs {
            version: "  ".into(),
            id: None,
        };
        assert!(update_pin_set(args, &ctx).is_err());
    }
}
