use anyhow::Result;
use contract::api::{Health, HealthState, Mutation};
use contract::automation::{AUTOMATIONS, Automation, AutomationChanges, AutomationDraft};
use contract::network::ProviderSeam;
use contract::provider_registry::ProviderRegistry;
use contract::resource::{Listed, Resource, ResourceStore};
use contract::{OrcaError, ToolCtx};
use utils::BoxFuture;
use utils::id::Id;

use crate::provided::{self, Provided, ProvidedCache, json};

static CACHE: ProvidedCache<Automation> = ProvidedCache::empty();

#[derive::orca_struct(
    description = "An automation kept by an automation provider. Writing one applies it through every registered automation provider.",
    filter(name = AutomationFilter, description = "Which automations a list returns."),
    sort(name = AutomationSortKey, description = "What an automation list is ordered by.")
)]
pub struct AutomationItem {
    pub id: Id,
    #[orca(
        flatten,
        filter(on = name, ty = String),
        filter(on = enabled, ty = bool, description = "Only automations that are on, or off."),
        sort(on = name),
        search(on = name),
        search(on = description)
    )]
    pub automation: Automation,
    #[orca(filter(on = state, name = health, ty = HealthState))]
    pub health: Health,
}

#[derive::orca_struct(args, no_default, description = "Address an automation by its id.")]
pub struct AutomationKey {
    #[arg(long)]
    pub id: Id,
}

tool_registry::orca_resource!(collection AutomationItem = "automations", [list, get, create, patch, delete]);

impl Resource for AutomationItem {
    type Item = Self;
    type Filter = AutomationFilter;
    type SortKey = AutomationSortKey;
    type Store = Self;
    type Key = AutomationKey;
    type Draft = AutomationDraft;
    type Changes = AutomationChanges;

    fn get(key: AutomationKey, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Self>> {
        Box::pin(async move { provided::item::<Self>(&key.id) })
    }

    fn create(draft: AutomationDraft, ctx: &ToolCtx) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            let args = json(&draft);
            provided::create::<Self>(draft.into_spec(), args, ctx).await
        })
    }

    fn patch(
        key: AutomationKey,
        changes: AutomationChanges,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move { provided::patched::<Self>(&key.id, changes, ctx).await })
    }

    fn delete(key: AutomationKey, ctx: &ToolCtx) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move { provided::delete::<Self>(&key.id, json(&key), ctx).await })
    }
}

impl ResourceStore<Self> for AutomationItem {
    fn all(_ctx: &ToolCtx) -> BoxFuture<'_, Result<Listed<Self>>> {
        Box::pin(async { provided::listed::<Self>() })
    }
}

impl Provided for AutomationItem {
    type Spec = Automation;
    type Write = Automation;

    fn registry()
    -> &'static ProviderRegistry<dyn ProviderSeam<Item = Automation, Write = Automation>> {
        &AUTOMATIONS
    }

    fn cache() -> &'static ProvidedCache<Automation> {
        &CACHE
    }

    fn name(spec: &Automation) -> &str {
        &spec.name
    }

    fn build(id: Id, automation: Automation, health: Health) -> Self {
        Self {
            id,
            automation,
            health,
        }
    }

    fn validate(spec: &Automation) -> Result<()> {
        if !(1..=255).contains(&spec.name.trim().len()) {
            return Err(OrcaError::invalid_field(
                "name",
                "give the automation a name of 1 to 255 bytes",
            ));
        }
        if spec.mode == contract::automation::AutomationMode::Unknown {
            return Err(OrcaError::invalid_field(
                "mode",
                "give one of single, restart, queued, parallel",
            ));
        }
        Ok(())
    }

    fn resolve(spec: &Automation) -> BoxFuture<'_, Result<Automation>> {
        Box::pin(async move { Ok(spec.clone()) })
    }
}

#[cfg(test)]
mod tests {
    use contract::automation::{AutomationMode, AutomationSettings};

    use super::*;
    use crate::provided::test_support::{ctx, in_db};

    fn draft(name: &str) -> AutomationDraft {
        AutomationDraft {
            name: name.to_owned(),
            fields: AutomationSettings {
                enabled: Some(true),
                definition: Some("trigger: sunset".to_owned()),
                ..AutomationSettings::default()
            },
        }
    }

    #[test]
    #[serial_test::serial(automation_providers)]
    fn with_no_provider_a_created_automation_is_listed_unrealized() {
        in_db(async || {
            let Ok(Mutation::Applied { value }) =
                AutomationItem::create(draft("porch"), &ctx(false)).await
            else {
                panic!("expected an applied create");
            };
            assert_eq!(value.automation.mode, AutomationMode::Single);
            assert_eq!(value.health.state, HealthState::Degraded);
            let got = AutomationItem::get(AutomationKey { id: value.id }, &ctx(false))
                .await
                .unwrap();
            assert_eq!(got.automation.definition, "trigger: sunset");
        });
    }

    #[test]
    fn a_blank_name_is_refused() {
        let mut automation = draft("x").into_spec();
        automation.name = " ".to_owned();
        assert!(AutomationItem::validate(&automation).is_err());
    }
}
