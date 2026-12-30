use utils::serde::Deserialize as _;
use utils::serde::de::value::MapAccessDeserializer;
use utils::serde::de::{self, IntoDeserializer as _, MapAccess, Unexpected};

use crate::by_type::{ByTomlType, deserialize_by_toml_type};

macro_rules! validated_text {
    ($name:ident, $description:tt, $check:path) => {
        #[derive::orca_struct(eq, verbatim, description = $description)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = String;

            fn try_from(text: String) -> Result<Self, Self::Error> {
                $check(&text).map(|()| Self(text))
            }
        }

        impl From<$name> for String {
            fn from(text: $name) -> Self {
                text.0
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

validated_text!(
    SecretPath,
    "A secret's location inside its source: exactly three `/`-separated segments, read by the source (vault/item/field, collection/item/field, namespace/item/field).",
    check_secret_path
);

impl SecretPath {
    pub const SEGMENTS: usize = 3;
}

fn check_secret_path(path: &str) -> Result<(), String> {
    let segments = path.split('/').collect::<Vec<_>>();
    if segments.len() != SecretPath::SEGMENTS || segments.iter().any(|s| s.trim().is_empty()) {
        return Err(format!(
            "secret path `{path}` must have exactly {} non-empty segments, <vault>/<item>/<field>",
            SecretPath::SEGMENTS
        ));
    }
    Ok(())
}

validated_text!(
    Slug,
    "A name: lowercase kebab-case `[a-z0-9][a-z0-9-]*`, at most 63 characters.",
    check_slug
);

impl Slug {
    pub const MAX_LEN: usize = 63;
}

fn check_slug(name: &str) -> Result<(), String> {
    let mut chars = name.chars();
    let lower_or_digit = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    if name.len() <= Slug::MAX_LEN
        && chars.next().is_some_and(lower_or_digit)
        && chars.all(|c| lower_or_digit(c) || c == '-')
    {
        return Ok(());
    }
    Err(format!(
        "`{name}` must be lowercase kebab-case, [a-z0-9][a-z0-9-]*, at most {} characters",
        Slug::MAX_LEN
    ))
}

validated_text!(
    RuntimeId,
    "A workload's `kind`: the runtime it runs on, as a runtime plugin registers it (a slug). The parent system or environment target must provide it and the workload's plugin must support it. Changing a workload's kind is a migration, not an in-place update.",
    check_slug
);

validated_text!(
    AllowTarget,
    "A workload, system or network name, optionally narrowed to one of its declared ports: `mqtt` or `mqtt:1883`. A bare port is not a target.",
    check_allow_target
);

fn check_allow_target(target: &str) -> Result<(), String> {
    let (name, port) = target
        .split_once(':')
        .map_or((target, None), |(name, port)| (name, Some(port)));
    if name.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!(
            "`{target}` must name a workload, system or network; ports come from its manifest or `serves`"
        ));
    }
    check_slug(name)?;
    match port.map(str::parse::<u16>) {
        None | Some(Ok(_)) => Ok(()),
        Some(Err(_)) => Err(format!("`{target}`: the port after `:` must be 0 to 65535")),
    }
}

validated_text!(
    DatasetName,
    "A dataset name: one or more slugs joined by `/`, e.g. `backups/jellyfin`; it is the file's path under `datasets/` without `.toml`.",
    check_dataset_name
);

fn check_dataset_name(name: &str) -> Result<(), String> {
    name.split('/')
        .try_for_each(check_slug)
        .map_err(|e| format!("dataset name `{name}`: {e}"))
}

validated_text!(
    PortName,
    "A switch or device port as the device names it, e.g. `1/0/1`, `sfp-sfpplus1`: at most 64 characters, no whitespace or control characters.",
    check_device_identifier
);

validated_text!(
    InterfaceName,
    "A network interface as the OS names it, e.g. `vmbr0.10`, `enp5s0f1`: at most 64 characters, no whitespace or control characters.",
    check_device_identifier
);

pub const DEVICE_IDENTIFIER_MAX_LEN: usize = 64;

fn check_device_identifier(name: &str) -> Result<(), String> {
    if !name.is_empty()
        && name.chars().count() <= DEVICE_IDENTIFIER_MAX_LEN
        && !name.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Ok(());
    }
    Err(format!(
        "`{name}` must be 1 to {DEVICE_IDENTIFIER_MAX_LEN} characters with no whitespace or control characters"
    ))
}

validated_text!(
    Ssid,
    "A Wi-Fi network name: 1 to 32 bytes of UTF-8; spaces and capitals allowed.",
    check_ssid
);

impl Ssid {
    pub const MAX_BYTES: usize = 32;
}

fn check_ssid(ssid: &str) -> Result<(), String> {
    if (1..=Ssid::MAX_BYTES).contains(&ssid.len()) {
        return Ok(());
    }
    Err(format!(
        "SSID `{ssid}` must be 1 to {} bytes",
        Ssid::MAX_BYTES
    ))
}

validated_text!(
    HostLabel,
    "A hostname label (RFC 1123): 1 to 63 letters, digits and hyphens, not starting or ending with a hyphen.",
    check_host_label
);

impl HostLabel {
    pub const MAX_LEN: usize = 63;
}

fn check_host_label(label: &str) -> Result<(), String> {
    if (1..=HostLabel::MAX_LEN).contains(&label.len())
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return Ok(());
    }
    Err(format!(
        "`{label}` must be a hostname label: 1 to {} letters, digits and hyphens, not starting or ending with a hyphen",
        HostLabel::MAX_LEN
    ))
}

validated_text!(
    MacAddr,
    "A MAC address: six `:`-separated pairs of hex digits.",
    check_mac
);

impl MacAddr {
    pub const OCTETS: usize = 6;
}

fn check_mac(mac: &str) -> Result<(), String> {
    let octets = mac.split(':').collect::<Vec<_>>();
    if octets.len() == MacAddr::OCTETS
        && octets
            .iter()
            .all(|o| o.len() == 2 && o.chars().all(|c| c.is_ascii_hexdigit()))
    {
        return Ok(());
    }
    Err(format!(
        "`{mac}` must be a MAC address, six `:`-separated hex pairs"
    ))
}

validated_text!(
    HttpUrl,
    "An absolute `http` or `https` URL with a host.",
    check_http_url
);

fn check_http_url(url: &str) -> Result<(), String> {
    let invalid = || format!("`{url}` must be an absolute http or https URL with a host");
    let (scheme, rest) = url.split_once("://").ok_or_else(invalid)?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host_port = authority.rsplit('@').next().unwrap_or_default();
    let host = host_port
        .strip_prefix('[')
        .and_then(|v6| v6.split_once(']').map(|(host, _)| host))
        .unwrap_or_else(|| host_port.split(':').next().unwrap_or_default());
    if (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        && !host.is_empty()
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Ok(());
    }
    Err(invalid())
}

#[derive::orca_struct(
    eq,
    rename_all = "snake_case",
    description = "Where a secret lives. `source` names a declared secrets source and defaults to the one marked `default`."
)]
#[orca(deny_unknown)]
pub struct SecretRefDecl {
    #[orca(optional)]
    pub source: Option<String>,
    pub path: SecretPath,
}

#[derive::orca_struct(
    eq,
    rename_all = "snake_case",
    description = "A read and an admin credential. Polling and drift use only `read`."
)]
#[orca(deny_unknown)]
pub struct SplitCredential {
    pub read: SecretRefDecl,
    pub admin: SecretRefDecl,
}

#[derive::orca_struct(
    eq,
    serialize_only,
    verbatim,
    description = "A credential: one ref that serves as both read and admin, or a `{ read, admin }` pair."
)]
#[orca(untagged)]
pub enum CredentialDecl {
    Single(SecretRefDecl),
    Split(SplitCredential),
}

#[derive::orca_struct(
    eq,
    rename_all = "snake_case",
    description = "A route pinned on one network. Any omitted field stays derived."
)]
#[orca(deny_unknown)]
pub struct RouteAddress {
    pub network: String,
    #[orca(optional)]
    pub ipv4: Option<String>,
    #[orca(optional)]
    pub ipv6: Option<String>,
    #[orca(optional)]
    pub fqdn: Option<String>,
}

#[derive::orca_struct(
    eq,
    serialize_only,
    verbatim,
    description = "How something is reached on one network: a bare network name (everything derived) or a pinned `{ network, ipv4, ipv6 }`."
)]
#[orca(untagged)]
pub enum RouteDecl {
    FleetNetwork(String),
    Pinned(RouteAddress),
}

#[derive::orca_struct(
    eq,
    rename_all = "snake_case",
    description = "A forge repository: `source` is a declared release source, `path` is owner/repo. A private repo authenticates with its own credential, else its source's token."
)]
#[orca(deny_unknown)]
pub struct Repo {
    pub source: String,
    pub path: String,
    #[orca(optional)]
    pub private: Option<bool>,
    #[orca(optional)]
    pub credential: Option<SecretRefDecl>,
}

#[derive::orca_struct(copy, eq, default, rename_all = "kebab-case")]
pub enum ReleaseChannel {
    #[default]
    Stable,
    Beta,
}

#[derive::orca_struct(
    copy,
    eq,
    rename_all = "kebab-case",
    description = "Auto-apply only updates of this size: `patch` (x.y.Z) or `minor`."
)]
pub enum UpdateSize {
    Patch,
    Minor,
}

#[derive::orca_struct(
    copy,
    eq,
    serialize_only,
    verbatim,
    description = "`true` or `false`, or `\"patch\"` / `\"minor\"` to auto-apply only that size of update."
)]
#[orca(untagged)]
pub enum AutoUpdate {
    Toggle(bool),
    Only(UpdateSize),
}

#[derive::orca_struct(copy, eq, rename_all = "kebab-case")]
pub enum Untagged {
    Untagged,
}

#[derive::orca_struct(
    copy,
    eq,
    serialize_only,
    verbatim,
    description = "A VLAN: `\"untagged\"` (native on every trunk) or a numeric id."
)]
#[orca(untagged)]
pub enum Vlan {
    Native(Untagged),
    Id(u16),
}

#[derive::orca_struct(deserialize_only, no_schema, rename_all = "snake_case")]
#[orca(deny_unknown)]
struct CredentialFields {
    #[orca(optional)]
    source: Option<String>,
    #[orca(optional)]
    path: Option<SecretPath>,
    #[orca(optional)]
    read: Option<SecretRefDecl>,
    #[orca(optional)]
    admin: Option<SecretRefDecl>,
}

impl ByTomlType for CredentialDecl {
    const EXPECTING: &'static str = "a credential table, `{ source, path }` or `{ read, admin }`";

    fn from_table<'de, A: MapAccess<'de>>(table: A) -> Result<Self, A::Error> {
        let fields = CredentialFields::deserialize(MapAccessDeserializer::new(table))?;
        match fields {
            CredentialFields {
                source,
                path: Some(path),
                read: None,
                admin: None,
            } => Ok(Self::Single(SecretRefDecl { source, path })),
            CredentialFields {
                source: None,
                path: None,
                read: Some(read),
                admin: Some(admin),
            } => Ok(Self::Split(SplitCredential { read, admin })),
            CredentialFields { .. } => Err(de::Error::custom(Self::EXPECTING)),
        }
    }
}

impl ByTomlType for RouteDecl {
    const EXPECTING: &'static str = "a network name or a `{ network, ipv4, ipv6, fqdn }` table";

    fn from_text<E: de::Error>(network: &str) -> Result<Self, E> {
        Ok(Self::FleetNetwork(network.to_owned()))
    }

    fn from_table<'de, A: MapAccess<'de>>(table: A) -> Result<Self, A::Error> {
        RouteAddress::deserialize(MapAccessDeserializer::new(table)).map(Self::Pinned)
    }
}

impl ByTomlType for AutoUpdate {
    const EXPECTING: &'static str = "`true`, `false`, `\"patch\"` or `\"minor\"`";

    fn from_bool<E: de::Error>(toggle: bool) -> Result<Self, E> {
        Ok(Self::Toggle(toggle))
    }

    fn from_text<E: de::Error>(size: &str) -> Result<Self, E> {
        UpdateSize::deserialize(size.into_deserializer()).map(Self::Only)
    }
}

impl ByTomlType for Vlan {
    const EXPECTING: &'static str = "`\"untagged\"` or a VLAN id";

    fn from_integer<E: de::Error>(id: i64) -> Result<Self, E> {
        u16::try_from(id)
            .map(Self::Id)
            .map_err(|_| E::invalid_value(Unexpected::Signed(id), &Self::EXPECTING))
    }

    fn from_text<E: de::Error>(native: &str) -> Result<Self, E> {
        Untagged::deserialize(native.into_deserializer()).map(Self::Native)
    }
}

deserialize_by_toml_type!(CredentialDecl, RouteDecl, AutoUpdate, Vlan);

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct WorkloadEndpoint {
    pub workload: String,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct SystemEndpoint {
    pub system: String,
}

#[derive::orca_struct(
    eq,
    verbatim,
    description = "Where to reach something: `{ workload }` or `{ system }`, resolved through its routes in fallback order, or a URL for anything outside the fleet."
)]
#[orca(untagged)]
pub enum EndpointDecl {
    Url(HttpUrl),
    Workload(WorkloadEndpoint),
    System(SystemEndpoint),
}

#[derive::orca_struct(copy, eq, rename_all = "kebab-case")]
pub enum MountAccess {
    Ro,
    Rw,
}

#[derive::orca_struct(
    eq,
    rename_all = "snake_case",
    description = "The controller workload that manages this thing; that workload runs the managing plugin."
)]
#[orca(deny_unknown)]
pub struct ManagedBy {
    pub workload: String,
}

#[derive::orca_struct(copy, eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct RetentionCounts {
    #[orca(optional)]
    pub daily: Option<u32>,
    #[orca(optional)]
    pub weekly: Option<u32>,
    #[orca(optional)]
    pub monthly: Option<u32>,
}

#[derive::orca_struct(no_schema, partial_eq, verbatim)]
#[orca(transparent)]
pub struct PluginConfig(toml::Table);

impl PluginConfig {
    #[must_use]
    pub const fn table(&self) -> &toml::Table {
        &self.0
    }
}

impl utils::schemars::JsonSchema for PluginConfig {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "PluginConfig".into()
    }

    fn json_schema(_g: &mut utils::schemars::SchemaGenerator) -> utils::schemars::Schema {
        utils::schemars::json_schema!({
            "type": "object",
            "description": "Configuration owned by a plugin, typed by that plugin's schema.",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accepts<T: TryFrom<String>>(values: &[&str]) -> bool {
        values.iter().all(|v| T::try_from((*v).to_owned()).is_ok())
    }

    fn rejects<T: TryFrom<String>>(values: &[&str]) -> bool {
        values.iter().all(|v| T::try_from((*v).to_owned()).is_err())
    }

    #[test]
    fn slugs_are_lowercase_kebab() {
        assert!(accepts::<Slug>(&["node-a", "s3-offsite", "pg-dump", "0x"]));
        assert!(rejects::<Slug>(&[
            "",
            "-a",
            "Node",
            "pg_dump",
            "a/b",
            "a.b",
            &"a".repeat(64)
        ]));
    }

    #[test]
    fn allow_targets_are_names_with_an_optional_port() {
        assert!(accepts::<AllowTarget>(&["mqtt", "haos:8123", "lan"]));
        assert!(rejects::<AllowTarget>(&[
            "1883",
            "",
            "haos:",
            "haos:http",
            "Haos:80",
            "a:70000"
        ]));
    }

    #[test]
    fn dataset_names_are_slash_joined_slugs() {
        assert!(accepts::<DatasetName>(&[
            "backups",
            "backups/jellyfin",
            "data/media/4k"
        ]));
        assert!(rejects::<DatasetName>(&[
            "", "/a", "a/", "a//b", "a/B", "a_b/c"
        ]));
    }

    #[test]
    fn port_names_allow_vendor_notation() {
        assert!(accepts::<PortName>(&[
            "1/0/1",
            "sfp-sfpplus1",
            "ether1",
            "Gi1/0/24",
            "port:3"
        ]));
        assert!(rejects::<PortName>(&[
            "",
            "port 1",
            "a\tb",
            "a\u{7}",
            &"p".repeat(65)
        ]));
    }

    #[test]
    fn interface_names_allow_vlans_and_os_names() {
        assert!(accepts::<InterfaceName>(&[
            "vmbr0.10", "enp5s0f1", "eth0", "br_lan", "vtnet0"
        ]));
        assert!(rejects::<InterfaceName>(&["", "eth 0", "eth0\n"]));
    }

    #[test]
    fn ssids_are_up_to_32_bytes_of_utf8() {
        assert!(accepts::<Ssid>(&[
            "Home WiFi",
            "Café Guest",
            "x",
            &"s".repeat(32)
        ]));
        assert!(rejects::<Ssid>(&["", &"s".repeat(33), &"é".repeat(17)]));
    }

    #[test]
    fn http_urls_are_absolute_with_a_host() {
        assert!(accepts::<HttpUrl>(&[
            "https://c.example.com",
            "http://10.0.0.1:8080/x?y=1",
            "HTTPS://[fd00::1]:443/",
            "https://user@host.example"
        ]));
        assert!(rejects::<HttpUrl>(&[
            "gitea",
            "",
            "ftp://host",
            "https://",
            "https:///path",
            "https://:80",
            "//host",
            "https://ho st"
        ]));
    }

    #[test]
    fn host_labels_follow_rfc_1123() {
        assert!(accepts::<HostLabel>(&[
            "storage-b",
            "NAS01",
            "1host",
            &"h".repeat(63)
        ]));
        assert!(rejects::<HostLabel>(&[
            "",
            "-a",
            "a-",
            "a.b",
            "a_b",
            &"h".repeat(64)
        ]));
    }
}
