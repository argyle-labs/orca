//! Shopify Admin GraphQL passthrough. The variables and response body are
//! arbitrary upstream JSON (GraphQL response shapes vary per query) — the
//! documented opaque-payload escape hatch.
#![allow(clippy::disallowed_types)] // GraphQL request variables + response body are opaque upstream JSON.

use anyhow::{Context, Result, anyhow};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[schemars(
    description = "`body` is opaque — GraphQL response shapes vary per query and are not owned by orca."
)]
pub struct GraphqlProxyResult {
    pub status: u16,
    pub body: Value,
}

fn validate_repo(repo: &str) -> bool {
    !repo.is_empty()
        && repo
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-' || c == '_' || c == '.')
}

fn shopify_admin_version() -> String {
    shopify_admin_version_from(&utils::home::orca_config_path())
}

fn shopify_admin_version_from(config_path: &std::path::Path) -> String {
    #[derive(Deserialize, Default)]
    struct SpecsSection {
        shopify_admin_version: Option<String>,
    }
    #[derive(Deserialize, Default)]
    struct OrcaConfig {
        specs: Option<SpecsSection>,
    }
    std::fs::read_to_string(config_path)
        .ok()
        .and_then(|raw| toml::from_str::<OrcaConfig>(&raw).ok())
        .and_then(|cfg| cfg.specs?.shopify_admin_version)
        .unwrap_or_else(|| "2026-01".to_owned())
}

#[derive(Clone, Copy)]
pub struct ShopifyTarget<'a> {
    pub repo: &'a str,
    pub shop: &'a str,
    pub token: &'a str,
}

impl std::fmt::Debug for ShopifyTarget<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShopifyTarget")
            .field("repo", &self.repo)
            .field("shop", &self.shop)
            .field("token", &"<redacted>")
            .finish()
    }
}

pub async fn proxy_graphql(
    target: ShopifyTarget<'_>,
    query: &str,
    variables: Option<Value>,
    operation_name: Option<&str>,
) -> Result<GraphqlProxyResult> {
    if !validate_repo(target.repo) {
        return Err(anyhow!("invalid repo name"));
    }
    let version = shopify_admin_version();
    let trimmed = target.shop.trim().trim_end_matches('/');
    let shop_domain = if trimmed.contains('.') {
        trimmed.to_owned()
    } else {
        format!("{trimmed}.myshopify.com")
    };
    let url = format!("https://{shop_domain}/admin/api/{version}/graphql.json");

    let payload = crate::QueryPayload {
        query,
        variables: variables.as_ref(),
        operation_name,
    };

    let resp = utils::http::shared()
        .post(&url)
        .header("X-Shopify-Access-Token", target.token)
        .json(payload)
        .follow_redirects(false)
        .send_raw()
        .await
        .with_context(|| format!("POST {url}"))?;

    let status = resp.status;
    let body: Value = serde_json::from_slice(&resp.body).unwrap_or(Value::Null);
    Ok(GraphqlProxyResult { status, body })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validate_repo_accepts_safe_names() {
        assert!(validate_repo("acme-shopify-client"));
        assert!(validate_repo("a_b.c-1"));
        assert!(validate_repo("X"));
    }

    #[test]
    fn validate_repo_rejects_empty_and_punctuation() {
        assert!(!validate_repo(""));
        assert!(!validate_repo("../etc/passwd"));
        assert!(!validate_repo("name with space"));
        assert!(!validate_repo("a$b"));
    }

    #[tokio::test]
    async fn shopify_version_default_and_override_and_proxy_invalid_repo() {
        assert_eq!(
            shopify_admin_version_from(std::path::Path::new("/nonexistent/path/orca.toml")),
            "2026-01"
        );

        let dir = tempfile::tempdir().unwrap();
        let bad = dir.path().join("bad.toml");
        std::fs::write(&bad, "this is not toml = [[").unwrap();
        assert_eq!(shopify_admin_version_from(&bad), "2026-01");

        let empty = dir.path().join("empty.toml");
        std::fs::write(&empty, "[other]\nfoo = 1\n").unwrap();
        assert_eq!(shopify_admin_version_from(&empty), "2026-01");

        let good = dir.path().join("good.toml");
        std::fs::write(&good, "[specs]\nshopify_admin_version = \"2025-10\"\n").unwrap();
        assert_eq!(shopify_admin_version_from(&good), "2025-10");

        let Err(err) = proxy_graphql(
            ShopifyTarget {
                repo: "bad name",
                shop: "s",
                token: "t",
            },
            "{}",
            None,
            None,
        )
        .await
        else {
            panic!("expected invalid-repo error")
        };
        assert!(err.to_string().contains("invalid repo"));
    }

    #[test]
    fn graphql_proxy_result_round_trips_through_serde() {
        let r = GraphqlProxyResult {
            status: 200,
            body: json!({"data": 1}),
        };
        let s = serde_json::to_string(&r).unwrap();
        let back: GraphqlProxyResult = serde_json::from_str(&s).unwrap();
        assert_eq!(back.status, 200);
        assert_eq!(back.body, json!({"data": 1}));
    }
}
