use anyhow::Result;
use contract::api::Mutation;
use contract::paging::Page;
use contract::patch::Cleared;
use contract::resource::{
    ChangeFeed, Listed, Query, Resource, ResourceDecl, ResourceStore, Watchable,
};
use contract::{OrcaError, ToolCtx};
use db::table::{Listing, Table};
use utils::BoxFuture;
use utils::id::Id;
use utils::time::Timestamp;

use crate::rows::{SceneRow, SceneRowChanges};

const MAX_BRIGHTNESS: u8 = 100;

#[orca::object(
    description = "A saved lighting scene for one area.",
    filter(name = SceneFilter, description = "Which scenes a list returns."),
    sort(name = SceneSortKey, description = "What a scene list is ordered by."),
    resource = "scenes",
    verbs(list, get, create, patch, delete, watch),
)]
pub struct Scene {
    pub id: Id,
    #[orca(filter, sort(default), search)]
    pub name: String,
    #[orca(filter)]
    pub area_id: Id,
    #[orca(sort)]
    pub brightness: u8,
    #[orca(optional)]
    pub color_temp: Option<u16>,
    #[orca(filter)]
    pub active: bool,
    #[orca(sort)]
    pub created_at: Timestamp,
}

#[orca::object(args, no_default, description = "Address a scene by id.")]
pub struct SceneKey {
    #[arg(long)]
    pub id: Id,
}

#[orca::object(args, no_default, description = "A new scene.")]
pub struct SceneDraft {
    #[arg(long)]
    pub name: String,
    #[arg(long)]
    pub area_id: Id,
    #[arg(long, default_value_t = MAX_BRIGHTNESS)]
    #[orca(default = MAX_BRIGHTNESS)]
    pub brightness: u8,
    #[arg(long)]
    #[orca(optional)]
    pub color_temp: Option<u16>,
}

#[orca::object(
    args,
    default,
    description = "The scene fields to set; every omitted field is left as it is."
)]
pub struct SceneChanges {
    #[arg(long)]
    #[orca(optional)]
    pub name: Option<String>,
    #[arg(long)]
    #[orca(optional)]
    pub area_id: Option<Id>,
    #[arg(long)]
    #[orca(optional)]
    pub brightness: Option<u8>,
    #[arg(long)]
    #[orca(
        optional,
        deserialize_with = "contract::patch::present",
        description = "The colour temperature; `null`, or an empty value, clears it."
    )]
    pub color_temp: Option<Cleared<u16>>,
    #[arg(long)]
    #[orca(optional)]
    pub active: Option<bool>,
}

impl From<SceneRow> for Scene {
    fn from(row: SceneRow) -> Self {
        Self {
            id: row.id,
            name: row.name,
            area_id: row.area_id,
            brightness: row.brightness,
            color_temp: row.color_temp,
            active: row.active,
            created_at: row.created_at,
        }
    }
}

fn checked_brightness(brightness: u8) -> Result<u8> {
    if brightness > MAX_BRIGHTNESS {
        return Err(OrcaError::invalid_field("brightness", "0 to 100"));
    }
    Ok(brightness)
}

fn named(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(OrcaError::invalid_field("name", "give the scene a name"));
    }
    Ok(name.to_owned())
}

fn row_of(id: &Id) -> Result<SceneRow> {
    Table::<SceneRow>::get(id)?.ok_or_else(|| {
        OrcaError::not_found(format!("no scene has the id `{id}`"))
            .with_code("scenes.not_found")
            .into()
    })
}

fn name_taken(name: &str, by: Option<&Id>) -> Result<()> {
    let taken = Table::<SceneRow>::held()?
        .iter()
        .any(|row| row.name == name && Some(&row.id) != by);
    if taken {
        return Err(OrcaError::conflict(format!("a scene named `{name}` already exists")).into());
    }
    Ok(())
}

fn row_changes(changes: &SceneChanges) -> Result<SceneRowChanges> {
    Ok(SceneRowChanges {
        name: changes.name.as_deref().map(named).transpose()?,
        area_id: changes.area_id.clone(),
        brightness: changes.brightness.map(checked_brightness).transpose()?,
        color_temp: changes.color_temp.map(Cleared::into_option),
        active: changes.active,
        created_at: None,
    })
}

impl ResourceStore<Self> for Scene {
    fn all(_ctx: &ToolCtx) -> BoxFuture<'_, Result<Listed<Self>>> {
        Box::pin(async {
            let rows = Table::<SceneRow>::held()?;
            Ok((rows.iter().cloned().map(Self::from).collect(), Vec::new()))
        })
    }

    fn page<Q: Resource<Item = Self>>(
        query: Query<Q>,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Page<Self>>> {
        Box::pin(async move {
            let Some(listing) = Listing::of::<Q>(&query) else {
                let (items, _) = Self::all(ctx).await?;
                return contract::paging::paged::<Q>(items, &query);
            };
            let page = Table::<SceneRow>::page(&listing)?;
            let items = page.items.into_iter().map(Self::from).collect();
            Ok(Page::keyset(items, page.next_cursor, page.total))
        })
    }
}

impl Watchable for Scene {
    fn changes() -> Box<dyn ChangeFeed> {
        db::replicate::changes(&[<SceneRow as db::table::TableRow>::TABLE])
    }
}

impl Resource for Scene {
    type Item = Self;
    type Filter = SceneFilter;
    type SortKey = SceneSortKey;
    type Store = Self;
    type Key = SceneKey;
    type Draft = SceneDraft;
    type Changes = SceneChanges;

    fn get(key: SceneKey, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Self>> {
        Box::pin(async move { row_of(&key.id).map(Self::from) })
    }

    fn create(draft: SceneDraft, ctx: &ToolCtx) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            let name = named(&draft.name)?;
            name_taken(&name, None)?;
            let row = SceneRow {
                id: Id::mint(),
                name,
                area_id: draft.area_id,
                brightness: checked_brightness(draft.brightness)?,
                color_temp: draft.color_temp,
                active: false,
                created_at: utils::time::now(),
            };
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOLS.create.name,
                    Self::NAME,
                    &row.name,
                    format!("scene `{}` would be created", row.name),
                    "create",
                ));
            }
            Table::<SceneRow>::insert(&row)?;
            Ok(Mutation::Applied {
                value: Self::from(row),
            })
        })
    }

    fn patch(
        key: SceneKey,
        changes: SceneChanges,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            let current = row_of(&key.id)?;
            let update = row_changes(&changes)?;
            if let Some(name) = &update.name {
                name_taken(name, Some(&current.id))?;
            }
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOLS.patch.name,
                    Self::NAME,
                    key.id.as_str(),
                    format!("scene `{}` would change as given", current.name),
                    "set",
                ));
            }
            Table::<SceneRow>::update(&current.id, &update)?;
            Ok(Mutation::Applied {
                value: row_of(&current.id).map(Self::from)?,
            })
        })
    }

    fn delete(key: SceneKey, ctx: &ToolCtx) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            let current = row_of(&key.id)?;
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOLS.delete.name,
                    Self::NAME,
                    key.id.as_str(),
                    format!("scene `{}` would be deleted", current.name),
                    "delete",
                ));
            }
            Table::<SceneRow>::delete(&current.id)?;
            Ok(Mutation::Applied {
                value: Self::from(current),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use contract::api::{Sort, SortDir};
    use contract::config::{Config, DevMode, Model, OrcaEnv, Ports};

    use super::*;

    fn ctx() -> ToolCtx {
        ToolCtx::new(Arc::new(Config {
            lmstudio_url: String::new(),
            ollama_url: String::new(),
            default_model: Model::LMStudio {
                id: String::new(),
                url: String::new(),
            },
            app_dir: PathBuf::from("/tmp"),
            memory_root: PathBuf::from("/tmp"),
            db_path: PathBuf::from("/tmp/unused.db"),
            ports: Ports::default(),
            env: OrcaEnv::default(),
            dev_mode: DevMode::Off,
        }))
    }

    fn applied(mutation: Result<Mutation<Scene>>) -> Scene {
        let Mutation::Applied { value } = mutation.unwrap() else {
            panic!("expected an applied write");
        };
        value
    }

    fn draft(name: &str, area_id: &Id) -> SceneDraft {
        SceneDraft {
            name: name.to_owned(),
            area_id: area_id.clone(),
            brightness: MAX_BRIGHTNESS,
            color_temp: None,
        }
    }

    fn every(sort: Option<Sort<SceneSortKey>>) -> Query<Scene> {
        Query::<Scene> {
            cursor: None,
            limit: None,
            q: None,
            filter: SceneFilter::default(),
            sort,
        }
    }

    async fn in_db<F: Future<Output = ()>>(f: impl FnOnce() -> F) {
        let tmp = tempfile::TempDir::new().unwrap();
        db::with_db_path(tmp.path().join("scenes.db"), async move { f().await }).await;
    }

    #[tokio::test]
    async fn a_scene_is_created_listed_patched_and_deleted() {
        in_db(|| async {
            let ctx = ctx();
            let (lounge, kitchen, hall) = (Id::mint(), Id::mint(), Id::mint());
            let evening = applied(Scene::create(draft("Evening", &lounge), &ctx).await);
            applied(Scene::create(draft("Morning", &kitchen), &ctx).await);
            assert!(Scene::create(draft("Evening", &hall), &ctx).await.is_err());
            let dim = SceneDraft {
                brightness: 101,
                ..draft("Dim", &hall)
            };
            assert!(Scene::create(dim, &ctx).await.is_err());

            let mut query = every(None);
            query.filter.area_id = Some(lounge);
            let page = Scene::list(query, &ctx).await.unwrap();
            let names: Vec<&str> = page.items.iter().map(|s| s.name.as_str()).collect();
            assert_eq!(names, ["Evening"]);

            let mut newest = every(Some(Sort {
                key: SceneSortKey::Name,
                dir: SortDir::Desc,
            }));
            newest.limit = Some(1);
            let first = Scene::list(newest.clone(), &ctx).await.unwrap();
            assert_eq!(first.items[0].name, "Morning");
            newest.cursor = first.next_cursor;
            let second = Scene::list(newest, &ctx).await.unwrap();
            assert_eq!(second.items[0].name, "Evening");
            assert!(second.next_cursor.is_none());

            let key = || SceneKey {
                id: evening.id.clone(),
            };
            let changes = SceneChanges {
                brightness: Some(40),
                color_temp: Some(Cleared::Set(2700)),
                active: Some(true),
                ..SceneChanges::default()
            };
            let patched = applied(Scene::patch(key(), changes, &ctx).await);
            assert_eq!(
                (patched.brightness, patched.color_temp, patched.active),
                (40, Some(2700), true)
            );
            let cleared: SceneChanges = serde_json::from_str(r#"{"colorTemp": null}"#).unwrap();
            let cleared = applied(Scene::patch(key(), cleared, &ctx).await);
            assert_eq!((cleared.color_temp, cleared.brightness), (None, 40));
            let (held, _) = <Scene as ResourceStore<Scene>>::all(&ctx).await.unwrap();
            assert!(
                held.iter()
                    .any(|s| s.id == evening.id && s.brightness == 40)
            );

            applied(Scene::delete(key(), &ctx).await);
            assert!(Scene::get(key(), &ctx).await.is_err());
        })
        .await;
    }

    #[test]
    fn the_scenes_migration_is_what_the_declaration_generates() {
        let declared: Vec<_> = db::schema::declarations()
            .into_iter()
            .filter(|d| d.name == "scenes")
            .collect();
        let plan = db::schema::plan(&declared, &db::schema::Lock::default()).unwrap();
        let unguarded = |sql: &str| sql.replace(" IF NOT EXISTS", "").replace(" IF EXISTS", "");
        assert_eq!(
            plan.up,
            unguarded(include_str!(
                "../../db/migrations/20270101042000__scenes.up.sql"
            ))
        );
        assert_eq!(
            plan.down,
            unguarded(include_str!(
                "../../db/migrations/20270101042000__scenes.down.sql"
            ))
        );
    }
}
