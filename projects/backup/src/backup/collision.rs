use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Destination {
    pub kind: String,
    pub instance: String,
    pub backing_key: String,
    pub subpath: String,
    pub target: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shared: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnedDestination {
    pub owner: String,
    pub dest: Destination,
}

impl OwnedDestination {
    fn identity(&self) -> (&str, &str, &str) {
        (&self.owner, &self.dest.kind, &self.dest.instance)
    }

    fn party(&self) -> String {
        format!(
            "{}:{}/{} ({})",
            self.owner, self.dest.kind, self.dest.instance, self.dest.target
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collision {
    pub backing_key: String,
    pub party_a: String,
    pub party_b: String,
    pub path_a: String,
    pub path_b: String,
    pub nested: bool,
}

impl Collision {
    #[must_use]
    pub fn key(&self) -> String {
        let mut ends = [
            format!("{}|{}", self.party_a, self.path_a),
            format!("{}|{}", self.party_b, self.path_b),
        ];
        ends.sort();
        format!(
            "backup-collision:{}:{}::{}",
            self.backing_key, ends[0], ends[1]
        )
    }

    #[must_use]
    pub fn describe(&self) -> String {
        let rel = if self.nested {
            "nests under"
        } else {
            "collides with"
        };
        format!(
            "{} {} {} on backing {} ({} / {}). Point one at a distinct path.",
            self.party_a, rel, self.party_b, self.backing_key, self.path_a, self.path_b
        )
    }
}

fn components(subpath: &str) -> Vec<&str> {
    subpath
        .split('/')
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != ".")
        .collect()
}

fn overlap(a: &str, b: &str) -> Option<bool> {
    let (ca, cb) = (components(a), components(b));
    if ca.iter().zip(&cb).any(|(x, y)| x != y) {
        return None;
    }
    Some(ca.len() != cb.len())
}

#[must_use]
pub fn detect_collisions(dests: &[OwnedDestination]) -> Vec<Collision> {
    let mut out = Vec::new();
    for (i, a) in dests.iter().enumerate() {
        for b in dests.iter().skip(i + 1) {
            if a.dest.backing_key != b.dest.backing_key {
                continue;
            }
            if a.identity() == b.identity() && a.dest.subpath == b.dest.subpath {
                continue;
            }
            if a.dest.shared && b.dest.shared && a.dest.kind == b.dest.kind {
                continue;
            }
            if let Some(nested) = overlap(&a.dest.subpath, &b.dest.subpath) {
                out.push(Collision {
                    backing_key: a.dest.backing_key.clone(),
                    party_a: a.party(),
                    party_b: b.party(),
                    path_a: a.dest.subpath.clone(),
                    path_b: b.dest.subpath.clone(),
                    nested,
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dest(owner: &str, kind: &str, inst: &str, backing: &str, subpath: &str) -> OwnedDestination {
        OwnedDestination {
            owner: owner.to_owned(),
            dest: Destination {
                kind: kind.to_owned(),
                instance: inst.to_owned(),
                backing_key: backing.to_owned(),
                subpath: subpath.to_owned(),
                target: format!("{kind}/default"),
                shared: false,
            },
        }
    }

    fn shared(mut d: OwnedDestination) -> OwnedDestination {
        d.dest.shared = true;
        d
    }

    #[test]
    fn same_kind_on_a_shared_pool_is_intentional() {
        let a = dest(
            "node-15",
            "game-saves",
            "elden",
            "smb://nas/saves",
            "games/elden",
        );
        let b = dest(
            "dev-11",
            "game-saves",
            "elden",
            "smb://nas/saves",
            "games/elden",
        );
        assert!(detect_collisions(&[shared(a.clone()), shared(b.clone())]).is_empty());
        assert_eq!(detect_collisions(&[shared(a.clone()), b.clone()]).len(), 1);
        assert_eq!(detect_collisions(&[a, b]).len(), 1);
        let host = dest(
            "node-15",
            "host",
            "node-15",
            "smb://nas/saves",
            "games/elden",
        );
        let saves = dest(
            "dev-11",
            "game-saves",
            "elden",
            "smb://nas/saves",
            "games/elden",
        );
        assert_eq!(detect_collisions(&[shared(host), shared(saves)]).len(), 1);
    }

    #[test]
    fn different_hosts_same_nfs_folder_collide() {
        let d = vec![
            dest(
                "node-14",
                "host",
                "node-14",
                "nfs://nas/backups",
                "hosts/proxmox/node-14",
            ),
            dest(
                "node-17",
                "host",
                "node-17",
                "nfs://nas/backups",
                "hosts/proxmox/node-14",
            ),
        ];
        let c = detect_collisions(&d);
        assert_eq!(c.len(), 1);
        assert!(!c[0].nested);
        assert_eq!(c[0].backing_key, "nfs://nas/backups");
    }

    #[test]
    fn same_local_path_on_different_hosts_does_not_collide() {
        let d = vec![
            dest(
                "node-14",
                "host",
                "node-14",
                "local://node-14",
                "hosts/bare/node-14",
            ),
            dest(
                "node-17",
                "host",
                "node-17",
                "local://node-17",
                "hosts/bare/node-14",
            ),
        ];
        assert!(detect_collisions(&d).is_empty());
    }

    #[test]
    fn nested_paths_on_same_backing_collide() {
        let d = vec![
            dest("a", "host", "x", "nfs://nas/b", "hosts"),
            dest("b", "service", "y", "nfs://nas/b", "hosts/proxmox/node-14"),
        ];
        let c = detect_collisions(&d);
        assert_eq!(c.len(), 1);
        assert!(c[0].nested, "one path nests under the other");
    }

    #[test]
    fn disjoint_paths_same_backing_do_not_collide() {
        let d = vec![
            dest(
                "a",
                "host",
                "node-14",
                "nfs://nas/b",
                "hosts/proxmox/node-14",
            ),
            dest(
                "b",
                "host",
                "node-17",
                "nfs://nas/b",
                "hosts/proxmox/node-17",
            ),
        ];
        assert!(detect_collisions(&d).is_empty());
    }

    #[test]
    fn echoed_identical_row_is_not_a_collision() {
        let d = vec![
            dest(
                "node-14",
                "host",
                "node-14",
                "nfs://nas/b",
                "hosts/proxmox/node-14",
            ),
            dest(
                "node-14",
                "host",
                "node-14",
                "nfs://nas/b",
                "hosts/proxmox/node-14",
            ),
        ];
        assert!(detect_collisions(&d).is_empty());
    }

    #[test]
    fn collision_key_is_order_independent() {
        let a = dest("node-14", "host", "node-14", "nfs://nas/b", "p");
        let b = dest("node-17", "host", "node-17", "nfs://nas/b", "p");
        let c1 = detect_collisions(&[a.clone(), b.clone()]);
        let c2 = detect_collisions(&[b, a]);
        assert_eq!(c1[0].key(), c2[0].key());
    }
}
