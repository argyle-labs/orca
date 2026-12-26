use anyhow::{Context, Result, anyhow, bail};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigFormat {
    Json,
    Yaml,
    Toml,
    Xml,
}

impl ConfigFormat {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Yaml => "yaml",
            Self::Toml => "toml",
            Self::Xml => "xml",
        }
    }
}

#[must_use]
pub fn from_path(path: &Path) -> Option<ConfigFormat> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "json" => Some(ConfigFormat::Json),
        "yaml" | "yml" => Some(ConfigFormat::Yaml),
        "toml" => Some(ConfigFormat::Toml),
        "xml" => Some(ConfigFormat::Xml),
        _ => None,
    }
}

pub fn validate(fmt: ConfigFormat, bytes: &[u8]) -> Result<()> {
    match fmt {
        ConfigFormat::Json => {
            serde_json::from_slice::<serde::de::IgnoredAny>(bytes).map(|_| ())?;
        }
        ConfigFormat::Yaml => {
            let text = as_text(fmt, bytes)?;
            wire::yaml::from_str::<serde::de::IgnoredAny>(text).map(|_| ())?;
        }
        ConfigFormat::Toml => {
            let text = as_text(fmt, bytes)?;
            toml::from_str::<serde::de::IgnoredAny>(text).map(|_| ())?;
        }
        ConfigFormat::Xml => {
            let text = as_text(fmt, bytes)?;
            roxmltree::Document::parse(text).map(|_| ())?;
        }
    }
    Ok(())
}

pub fn validate_for_path(path: &Path, bytes: &[u8]) -> Result<()> {
    let Some(fmt) = from_path(path) else {
        return Ok(());
    };
    validate(fmt, bytes).with_context(|| {
        format!(
            "{} is not valid {}: refusing to write a config the service cannot parse",
            path.display(),
            fmt.as_str()
        )
    })
}

fn as_text(fmt: ConfigFormat, bytes: &[u8]) -> Result<&str> {
    std::str::from_utf8(bytes)
        .map_err(|e| anyhow!("{} content is not valid UTF-8: {e}", fmt.as_str()))
}

pub fn write_validated(path: &Path, contents: &[u8]) -> Result<()> {
    validate_for_path(path, contents)?;
    utils::atomic::write(path, contents)
}

pub fn guard(path: &Path, contents: &[u8], allow_unparseable: bool) -> Result<Option<String>> {
    let err = match validate_for_path(path, contents) {
        Ok(()) => return Ok(None),
        Err(e) => e,
    };
    if allow_unparseable {
        return Ok(Some(format!("{err:#}")));
    }
    Err(err.context(
        "pass --allow-unparseable to force the write (e.g. repairing an already-broken file)",
    ))
}

pub fn write_guarded(
    path: &Path,
    contents: &[u8],
    allow_unparseable: bool,
) -> Result<Option<String>> {
    let overridden = guard(path, contents, allow_unparseable)?;
    utils::atomic::write(path, contents)?;
    if overridden.is_some() {
        return Ok(overridden);
    }
    validate_file(path).with_context(|| {
        format!(
            "wrote {} but it does not parse when read back — the file on disk \
             is not what was validated",
            path.display()
        )
    })?;
    Ok(None)
}

pub fn validate_file(path: &Path) -> Result<()> {
    let bytes = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
    if bytes.is_empty() && from_path(path).is_some() {
        bail!("{} is empty: a config file with no content", path.display());
    }
    validate_for_path(path, &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const NETWORK_XML_GOOD: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<NetworkConfiguration xmlns:xsd="http://www.w3.org/2001/XMLSchema">
  <EnableHttps>false</EnableHttps>
  <PublicHttpPort>8096</PublicHttpPort>
  <LocalNetworkSubnets>
    <string>10.0.0.0/24</string>
  </LocalNetworkSubnets>
  <KnownProxies>
    <string>10.0.0.5</string>
  </KnownProxies>
  <PublishedServerUriBySubnet>
    <string>10.0.0.0/24=http://10.0.0.13:8096</string>
  </PublishedServerUriBySubnet>
</NetworkConfiguration>
"#;

    const NETWORK_XML_QUOTES_STRIPPED: &str = r"<?xml version=1.0 encoding=utf-8?>
<NetworkConfiguration xmlns:xsd=http://www.w3.org/2001/XMLSchema>
  <EnableHttps>false</EnableHttps>
  <KnownProxies>
    <string>10.0.0.5</string>
  </KnownProxies>
</NetworkConfiguration>
";

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn extension_maps_to_format_case_insensitively() {
        assert_eq!(from_path(&p("a.json")), Some(ConfigFormat::Json));
        assert_eq!(from_path(&p("a.YAML")), Some(ConfigFormat::Yaml));
        assert_eq!(from_path(&p("a.yml")), Some(ConfigFormat::Yaml));
        assert_eq!(from_path(&p("a.Toml")), Some(ConfigFormat::Toml));
        assert_eq!(
            from_path(&p("/etc/jellyfin/network.XML")),
            Some(ConfigFormat::Xml)
        );
        assert_eq!(from_path(&p("a.pem")), None);
        assert_eq!(from_path(&p("noext")), None);
    }

    #[test]
    fn json_valid_and_invalid() {
        validate(ConfigFormat::Json, br#"{"a": [1, 2], "b": null}"#).unwrap();
        assert!(validate(ConfigFormat::Json, br#"{"a": [1, 2,}"#).is_err());
    }

    #[test]
    fn yaml_valid_and_invalid() {
        validate(ConfigFormat::Yaml, b"a: 1\nb:\n  - x\n  - y\n").unwrap();
        assert!(validate(ConfigFormat::Yaml, b"a: [1, 2\nb: {").is_err());
    }

    #[test]
    fn toml_valid_and_invalid() {
        validate(ConfigFormat::Toml, b"[server]\nport = 8096\n").unwrap();
        assert!(validate(ConfigFormat::Toml, b"[server\nport = 8096\n").is_err());
    }

    #[test]
    fn xml_valid_and_invalid() {
        validate(ConfigFormat::Xml, NETWORK_XML_GOOD.as_bytes()).unwrap();
        assert!(validate(ConfigFormat::Xml, b"<a><b></a></b>").is_err());
    }

    #[test]
    fn the_jellyfin_corruption_is_rejected() {
        let err = validate_for_path(
            &p("/etc/jellyfin/network.xml"),
            NETWORK_XML_QUOTES_STRIPPED.as_bytes(),
        )
        .expect_err("stripped attribute quotes must not pass as well-formed XML");
        let msg = format!("{err:#}");
        assert!(msg.contains("network.xml"), "error names the path: {msg}");
        assert!(msg.contains("xml"), "error names the format: {msg}");
    }

    #[test]
    fn a_good_network_xml_passes_for_its_path() {
        validate_for_path(&p("/etc/jellyfin/network.xml"), NETWORK_XML_GOOD.as_bytes()).unwrap();
    }

    #[test]
    fn unknown_extension_passes_through_untouched() {
        validate_for_path(
            &p("/etc/ssl/mesh.pem"),
            b"-----BEGIN CERTIFICATE-----\nAA==\n",
        )
        .unwrap();
        validate_for_path(&p("/etc/hosts"), b"10.0.0.1 gateway\n").unwrap();
        validate_for_path(&p("/opt/app/blob.bin"), &[0xff, 0x00, 0xfe]).unwrap();
    }

    #[test]
    fn non_utf8_in_a_known_text_format_is_reported_not_silently_accepted() {
        assert!(validate(ConfigFormat::Toml, &[0xff, 0xfe, b'a']).is_err());
    }

    #[test]
    fn write_validated_refuses_bad_and_accepts_good() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("network.xml");
        assert!(write_validated(&path, NETWORK_XML_QUOTES_STRIPPED.as_bytes()).is_err());
        assert!(!path.exists(), "a refused write must not touch the target");
        write_validated(&path, NETWORK_XML_GOOD.as_bytes()).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), NETWORK_XML_GOOD.as_bytes());
    }

    #[test]
    fn validate_file_catches_an_already_broken_file_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("network.xml");
        std::fs::write(&path, NETWORK_XML_QUOTES_STRIPPED).unwrap();
        assert!(validate_file(&path).is_err());
        std::fs::write(&path, NETWORK_XML_GOOD).unwrap();
        validate_file(&path).unwrap();
        std::fs::write(&path, b"").unwrap();
        assert!(
            validate_file(&path).is_err(),
            "an empty config is a lost config"
        );
    }
}
