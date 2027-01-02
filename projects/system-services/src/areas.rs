use anyhow::Result;
use contract::api::{Health, HealthState, Mutation};
use contract::area::{AREAS, Area, AreaChanges, AreaDraft, AreaKind, AreaSettings};
use contract::network::ItemProvider;
use contract::provider_registry::ProviderRegistry;
use contract::resource::{Listed, Resource, ResourceStore};
use contract::{OrcaError, ToolCtx};
use utils::BoxFuture;
use utils::id::Id;
use utils::json::JsonSchemaDoc;

use crate::provided::{self, Provided, ProvidedCache, json};

static CACHE: ProvidedCache<Area> = ProvidedCache::empty();

#[orca::object(
    description = "A home, a floor or a room, linked to the area it is in by `parentId`. Writing one applies it through every registered area provider.",
    filter(name = AreaFilter, description = "Which areas a list returns."),
    sort(name = AreaSortKey, description = "What an area list is ordered by."),
    resource = "areas",
    view(group = Home, order = 2),
    verbs(list, get, create, patch, delete),
)]
#[schemars(transform = parent_id_is_the_link)]
pub struct AreaItem {
    pub id: Id,
    #[orca(
        flatten,
        filter(on = name, ty = String),
        filter(on = kind, ty = AreaKind),
        sort(on = name),
        sort(on = kind),
        search(on = name)
    )]
    pub area: Area,
    #[orca(
        optional,
        description = "The id of the area this one is in; `null` for a home.",
        filter(ty = Id, with = inside, description = "Only the areas directly inside this one.")
    )]
    #[schemars(extend("x-orca-ref" = "area"))]
    pub parent_id: Option<Id>,
    #[orca(filter(on = state, name = health, ty = HealthState))]
    pub health: Health,
}

fn inside(item: &AreaItem, parent: &Id) -> bool {
    item.parent_id.as_ref() == Some(parent)
}

fn named_parent(parent: Option<String>) -> Result<Option<String>> {
    let Some(id) = parent.as_deref().and_then(|p| p.trim().parse::<Id>().ok()) else {
        return Ok(parent);
    };
    provided::name_of::<AreaItem>(&id)
        .map(Some)
        .map_err(|_| OrcaError::invalid_field("parent", format!("no area has the id `{id}`")))
}

fn parent_id_is_the_link(item: &mut utils::schemars::Schema) {
    if let Some(parent) = item
        .pointer_mut("/properties/parent")
        .and_then(JsonSchemaDoc::as_object_mut)
    {
        parent.remove(utils::extension::REF_EXTENSION);
    }
}

#[orca::object(args, no_default, description = "Address an area by its id.")]
pub struct AreaKey {
    #[arg(long)]
    pub id: Id,
}

impl Resource for AreaItem {
    type Item = Self;
    type Filter = AreaFilter;
    type SortKey = AreaSortKey;
    type Store = Self;
    type Key = AreaKey;
    type Draft = AreaDraft;
    type Changes = AreaChanges;

    fn get(key: AreaKey, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Self>> {
        Box::pin(async move { provided::item::<Self>(&key.id) })
    }

    fn create(draft: AreaDraft, ctx: &ToolCtx) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            let args = json(&draft);
            let mut spec = draft.into_spec();
            spec.parent = named_parent(spec.parent)?;
            provided::create::<Self>(spec, args, ctx).await
        })
    }

    fn patch(
        key: AreaKey,
        changes: AreaChanges,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move { provided::patched::<Self>(&key.id, changes, ctx).await })
    }

    fn delete(key: AreaKey, ctx: &ToolCtx) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            let name = provided::name_of::<Self>(&key.id)?;
            let children: Vec<String> = provided::items::<Self>()?
                .into_iter()
                .filter(|item| item.area.parent.as_deref() == Some(name.as_str()))
                .map(|item| item.area.name)
                .collect();
            if !children.is_empty() {
                return Err(OrcaError::invalid_field(
                    "id",
                    format!(
                        "area `{name}` holds {}; move or delete them first",
                        children.join(", ")
                    ),
                ));
            }
            provided::delete::<Self>(&key.id, json(&key), ctx).await
        })
    }
}

impl ResourceStore<Self> for AreaItem {
    fn all(_ctx: &ToolCtx) -> BoxFuture<'_, Result<Listed<Self>>> {
        Box::pin(async { provided::listed::<Self>() })
    }
}

impl Provided for AreaItem {
    type Spec = Area;
    type Write = Area;

    fn registry() -> &'static ProviderRegistry<dyn ItemProvider<Item = Area, Write = Area>> {
        &AREAS
    }

    fn cache() -> &'static ProvidedCache<Area> {
        &CACHE
    }

    fn name(spec: &Area) -> &str {
        &spec.name
    }

    fn build(id: Id, area: Area, health: Health) -> Self {
        Self {
            parent_id: area.parent.as_deref().and_then(provided::id_named::<Self>),
            id,
            area,
            health,
        }
    }

    fn validate(spec: &Area) -> Result<()> {
        if !(1..=255).contains(&spec.name.trim().len()) {
            return Err(OrcaError::invalid_field(
                "name",
                "give the area a name of 1 to 255 bytes",
            ));
        }
        match (spec.kind, spec.parent.as_deref()) {
            (AreaKind::Unknown, _) => Err(OrcaError::invalid_field(
                "kind",
                "give one of home, floor, room",
            )),
            (AreaKind::Home, Some(_)) => Err(OrcaError::invalid_field(
                "parent",
                "a home is in no other area",
            )),
            (_, Some(parent)) if parent == spec.name => Err(OrcaError::invalid_field(
                "parent",
                "an area is not inside itself",
            )),
            _ => Ok(()),
        }
    }

    fn before_patch(changes: AreaChanges) -> Result<AreaChanges> {
        Ok(AreaChanges {
            settings: AreaSettings {
                parent: named_parent(changes.settings.parent)?,
                ..changes.settings
            },
            ..changes
        })
    }

    fn resolve(spec: &Area) -> BoxFuture<'_, Result<Area>> {
        Box::pin(async move { Ok(spec.clone()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provided::test_support::{ctx, in_db};

    fn draft(name: &str, kind: AreaKind, parent: Option<&str>) -> AreaDraft {
        AreaDraft {
            name: name.to_owned(),
            fields: AreaSettings {
                kind: Some(kind),
                parent: parent.map(str::to_owned),
            },
        }
    }

    async fn created(draft: AreaDraft) -> AreaItem {
        let Ok(Mutation::Applied { value }) = AreaItem::create(draft, &ctx(false)).await else {
            panic!("expected an applied create");
        };
        value
    }

    #[test]
    #[serial_test::serial(area_providers)]
    fn a_room_links_to_its_floor_and_a_floor_holding_rooms_is_not_deleted() {
        in_db(async || {
            let floor = created(draft("upstairs", AreaKind::Floor, None)).await;
            let room = created(draft("office", AreaKind::Room, Some("upstairs"))).await;
            assert_eq!(room.parent_id, Some(floor.id.clone()));
            let err = AreaItem::delete(AreaKey { id: floor.id }, &ctx(false))
                .await
                .unwrap_err()
                .to_string();
            assert!(err.contains("office"), "{err}");
        });
    }

    #[test]
    fn a_home_has_no_parent() {
        let home = draft("house", AreaKind::Home, Some("street")).into_spec();
        assert!(AreaItem::validate(&home).is_err());
    }
}
