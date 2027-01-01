use std::fmt;

use serde::{Deserialize, Serialize, Serializer};
use zeroize::{Zeroize, ZeroizeOnDrop};

#[orca_macros::object(serialize_only, eq, hash, verbatim)]
#[orca(transparent)]
#[schemars(extend("x-orca-ref" = "secret"))]
pub struct SecretRef(String);

impl SecretRef {
    pub fn parse(s: impl Into<String>) -> Result<Self, String> {
        let s = s.into();
        if is_canonical(&s) {
            Ok(Self(s))
        } else {
            Err(
                "secret_ref must be <scheme>://... or a dotted secret name like proxmox.lab.token"
                    .into(),
            )
        }
    }

    pub fn from_stored(s: impl Into<String>) -> Result<Self, String> {
        let s = s.into();
        if is_canonical(&s) || is_legacy(&s) {
            Ok(Self(s))
        } else {
            Err("stored secret_ref is empty or malformed".into())
        }
    }

    #[must_use]
    pub fn is_canonical(&self) -> bool {
        is_canonical(&self.0)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SecretRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for SecretRef {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::parse(String::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}

fn is_name_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn is_canonical(s: &str) -> bool {
    let scheme_ref = s.split_once("://").is_some_and(|(scheme, rest)| {
        !scheme.is_empty()
            && !rest.is_empty()
            && scheme
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
            && !rest.chars().any(char::is_whitespace)
            && !rest.split(['/', '\\']).any(|seg| seg == "..")
    });
    scheme_ref || (s.split('.').count() >= 2 && s.split('.').all(is_name_segment))
}

fn is_legacy(s: &str) -> bool {
    is_name_segment(s)
        || s.strip_prefix("secret:")
            .is_some_and(|rest| is_canonical(rest) || is_name_segment(rest))
}

pub struct Secret<T: Zeroize>(T);

impl<T: Zeroize> Secret<T> {
    pub const fn new(value: T) -> Self {
        Self(value)
    }

    pub const fn expose_secret(&self) -> &T {
        &self.0
    }

    pub fn serialize_exposed<S: Serializer>(secret: &Self, s: S) -> Result<S::Ok, S::Error>
    where
        T: Serialize,
    {
        secret.0.serialize(s)
    }
}

pub trait Exposable {
    fn serialize_revealed<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error>;
}

impl<T: Zeroize + Serialize> Exposable for Secret<T> {
    fn serialize_revealed<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(s)
    }
}

impl<E: Exposable> Exposable for Option<E> {
    fn serialize_revealed<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Some(inner) => inner.serialize_revealed(s),
            None => s.serialize_none(),
        }
    }
}

pub fn serialize_exposed<E: Exposable, S: Serializer>(value: &E, s: S) -> Result<S::Ok, S::Error> {
    value.serialize_revealed(s)
}

impl<T: Zeroize> From<T> for Secret<T> {
    fn from(value: T) -> Self {
        Self(value)
    }
}

impl<T: Zeroize + Clone> Clone for Secret<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T: Zeroize> Drop for Secret<T> {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl<T: Zeroize> ZeroizeOnDrop for Secret<T> {}

impl<T: Zeroize> fmt::Debug for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

impl<'de, T: Zeroize + Deserialize<'de>> Deserialize<'de> for Secret<T> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        T::deserialize(d).map(Self)
    }
}

struct ByteCount(usize);

impl std::io::Write for ByteCount {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub fn to_zeroizing_json<T: Serialize + ?Sized>(
    value: &T,
) -> serde_json::Result<zeroize::Zeroizing<Vec<u8>>> {
    let mut count = ByteCount(0);
    serde_json::to_writer(&mut count, value)?;
    let mut out = zeroize::Zeroizing::new(Vec::with_capacity(count.0));
    serde_json::to_writer(&mut *out, value)?;
    Ok(out)
}

#[must_use]
pub fn mask_key(key: &str) -> String {
    let count = key.chars().count();
    if count > 12 {
        let prefix: String = key.chars().take(8).collect();
        let suffix: String = key.chars().skip(count - 4).collect();
        format!("{prefix}…{suffix}")
    } else {
        "****".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::ops::Deref;

    static_assertions::assert_impl_all!(Secret<String>: ZeroizeOnDrop);

    static_assertions::assert_not_impl_any!(
        Secret<String>: Deref,
        AsRef<str>,
        AsRef<OsStr>,
        AsRef<[u8]>,
        Into<String>,
        Serialize,
        fmt::Display
    );

    #[test]
    fn zeroizing_json_is_written_into_one_exact_allocation() {
        #[orca_macros::object(serialize_only, no_schema, verbatim, no_clone, no_debug)]
        struct Wire {
            key: String,
        }
        let value = Wire {
            key: "a\nb".repeat(500),
        };
        let bytes = to_zeroizing_json(&value).unwrap();
        assert_eq!(*bytes, serde_json::to_vec(&value).unwrap());
        assert_eq!(bytes.capacity(), bytes.len());
    }

    #[test]
    fn formatting_redacts() {
        let s = Secret::new("hunter2".to_owned());
        assert_eq!(format!("{s:?}"), "<redacted>");
        assert_eq!(s.expose_secret(), "hunter2");
    }

    #[test]
    fn serialize_requires_opt_in() {
        #[orca_macros::object(serialize_only, no_schema, verbatim, no_clone, no_debug)]
        struct Wire {
            #[orca(serialize_with = "Secret::serialize_exposed")]
            v: Secret<String>,
        }
        let w = Wire {
            v: Secret::new("x".into()),
        };
        assert_eq!(serde_json::to_string(&w).unwrap(), r#"{"v":"x"}"#);
    }

    #[test]
    fn secret_ref_validates() {
        assert!(SecretRef::parse("onepassword://vault/item").is_ok());
        assert!(SecretRef::parse("proxmox.lab.token").is_ok());
        assert!(SecretRef::parse("plain").is_err());
        assert!(SecretRef::parse("secret:a.b").is_err());
        assert_eq!(
            serde_json::to_string(&SecretRef::parse("a.b").unwrap()).unwrap(),
            r#""a.b""#
        );
    }

    #[test]
    fn stored_legacy_refs_still_load() {
        for legacy in ["github_token", "secret:cred-ref", "secret:a.b"] {
            assert!(serde_json::from_value::<SecretRef>(serde_json::json!(legacy)).is_err());
            let r = SecretRef::from_stored(legacy).unwrap();
            assert!(!r.is_canonical());
        }
        assert!(SecretRef::from_stored("a.b").unwrap().is_canonical());
        for bad in ["", " ", "a b", "secret:"] {
            assert!(SecretRef::from_stored(bad).is_err());
        }
    }

    #[test]
    fn traversal_after_scheme_is_rejected() {
        for bad in ["x://../../etc", "file://a/../b", "x://..", "x://a\\..\\b"] {
            assert!(SecretRef::parse(bad).is_err(), "{bad}");
            assert!(SecretRef::from_stored(bad).is_err(), "{bad}");
        }
        assert!(SecretRef::parse("x://a..b/c").is_ok());
    }

    #[test]
    fn mask_key_shows_first_eight_and_last_four_of_a_long_key() {
        let masked = mask_key("sk-ant-api03-abcdefghijklmnopqrstuvwxyz");
        assert!(masked.starts_with("sk-ant-a"), "prefix wrong: {masked}");
        assert!(masked.ends_with("wxyz"), "suffix wrong: {masked}");
        assert!(masked.contains('…'), "no ellipsis: {masked}");
        assert_eq!(mask_key("abcdefghijklm"), "abcdefgh…jklm");
    }

    #[test]
    fn mask_key_hides_a_key_of_twelve_chars_or_fewer() {
        assert_eq!(mask_key(""), "****");
        assert_eq!(mask_key("short"), "****");
        assert_eq!(mask_key("abcdefghijkl"), "****");
    }
}
