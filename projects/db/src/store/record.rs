use contract::paging::Page;
use contract::resource::{ChangeFeed, Query, Resource};

use super::{List, References, Store, StoreFilter, StoreResult, Stored};
use crate::table::TableKey;

pub trait StoredRecord: Stored {
    fn get<K: TableKey + ?Sized>(key: &K) -> StoreResult<Option<Self>> {
        Store::<Self>::get(key)
    }

    fn require<K: TableKey + ?Sized>(key: &K) -> StoreResult<Self> {
        Store::<Self>::require(key)
    }

    fn find(filter: &StoreFilter<Self>) -> StoreResult<Vec<Self>> {
        Store::<Self>::find(filter)
    }

    fn all() -> StoreResult<Vec<Self>> {
        Store::<Self>::all()
    }

    fn list(list: &List<Self>) -> StoreResult<Page<Self>> {
        Store::<Self>::list(list)
    }

    fn query<Q: Resource<Item = Self>>(query: &Query<Q>) -> StoreResult<Page<Self>> {
        Store::<Self>::query::<Q>(query)
    }

    fn count(filter: &StoreFilter<Self>) -> StoreResult<usize> {
        Store::<Self>::count(filter)
    }

    fn save(&self) -> StoreResult<()> {
        Store::<Self>::put(self)
    }

    fn create(&self) -> StoreResult<()> {
        Store::<Self>::insert(self)
    }

    fn update<K: TableKey + ?Sized>(key: &K, changes: &Self::Changes) -> StoreResult<Self> {
        Store::<Self>::update(key, changes)
    }

    fn delete<K: TableKey + ?Sized>(key: &K) -> StoreResult<bool> {
        Store::<Self>::delete(key)
    }

    fn delete_where(filter: &StoreFilter<Self>) -> StoreResult<usize> {
        Store::<Self>::delete_where(filter)
    }

    fn related<C: Stored + References<Self>, K: TableKey + ?Sized>(key: &K) -> StoreResult<Vec<C>> {
        Store::<Self>::related::<C, K>(key)
    }

    fn with<C: Stored + References<Self>>(parents: Vec<Self>) -> StoreResult<Vec<(Self, Vec<C>)>> {
        Store::<Self>::with::<C>(parents)
    }

    #[must_use]
    fn watch() -> Box<dyn ChangeFeed> {
        Store::<Self>::watch()
    }
}

impl<T: Stored> StoredRecord for T {}
