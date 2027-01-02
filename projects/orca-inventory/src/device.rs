use std::collections::HashMap;
use std::sync::{Once, RwLock};
use std::time::Duration;
use utils::sync::RwLockExt;

use anyhow::Result;
use contract::api::{Mutation, Singleton};
use contract::device::{DEVICES, DeviceClass, DeviceReport};
use contract::plan::{ExecutionPlan, PlannedChange};
use contract::resource::{Listed, Resource, ResourceDecl, ResourceStore};
use contract::{OrcaError, ToolCtx};
use db::table::{Tx, in_transaction_async};
use utils::BoxFuture;
use utils::id::Id;

use crate::workload::{PassthroughKind, Workload};

const REFRESH_EVERY: Duration = Duration::from_mins(1);
const WORKLOADS: &str = "workloads";

#[orca::object(table = "device_ids")]
#[derive(Debug, Clone)]
struct DeviceIdRow {
    #[orca(key)]
    identity: String,
    id: String,
}

#[orca::object(table = "device_claims")]
#[derive(Debug, Clone)]
struct DeviceClaimRow {
    #[orca(key)]
    id: String,
    user_id: String,
}

static OBSERVED: RwLock<Vec<(String, DeviceReport)>> = RwLock::new(Vec::new());
static STARTED: Once = Once::new();

#[orca::object(
    copy,
    eq,
    rename_all = "camelCase",
    description = "A device field whose value a provider supplied."
)]
pub enum DeviceField {
    Name,
    Kind,
    Manufacturer,
    Model,
    Mac,
    Ip,
    Area,
    #[orca(other)]
    Unknown,
}

#[orca::object(eq, description = "Which provider supplied a field's value.")]
pub struct DeviceProvenance {
    pub field: DeviceField,
    pub provider: String,
}

#[orca::object(
    description = "A physical or network device, merged across every provider that reports it by its stable identities.",
    filter(name = DeviceFilter, description = "Which devices a list returns."),
    sort(name = DeviceSortKey, description = "What a device list is ordered by."),
    resource = "devices",
    view(group = Home, order = 1),
    verbs(list, get, patch),
)]
pub struct OrcaDevice {
    pub id: Id,
    #[orca(filter, sort(default, ci), search)]
    pub name: String,
    #[orca(filter, sort)]
    pub kind: DeviceClass,
    pub identities: Vec<String>,
    #[orca(optional, search)]
    pub manufacturer: Option<String>,
    #[orca(optional, search)]
    pub model: Option<String>,
    #[orca(optional, filter, search)]
    pub mac: Option<String>,
    #[orca(optional, filter, search)]
    pub ip: Option<String>,
    #[orca(
        optional,
        filter,
        description = "The provider's name for the device's area."
    )]
    pub area: Option<String>,
    #[orca(default, description = "The provider that supplied each field.")]
    pub provenance: Vec<DeviceProvenance>,
    #[orca(default, description = "Every provider that reports the device.")]
    pub sources: Vec<String>,
    #[orca(
        optional,
        filter,
        description = "The id of the user who claimed the device."
    )]
    pub claimed_by: Option<String>,
}

#[orca::object(args, no_default, description = "Address a device by id.")]
pub struct DeviceKey {
    #[arg(long)]
    pub id: Id,
}

#[orca::object(
    args,
    default,
    description = "The device fields to set; every omitted field is left as it is."
)]
pub struct DeviceChanges {
    #[arg(long)]
    #[orca(
        optional,
        description = "The id of the user who owns the device; an empty value releases it."
    )]
    pub claimed_by: Option<String>,
}

fn started() {
    if !system::periodic::daemon_ready() || tokio::runtime::Handle::try_current().is_err() {
        return;
    }
    STARTED.call_once(|| {
        drop(system::periodic::spawn(
            system::periodic::PeriodicSpec {
                name: OrcaDevice::NAME,
                initial_delay: Duration::ZERO,
                interval: REFRESH_EVERY,
                record: system::periodic::Record::Every,
            },
            system::periodic::boxed(|| async {
                refresh().await;
                Ok(())
            }),
        ));
    });
}

pub(crate) async fn refresh() {
    let mut observed = Vec::new();
    for seam in DEVICES.providers() {
        match seam.list().await {
            Ok(reports) => observed.extend(
                reports
                    .into_iter()
                    .map(|report| (seam.name().to_owned(), report)),
            ),
            Err(error) => tracing::warn!(
                provider = seam.name(),
                %error,
                "a device provider could not list its devices"
            ),
        }
    }
    *OBSERVED.write_now() = observed;
}

const fn passthrough_kind(kind: &PassthroughKind) -> DeviceClass {
    match kind {
        PassthroughKind::Gpu => DeviceClass::Compute,
        PassthroughKind::Block => DeviceClass::Storage,
        PassthroughKind::Net => DeviceClass::Network,
        PassthroughKind::Usb
        | PassthroughKind::Pci
        | PassthroughKind::Serial
        | PassthroughKind::Other(_) => DeviceClass::Peripheral,
    }
}

fn detected(workloads: &[Workload]) -> Vec<(String, DeviceReport)> {
    workloads
        .iter()
        .flat_map(|workload| {
            workload.passthrough.iter().map(|passed| {
                (
                    WORKLOADS.to_owned(),
                    DeviceReport {
                        identities: vec![format!("host:{}:{}", workload.name, passed.device)],
                        name: Some(passed.device.clone()),
                        kind: Some(passthrough_kind(&passed.kind)),
                        manufacturer: None,
                        model: None,
                        mac: None,
                        ip: None,
                        area: None,
                    },
                )
            })
        })
        .collect()
}

#[derive(Default)]
struct Merged {
    identities: Vec<String>,
    sources: Vec<String>,
    reports: Vec<(String, DeviceReport)>,
}

fn grouped(reports: Vec<(String, DeviceReport)>) -> Vec<Merged> {
    let mut groups: Vec<Merged> = Vec::new();
    for (provider, report) in reports {
        let mut matching: Vec<usize> = groups
            .iter()
            .enumerate()
            .filter(|(_, group)| {
                report
                    .identities
                    .iter()
                    .any(|identity| group.identities.contains(identity))
            })
            .map(|(index, _)| index)
            .collect();
        let mut group = Merged::default();
        while let Some(index) = matching.pop() {
            let absorbed = groups.remove(index);
            group.identities.extend(absorbed.identities);
            group.sources.extend(absorbed.sources);
            group.reports.extend(absorbed.reports);
        }
        group.identities.extend(report.identities.iter().cloned());
        group.sources.push(provider.clone());
        group.reports.push((provider, report));
        group.identities.sort();
        group.identities.dedup();
        group.sources.sort();
        group.sources.dedup();
        groups.push(group);
    }
    groups
}

fn first<T: Clone>(
    reports: &[(String, DeviceReport)],
    field: DeviceField,
    provenance: &mut Vec<DeviceProvenance>,
    value: fn(&DeviceReport) -> Option<&T>,
) -> Option<T> {
    reports.iter().find_map(|(provider, report)| {
        value(report).map(|found| {
            provenance.push(DeviceProvenance {
                field,
                provider: provider.clone(),
            });
            found.clone()
        })
    })
}

fn device(id: Id, merged: Merged, claimed_by: Option<String>) -> OrcaDevice {
    let reports = &merged.reports;
    let mut provenance = Vec::new();
    let name = first(reports, DeviceField::Name, &mut provenance, |r| {
        r.name.as_ref()
    });
    OrcaDevice {
        kind: first(reports, DeviceField::Kind, &mut provenance, |r| {
            r.kind.as_ref()
        })
        .unwrap_or_default(),
        manufacturer: first(reports, DeviceField::Manufacturer, &mut provenance, |r| {
            r.manufacturer.as_ref()
        }),
        model: first(reports, DeviceField::Model, &mut provenance, |r| {
            r.model.as_ref()
        }),
        mac: first(reports, DeviceField::Mac, &mut provenance, |r| {
            r.mac.as_ref()
        }),
        ip: first(reports, DeviceField::Ip, &mut provenance, |r| r.ip.as_ref()),
        area: first(reports, DeviceField::Area, &mut provenance, |r| {
            r.area.as_ref()
        }),
        name: name.unwrap_or_else(|| merged.identities.first().cloned().unwrap_or_default()),
        id,
        identities: merged.identities,
        sources: merged.sources,
        provenance,
        claimed_by,
    }
}

fn identified(tx: Tx<'_>, groups: &[Merged]) -> Result<Vec<Id>> {
    let known: HashMap<String, String> = tx
        .all::<DeviceIdRow>()?
        .into_iter()
        .map(|row| (row.identity, row.id))
        .collect();
    groups
        .iter()
        .map(|group| {
            let id = group
                .identities
                .iter()
                .find_map(|identity| known.get(identity).cloned())
                .unwrap_or_else(utils::id::new);
            for identity in &group.identities {
                tx.insert_new(&DeviceIdRow {
                    identity: identity.clone(),
                    id: id.clone(),
                })?;
            }
            Ok(id.parse()?)
        })
        .collect()
}

fn claims(tx: Tx<'_>) -> Result<HashMap<String, String>> {
    Ok(tx
        .all::<DeviceClaimRow>()?
        .into_iter()
        .map(|row| (row.id, row.user_id))
        .collect())
}

async fn load(ctx: &ToolCtx) -> Result<Vec<OrcaDevice>> {
    started();
    let mut reports = OBSERVED.read_now().clone();
    reports.extend(detected(&crate::workload::load(ctx).await?));
    let groups = grouped(reports);
    in_transaction_async(move |tx| {
        let ids = identified(tx, &groups)?;
        let mut claimed = claims(tx)?;
        Ok(ids
            .into_iter()
            .zip(groups)
            .map(|(id, group)| {
                let claim = claimed.remove(id.as_str());
                device(id, group, claim)
            })
            .collect())
    })
    .await
}

fn found(devices: Vec<OrcaDevice>, id: &Id) -> Result<OrcaDevice> {
    devices
        .into_iter()
        .find(|device| device.id == *id)
        .ok_or_else(|| {
            OrcaError::not_found(format!("no device has the id `{id}`"))
                .with_code("devices.not_found")
                .into()
        })
}

fn claimant(raw: &str) -> Result<Option<Id>> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    raw.parse()
        .map(Some)
        .map_err(|e: utils::id::InvalidId| OrcaError::invalid_field("claimedBy", e.to_string()))
}

impl ResourceStore<Self> for OrcaDevice {
    fn all(ctx: &ToolCtx) -> BoxFuture<'_, Result<Listed<Self>>> {
        Box::pin(async move { Ok((load(ctx).await?, Vec::new())) })
    }
}

impl Resource for OrcaDevice {
    type Item = Self;
    type Filter = DeviceFilter;
    type SortKey = DeviceSortKey;
    type Store = Self;
    type Key = DeviceKey;
    type Draft = Singleton;
    type Changes = DeviceChanges;

    fn get(key: DeviceKey, ctx: &ToolCtx) -> BoxFuture<'_, Result<Self>> {
        Box::pin(async move { found(load(ctx).await?, &key.id) })
    }

    fn patch(
        key: DeviceKey,
        changes: DeviceChanges,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            let current = found(load(ctx).await?, &key.id)?;
            let Some(raw) = changes.claimed_by else {
                return Ok(Mutation::unchanged(Self::TOOLS.patch.name, current, ctx));
            };
            let user = claimant(&raw)?;
            if ctx.dry_run() {
                let plan = ExecutionPlan::generic(
                    Self::TOOLS.patch.name,
                    serde_json::json!({ "id": key.id }).into(),
                )
                .detailed(
                    format!("device `{}` would change its claim", current.name),
                    vec![PlannedChange::new(
                        format!("devices/{}.claimedBy", key.id),
                        "set",
                    )],
                );
                return Ok(Mutation::Plan {
                    plan: Box::new(plan),
                });
            }
            let id = key.id.as_str().to_owned();
            let user_id = user.as_ref().map(|u| u.as_str().to_owned());
            in_transaction_async(move |tx| match user_id {
                Some(user_id) => tx.upsert(&DeviceClaimRow { id, user_id }),
                None => tx.delete::<DeviceClaimRow, _>(id.as_str()).map(drop),
            })
            .await?;
            Ok(Mutation::Applied {
                value: Self {
                    claimed_by: user.map(Id::into_string),
                    ..current
                },
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(identities: &[&str], name: Option<&str>, mac: Option<&str>) -> DeviceReport {
        DeviceReport {
            identities: identities.iter().map(ToString::to_string).collect(),
            name: name.map(str::to_owned),
            kind: None,
            manufacturer: None,
            model: None,
            mac: mac.map(str::to_owned),
            ip: None,
            area: None,
        }
    }

    #[test]
    fn reports_sharing_an_identity_merge_with_each_field_from_its_first_provider() {
        let groups = grouped(vec![
            ("unifi".into(), report(&["mac:aa"], None, Some("aa"))),
            (
                "homeassistant".into(),
                report(&["ha:lamp", "mac:aa"], Some("Lamp"), None),
            ),
            ("unifi".into(), report(&["mac:bb"], Some("Phone"), None)),
        ]);
        assert_eq!(groups.len(), 2);
        let lamp = groups
            .into_iter()
            .find(|g| g.identities.contains(&"ha:lamp".to_owned()))
            .unwrap();
        let merged = device(Id::mint(), lamp, None);
        assert_eq!(merged.name, "Lamp");
        assert_eq!(merged.mac.as_deref(), Some("aa"));
        assert_eq!(merged.sources, vec!["homeassistant", "unifi"]);
        assert_eq!(
            merged.provenance,
            vec![
                DeviceProvenance {
                    field: DeviceField::Name,
                    provider: "homeassistant".into()
                },
                DeviceProvenance {
                    field: DeviceField::Mac,
                    provider: "unifi".into()
                },
            ]
        );
    }

    #[test]
    fn a_report_bridging_two_devices_joins_them() {
        let groups = grouped(vec![
            ("a".into(), report(&["mac:aa"], None, None)),
            ("b".into(), report(&["serial:1"], None, None)),
            ("c".into(), report(&["mac:aa", "serial:1"], None, None)),
        ]);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].identities, vec!["mac:aa", "serial:1"]);
    }

    #[test]
    fn an_empty_claim_releases_and_a_bad_one_is_refused() {
        assert!(claimant(" ").unwrap().is_none());
        assert!(claimant("not-an-id").is_err());
        let user = Id::mint();
        assert_eq!(claimant(user.as_str()).unwrap(), Some(user));
    }
}
