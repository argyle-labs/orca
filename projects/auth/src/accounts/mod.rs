pub mod credential;
pub mod lock;
pub mod rotate;
pub mod store;

pub use rotate::{AccountRotateReport, AccountVerifyReport, Scrub};
pub use store::{Account, AccountHolder, AccountState, Rotation};

#[orca::object(aliases = snake, no_clone)]
pub struct AccountListOutput {
    pub accounts: Vec<Account>,
    #[orca(skip_if_none)]
    pub next_cursor: Option<String>,
    #[orca(skip_if_none)]
    pub total: Option<u64>,
}

#[cfg(test)]
mod tests;
