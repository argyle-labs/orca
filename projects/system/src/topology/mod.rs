use contract::TopologyClaim;

mod proxmox;

pub async fn collect_claims() -> Vec<TopologyClaim> {
    let mut out = Vec::new();
    for collector in contract::topology::collectors() {
        match collector.collect_claims().await {
            Ok(mut v) => out.append(&mut v),
            Err(e) => {
                let key = format!("topology:collect:{}", collector.name());
                if plugin_toolkit::logging::should_warn_throttled(
                    &key,
                    std::time::Duration::from_mins(5),
                ) {
                    tracing::warn!(
                        provider = %collector.name(),
                        error = %e,
                        "topology: plugin collector failed",
                    );
                }
            }
        }
    }

    if should_run_incore_proxmox(&out, crate::capability::is_available("proxmox")) {
        out.append(&mut proxmox::collect_all());
    }

    assign_claim_uuids(&mut out);
    out
}

fn should_run_incore_proxmox(existing: &[TopologyClaim], proxmox_capable: bool) -> bool {
    proxmox_capable && !existing.iter().any(|c| c.provider == "proxmox")
}

fn assign_claim_uuids(claims: &mut [TopologyClaim]) {
    let res = db::pool::with_pooled_or_open(|conn| {
        for c in claims.iter_mut() {
            match identities::claim_identity::resolve_or_mint(
                conn,
                &c.provider,
                &c.provider_instance,
                &c.kind,
                &c.id,
            ) {
                Ok(uuid) => c.uuid = uuid,
                Err(e) => tracing::warn!(
                    provider = %c.provider, kind = %c.kind, native_id = %c.id,
                    error = %e, "topology: claim-id mint failed",
                ),
            }
        }
        Ok(())
    });
    if let Err(e) = res {
        tracing::warn!(error = %e, "topology: claim-id db unavailable; ids deferred");
    }
    assign_stack_uuids(claims, crate::unit_identity::resolve_or_mint);
}

fn assign_stack_uuids(
    claims: &mut [TopologyClaim],
    resolve: impl Fn(&str) -> anyhow::Result<utils::id::Id>,
) {
    let mut by_stack: std::collections::HashMap<String, Option<utils::id::Id>> =
        std::collections::HashMap::new();
    for c in claims.iter_mut() {
        c.stack_uuid = None;
        let Some(sid) = c.stack_key().map(str::to_owned) else {
            continue;
        };
        c.stack_uuid
            .clone_from(by_stack.entry(sid).or_insert_with_key(|sid| {
                resolve(sid)
                    .inspect_err(|e| {
                        tracing::warn!(
                            service_identity = %sid, error = %format!("{e:#}"),
                            "topology: stack-id mint failed",
                        );
                    })
                    .ok()
            }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn collect_claims_empty_when_nothing_registered() {
        assert!(!crate::capability::is_available("proxmox"));
        assert!(contract::topology::collectors().is_empty());
        let claims = collect_claims().await;
        assert!(claims.is_empty());
    }

    fn proxmox_claim(id: &str, provider_instance: &str) -> TopologyClaim {
        TopologyClaim {
            kind: "vm".to_owned(),
            id: id.to_owned(),
            name: format!("guest-{id}"),
            macs: vec!["02:00:00:00:00:01".to_owned()],
            provider: "proxmox".to_owned(),
            provider_instance: provider_instance.to_owned(),
            ..Default::default()
        }
    }

    #[test]
    fn incore_fallback_suppressed_when_plugin_covers_proxmox() {
        let out = vec![proxmox_claim("100", "delta")];
        assert!(!should_run_incore_proxmox(&out, true));
        assert_eq!(out.iter().filter(|c| c.id == "100").count(), 1);
    }

    #[test]
    fn incore_fallback_runs_on_bare_pve_without_endpoint() {
        assert!(should_run_incore_proxmox(&[], true));
    }

    fn container_in(sid: Option<&str>, id: &str) -> TopologyClaim {
        TopologyClaim {
            kind: "container".to_owned(),
            id: id.to_owned(),
            provider: "docker".to_owned(),
            provider_instance: "local".to_owned(),
            service_identity: sid.map(str::to_owned),
            ..Default::default()
        }
    }

    #[test]
    fn stack_uuids_are_minted_once_per_stack_at_ingest() {
        let resolved = std::cell::Cell::new(0);
        let minted = utils::id::Id::mint();
        let mut claims = vec![
            container_in(Some("h\u{1f}/opt/stacks/arr"), "a"),
            container_in(Some("h\u{1f}/opt/stacks/arr"), "b"),
            container_in(None, "c"),
        ];
        assign_stack_uuids(&mut claims, |_| {
            resolved.set(resolved.get() + 1);
            Ok(minted.clone())
        });
        assert_eq!(resolved.get(), 1);
        assert_eq!(claims[0].stack_uuid.as_ref(), Some(&minted));
        assert_eq!(claims[1].stack_uuid.as_ref(), Some(&minted));
        assert_eq!(claims[2].stack_uuid, None);
    }

    #[test]
    fn a_failed_stack_mint_leaves_the_stack_unassigned() {
        let mut claims = vec![container_in(Some("h\u{1f}/opt/stacks/arr"), "a")];
        claims[0].stack_uuid = Some(utils::id::Id::mint());
        assign_stack_uuids(&mut claims, |_| anyhow::bail!("db down"));
        assert_eq!(claims[0].stack_uuid, None, "a stale reported id is cleared");
    }

    #[test]
    fn incore_fallback_never_runs_when_not_proxmox_capable() {
        assert!(!should_run_incore_proxmox(&[], false));
        assert!(!should_run_incore_proxmox(
            &[proxmox_claim("1", "x")],
            false
        ));
    }
}
