use files::config_format::ConfigFormat;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseFailure {
    pub signature: &'static str,
    pub format: Option<ConfigFormat>,
    pub path: Option<String>,
    pub line: String,
}

struct ParseRule {
    signature: &'static str,
    needle: &'static str,
    format: Option<ConfigFormat>,
}

const RULES: &[ParseRule] = &[
    ParseRule {
        signature: "dotnet-xml",
        needle: "there is an error in xml document",
        format: Some(ConfigFormat::Xml),
    },
    ParseRule {
        signature: "dotnet-config-load",
        needle: "error loading configuration file",
        format: Some(ConfigFormat::Xml),
    },
    ParseRule {
        signature: "xml-exception",
        needle: "xmlexception",
        format: Some(ConfigFormat::Xml),
    },
    ParseRule {
        signature: "libxml-parser",
        needle: "xml parser error",
        format: Some(ConfigFormat::Xml),
    },
    ParseRule {
        signature: "xml-not-well-formed",
        needle: "not well-formed",
        format: Some(ConfigFormat::Xml),
    },
    ParseRule {
        signature: "pyyaml-scanner",
        needle: "yaml.scanner.scannererror",
        format: Some(ConfigFormat::Yaml),
    },
    ParseRule {
        signature: "pyyaml-parser",
        needle: "yaml.parser.parsererror",
        format: Some(ConfigFormat::Yaml),
    },
    ParseRule {
        signature: "yaml-mapping-values",
        needle: "mapping values are not allowed",
        format: Some(ConfigFormat::Yaml),
    },
    ParseRule {
        signature: "yaml-expected-colon",
        needle: "could not find expected ':'",
        format: Some(ConfigFormat::Yaml),
    },
    ParseRule {
        signature: "yaml-generic",
        needle: "error parsing yaml",
        format: Some(ConfigFormat::Yaml),
    },
    ParseRule {
        signature: "python-json-decode",
        needle: "jsondecodeerror",
        format: Some(ConfigFormat::Json),
    },
    ParseRule {
        signature: "go-json-unmarshal",
        needle: "cannot unmarshal",
        format: Some(ConfigFormat::Json),
    },
    ParseRule {
        signature: "serde-json-expected-value",
        needle: "expected value at line",
        format: Some(ConfigFormat::Json),
    },
    ParseRule {
        signature: "js-json-parse",
        needle: "unexpected token",
        format: Some(ConfigFormat::Json),
    },
    ParseRule {
        signature: "json-invalid",
        needle: "invalid json",
        format: Some(ConfigFormat::Json),
    },
    ParseRule {
        signature: "toml-invalid",
        needle: "invalid toml",
        format: Some(ConfigFormat::Toml),
    },
    ParseRule {
        signature: "toml-expected-equals",
        needle: "expected an equals",
        format: Some(ConfigFormat::Toml),
    },
    ParseRule {
        signature: "failed-to-parse-config",
        needle: "failed to parse config",
        format: None,
    },
    ParseRule {
        signature: "malformed-config",
        needle: "malformed configuration",
        format: None,
    },
    ParseRule {
        signature: "config-parse-error",
        needle: "error parsing configuration",
        format: None,
    },
];

const fn is_path_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '~' | '+' | '@')
}

#[must_use]
pub fn extract_path(line: &str) -> Option<String> {
    let mut best: Option<String> = None;
    for (i, _) in line.char_indices() {
        if i > 0 {
            let prev = line.get(..i)?.chars().next_back()?;
            if is_path_char(prev) {
                continue;
            }
        }
        let tail = line.get(i..).unwrap_or_default();
        let end = tail.find(|c: char| !is_path_char(c)).unwrap_or(tail.len());
        let tok = tail.get(..end).unwrap_or_default().trim_end_matches('.');
        if tok.len() < 3 {
            continue;
        }
        if files::config_format::from_path(std::path::Path::new(tok)).is_some()
            && !tok.starts_with('.')
            && best.is_none()
        {
            best = Some(tok.to_owned());
        }
    }
    best
}

#[must_use]
pub fn scan(log: &str) -> Vec<ParseFailure> {
    let mut out = Vec::new();
    for raw in log.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if let Some(rule) = RULES.iter().find(|r| lower.contains(r.needle)) {
            out.push(ParseFailure {
                signature: rule.signature,
                format: rule.format,
                path: extract_path(line),
                line: line.to_owned(),
            });
        }
    }
    out
}

#[must_use]
pub fn distinct(failures: &[ParseFailure]) -> Vec<ParseFailure> {
    let mut seen: Vec<(&str, Option<&str>)> = Vec::new();
    let mut out = Vec::new();
    for f in failures {
        let key = (f.signature, f.path.as_deref());
        if !seen.contains(&key) {
            seen.push(key);
            out.push(f.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_the_node_13_jellyfin_xml_failure() {
        let log = "[2026-03-15 04:12:07] [ERR] [1] Emby.Server.Implementations.\
                   AppBase.BaseConfigurationManager: Error loading configuration \
                   file: /etc/jellyfin/network.xml";
        let found = scan(log);
        assert_eq!(found.len(), 1, "expected exactly one finding: {found:?}");
        assert_eq!(found[0].signature, "dotnet-config-load");
        assert_eq!(found[0].format, Some(ConfigFormat::Xml));
        assert_eq!(found[0].path.as_deref(), Some("/etc/jellyfin/network.xml"));
    }

    #[test]
    fn detects_dotnet_xml_document_error_without_a_path() {
        let found =
            scan("System.InvalidOperationException: There is an error in XML document (3, 42).");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].signature, "dotnet-xml");
        assert_eq!(found[0].path, None);
        assert!(found[0].line.contains("(3, 42)"), "evidence is preserved");
    }

    #[test]
    fn detects_each_format_family() {
        let cases = [
            (
                "yaml.scanner.ScannerError: mapping values are not allowed here",
                ConfigFormat::Yaml,
            ),
            (
                "json.decoder.JSONDecodeError: Expecting ',' delimiter: line 4",
                ConfigFormat::Json,
            ),
            ("Error: invalid TOML in config.toml", ConfigFormat::Toml),
            ("XmlException: unexpected end of file", ConfigFormat::Xml),
        ];
        for (line, want) in cases {
            let found = scan(line);
            assert_eq!(found.len(), 1, "no finding for {line:?}");
            assert_eq!(found[0].format, Some(want), "wrong format for {line:?}");
        }
    }

    #[test]
    fn healthy_and_unrelated_error_lines_do_not_match() {
        let log = "\
[INFO] Loaded configuration from /etc/jellyfin/network.xml
[WARN] HTTP 500 from https://api.example.com/v1/items
[ERROR] Connection refused connecting to 10.0.0.5:8096
[ERROR] Failed to open file /mnt/data/show.mkv: No such file or directory
[INFO] error rate nominal
[ERROR] FFmpeg exited with code 254";
        assert_eq!(scan(log), vec![], "false positive on healthy log");
    }

    #[test]
    fn a_specific_rule_wins_over_a_generic_one_on_the_same_line() {
        let found =
            scan("Error loading configuration file: failed to parse config /app/settings.xml");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].signature, "dotnet-config-load");
    }

    #[test]
    fn scan_reports_every_line_but_distinct_collapses_restart_spam() {
        let log = "\
Error loading configuration file: /etc/jellyfin/network.xml
Error loading configuration file: /etc/jellyfin/network.xml
Error loading configuration file: /etc/jellyfin/encoding.xml";
        let all = scan(log);
        assert_eq!(all.len(), 3, "scan is per-line");
        let uniq = distinct(&all);
        assert_eq!(uniq.len(), 2, "two broken files, not three log lines");
        assert_eq!(uniq[0].path.as_deref(), Some("/etc/jellyfin/network.xml"));
        assert_eq!(uniq[1].path.as_deref(), Some("/etc/jellyfin/encoding.xml"));
    }

    #[test]
    fn extract_path_prefers_a_known_config_extension_over_other_tokens() {
        let line = "Emby.Server.Implementations: GET /web/index.html failed; \
                    reloading /etc/jellyfin/system.xml";
        assert_eq!(
            extract_path(line).as_deref(),
            Some("/etc/jellyfin/system.xml")
        );
    }

    #[test]
    fn extract_path_returns_none_rather_than_guessing() {
        assert_eq!(
            extract_path("There is an error in XML document (1, 1)"),
            None
        );
        assert_eq!(extract_path("could not read .xml"), None);
    }

    #[test]
    fn trailing_sentence_punctuation_is_not_part_of_the_path() {
        let found = scan("Error loading configuration file: /etc/app/conf.json.");
        assert_eq!(found[0].path.as_deref(), Some("/etc/app/conf.json"));
    }

    #[test]
    fn matching_is_case_insensitive() {
        let found = scan("ERROR LOADING CONFIGURATION FILE: /etc/a/b.XML");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].signature, "dotnet-config-load");
    }

    #[test]
    fn empty_and_blank_input_is_not_a_finding() {
        assert_eq!(scan(""), vec![]);
        assert_eq!(scan("\n\n   \n"), vec![]);
    }
}
