pub mod feature_flags;
mod store;

pub use store::{
    LOCAL_SYSTEM_ID, SettingRow, delete, delete_in, get, get_in, list_prefix, list_prefix_in, set,
    set_in,
};
