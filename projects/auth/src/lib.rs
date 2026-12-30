pub mod accounts;
pub mod api_tokens;
pub mod approvals;
pub mod auth;
pub mod client_addr;
pub mod credential_generation;
pub mod invites;
pub mod native_signin;
pub mod oauth;
pub mod oauth_store;
pub mod pki;
pub mod secret_refs;
pub mod secrets;
pub mod sessions;
pub mod user_two_factor;

pub mod login;
pub mod loopback_token;
pub mod password;
pub mod throttle;

static MIGRATIONS: include_dir::Dir<'_> =
    include_dir::include_dir!("$CARGO_MANIFEST_DIR/migrations");

inventory::submit! {
    db::MigrationSet { owner: "auth", dir: &MIGRATIONS }
}
