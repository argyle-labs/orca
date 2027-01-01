#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MountKind {
    Bind,
    Volume,
    Network,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountSpec {
    pub id: String,
    pub source: String,
    pub target: String,
    pub kind: MountKind,
    pub size_limit_bytes: Option<u64>,
    pub read_only: bool,
    pub on_host_root_fs: bool,
    pub consumed: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Risk {
    UnboundedOnHostRootFs,
    UnboundedScratch,
    UnusedProvisioned,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountFinding {
    pub id: String,
    pub risk: Risk,
    pub detail: String,
}

fn classify(m: &MountSpec) -> Option<MountFinding> {
    let unbounded = m.kind == MountKind::Bind && m.size_limit_bytes.is_none() && !m.read_only;
    if unbounded {
        let (risk, detail) = if m.on_host_root_fs {
            (
                Risk::UnboundedOnHostRootFs,
                format!(
                    "`{}` is a writable bind mount with no size cap, and its source shares \
                     a filesystem with the host root. A guest writing to `{}` consumes the \
                     hypervisor's own storage, so filling it takes down every guest on this \
                     node, not just this one. Bind mounts cannot be quota'd — move the \
                     source to a dedicated volume, or cap the writer.",
                    m.source, m.target
                ),
            )
        } else {
            (
                Risk::UnboundedScratch,
                format!(
                    "`{}` is a writable bind mount with no size cap. A guest writing to \
                     `{}` is bounded only by that filesystem's free space. Bind mounts \
                     cannot be quota'd — use a dedicated volume if the writer is unbounded.",
                    m.source, m.target
                ),
            )
        };
        return Some(MountFinding {
            id: m.id.clone(),
            risk,
            detail,
        });
    }
    if m.consumed == Some(false) {
        return Some(MountFinding {
            id: m.id.clone(),
            risk: Risk::UnusedProvisioned,
            detail: format!(
                "`{}` is mounted at `{}` and consuming capacity, but nothing is known to \
                 use it. Confirm before removing — an idle mount and an unused one look \
                 identical from here.",
                m.source, m.target
            ),
        });
    }
    None
}

pub fn audit(mounts: &[MountSpec]) -> Vec<MountFinding> {
    let mut out: Vec<MountFinding> = mounts.iter().filter_map(classify).collect();
    out.sort_by_key(|f| f.risk);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bind(id: &str, source: &str, target: &str) -> MountSpec {
        MountSpec {
            id: id.to_owned(),
            source: source.to_owned(),
            target: target.to_owned(),
            kind: MountKind::Bind,
            size_limit_bytes: None,
            read_only: false,
            on_host_root_fs: false,
            consumed: None,
        }
    }

    #[test]
    fn the_node_13_jellyfin_transcode_shape_is_the_top_risk() {
        let m = MountSpec {
            on_host_root_fs: true,
            ..bind("113:mp2", "/srv/jellyfin-transcode", "/transcode")
        };
        let f = classify(&m).expect("must be reported");
        assert_eq!(f.risk, Risk::UnboundedOnHostRootFs);
        assert_eq!(f.id, "113:mp2");
        assert!(f.detail.contains("every guest on this node"));
        assert!(
            f.detail.contains("cannot be quota'd"),
            "names the constraint"
        );
    }

    #[test]
    fn uncapped_bind_on_its_own_filesystem_is_lesser_but_still_reported() {
        let f = classify(&bind("113:mp2", "/srv/scratch", "/transcode")).expect("reported");
        assert_eq!(f.risk, Risk::UnboundedScratch);
        assert!(
            !f.detail.contains("every guest"),
            "must not overstate blast radius"
        );
    }

    #[test]
    fn a_read_only_bind_mount_cannot_grow_and_is_not_a_finding() {
        let m = MountSpec {
            read_only: true,
            on_host_root_fs: true,
            ..bind("115:mp0", "/mnt/data", "/mnt/data")
        };
        assert_eq!(classify(&m), None, "ro=1 cannot fill anything");
    }

    #[test]
    fn a_capped_bind_mount_is_not_a_finding() {
        let m = MountSpec {
            size_limit_bytes: Some(32 * 1024 * utils::bytes::MIB),
            on_host_root_fs: true,
            ..bind("113:mp2", "/srv/jellyfin-transcode", "/transcode")
        };
        assert_eq!(classify(&m), None);
    }

    #[test]
    fn volume_and_network_mounts_are_bounded_elsewhere() {
        for kind in [MountKind::Volume, MountKind::Network] {
            let m = MountSpec {
                kind,
                ..bind("x:mp0", "//nas-11/data", "/mnt/data")
            };
            assert_eq!(classify(&m), None, "{kind:?} must not be flagged");
        }
    }

    #[test]
    fn a_mount_nothing_consumes_is_reported_as_unused() {
        let m = MountSpec {
            kind: MountKind::Network,
            consumed: Some(false),
            ..bind("109:mp0", "//nas-11/old-backups", "/mnt/backups")
        };
        let f = classify(&m).expect("reported");
        assert_eq!(f.risk, Risk::UnusedProvisioned);
        assert!(
            f.detail.contains("Confirm before removing"),
            "must not imply safe to delete"
        );
    }

    #[test]
    fn unknown_consumption_is_never_reported_as_unused() {
        let m = MountSpec {
            kind: MountKind::Network,
            consumed: None,
            ..bind("109:mp0", "//nas-11/data", "/mnt/backups")
        };
        assert_eq!(classify(&m), None, "None must not become a finding");
    }

    #[test]
    fn a_consumed_mount_is_not_a_finding() {
        let m = MountSpec {
            kind: MountKind::Network,
            consumed: Some(true),
            ..bind("109:mp0", "//nas-11/data", "/mnt/backups")
        };
        assert_eq!(classify(&m), None);
    }

    #[test]
    fn an_uncapped_and_unused_mount_reports_only_the_uncapped_risk() {
        let m = MountSpec {
            consumed: Some(false),
            on_host_root_fs: true,
            ..bind("113:mp2", "/srv/jellyfin-transcode", "/transcode")
        };
        let f = classify(&m).expect("reported");
        assert_eq!(f.risk, Risk::UnboundedOnHostRootFs, "severity must win");
        assert_eq!(audit(&[m]).len(), 1, "must not double-count one mount");
    }

    #[test]
    fn audit_ranks_most_severe_first_and_is_stable_within_a_rank() {
        let mounts = vec![
            MountSpec {
                kind: MountKind::Network,
                consumed: Some(false),
                ..bind("a", "//nas-11/x", "/x")
            },
            bind("b", "/srv/scratch", "/scratch"),
            MountSpec {
                on_host_root_fs: true,
                ..bind("c", "/srv/transcode", "/transcode")
            },
            bind("d", "/srv/other", "/other"),
        ];
        let got = audit(&mounts);
        let ids: Vec<&str> = got.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(ids, vec!["c", "b", "d", "a"]);
    }

    #[test]
    fn a_healthy_fleet_produces_an_empty_report() {
        let mounts = vec![
            MountSpec {
                kind: MountKind::Network,
                consumed: Some(true),
                ..bind("a", "//nas-11/data", "/mnt/data")
            },
            MountSpec {
                read_only: true,
                ..bind("b", "/mnt/data", "/mnt/data")
            },
        ];
        assert_eq!(audit(&mounts), vec![]);
    }
}
