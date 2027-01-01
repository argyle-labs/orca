use utils::id::Id;
use utils::time::Timestamp;

#[orca::object(table = "scenes")]
#[derive(Debug, Clone)]
pub struct SceneRow {
    #[orca(key)]
    pub id: Id,
    #[orca(unique)]
    pub name: String,
    #[orca(index)]
    pub area_id: String,
    #[orca(default = 100)]
    pub brightness: u8,
    #[orca(clear)]
    pub color_temp: Option<u16>,
    #[orca(default = false)]
    pub active: bool,
    pub created_at: Timestamp,
}

#[cfg(test)]
mod tests {
    #[test]
    fn schema_lock_matches_the_declared_tables() {
        db::schema::check_drift(include_str!("../../../schema.lock")).unwrap();
    }
}
