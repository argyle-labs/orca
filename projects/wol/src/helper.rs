//! `orca-wol`'s whole surface. `arm` runs as the service user with the file
//! capability CAP_NET_ADMIN; `persist` runs as root through sudo. Every input
//! is checked against what the kernel reports before anything is touched.

use std::path::Path;

use anyhow::{Context, Result};

use crate::{Ethernet, MAX_MACS, Mac, format_mac, parse_mac};

/// Most bytes `persist` reads from stdin: eight MACs with separators fit easily.
pub const MAX_STDIN: usize = 512;

#[derive(Debug, PartialEq, Eq)]
pub enum Request {
    Arm { iface: String },
    Read { iface: String },
    Persist { macs: Vec<Mac> },
}

pub fn parse(args: &[String], wired: &[Ethernet], stdin: &str) -> Result<Request> {
    match args {
        [cmd, iface] if cmd == "arm" => {
            anyhow::ensure!(
                wired.iter().any(|e| &e.iface == iface),
                "`{iface}` is not a wired interface in /sys/class/net"
            );
            Ok(Request::Arm {
                iface: iface.clone(),
            })
        }
        [cmd, iface] if cmd == "read" => {
            anyhow::ensure!(
                wired.iter().any(|e| &e.iface == iface),
                "`{iface}` is not a wired interface in /sys/class/net"
            );
            Ok(Request::Read {
                iface: iface.clone(),
            })
        }
        [cmd] if cmd == "persist" => {
            let mut macs: Vec<Mac> = Vec::new();
            for raw in stdin.split_whitespace() {
                let mac = parse_mac(raw)?;
                anyhow::ensure!(
                    wired.iter().any(|e| e.mac == format_mac(&mac)),
                    "`{raw}` is not the MAC of a wired interface on this host"
                );
                if !macs.contains(&mac) {
                    macs.push(mac);
                }
            }
            anyhow::ensure!(!macs.is_empty(), "persist needs at least one MAC on stdin");
            anyhow::ensure!(
                macs.len() <= MAX_MACS,
                "persist takes at most {MAX_MACS} MACs"
            );
            Ok(Request::Persist { macs })
        }
        _ => anyhow::bail!(
            "usage: orca-wol arm <iface> | orca-wol read <iface> | orca-wol persist < macs"
        ),
    }
}

pub fn run(request: &Request) -> Result<String> {
    match request {
        Request::Arm { iface } => {
            arm(iface)?;
            Ok(format!("{iface}: wake-on-lan g"))
        }
        Request::Read { iface } => read(iface).map(|m| {
            format!(
                "{} {}",
                crate::ethtool::letters(m.enabled),
                crate::ethtool::letters(m.supported)
            )
        }),
        Request::Persist { macs } => {
            write_atomic(
                Path::new(crate::LINK_PATH),
                crate::link_file(macs).as_bytes(),
            )?;
            let macs: Vec<String> = macs.iter().map(format_mac).collect();
            Ok(format!("{}: {}", crate::LINK_PATH, macs.join(" ")))
        }
    }
}

#[cfg(target_os = "linux")]
fn arm(iface: &str) -> Result<()> {
    crate::ethtool::set_magic_only(iface)
}

#[cfg(not(target_os = "linux"))]
fn arm(_iface: &str) -> Result<()> {
    anyhow::bail!("wake-on-lan is only armed on Linux")
}

#[cfg(target_os = "linux")]
fn read(iface: &str) -> Result<crate::ethtool::WolModes> {
    crate::ethtool::read_wol(iface)
}

#[cfg(not(target_os = "linux"))]
fn read(_iface: &str) -> Result<crate::ethtool::WolModes> {
    anyhow::bail!("wake-on-lan is only read on Linux")
}

/// Write through a fresh sibling file and rename, so a crash never leaves a
/// half-written `.link` for udev to read. The mode is set outright because
/// the umask can narrow the one given at open, and the directory is synced so
/// the rename itself survives a crash.
#[cfg(unix)]
pub fn write_atomic(path: &Path, contents: &[u8]) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let dir = path.parent().context("target has no parent directory")?;
    let name = path
        .file_name()
        .context("target has no file name")?
        .to_string_lossy();
    let tmp = dir.join(format!(".{name}.{}", std::process::id()));
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o644)
        .open(&tmp)
        .and_then(|mut f| {
            f.set_permissions(std::fs::Permissions::from_mode(0o644))?;
            f.write_all(contents)?;
            f.sync_all()
        })
        .and_then(|()| std::fs::rename(&tmp, path));
    if let Err(e) = written {
        _ = std::fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("write {}", path.display()));
    }
    std::fs::File::open(dir)
        .and_then(|d| d.sync_all())
        .with_context(|| format!("sync {}", dir.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wired() -> Vec<Ethernet> {
        (1..=9)
            .map(|i| Ethernet {
                iface: format!("enp{i}s0"),
                mac: format!("aa:bb:cc:dd:ee:{i:02x}"),
            })
            .collect()
    }

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn arm_takes_only_a_listed_wired_interface() {
        assert_eq!(
            parse(&args(&["arm", "enp5s0"]), &wired(), "").unwrap(),
            Request::Arm {
                iface: "enp5s0".into()
            }
        );
        for bad in ["wlp4s0", "../../etc", "enp5s0 ", "", "enp5s0\0x", "enp10s0"] {
            assert!(
                parse(&args(&["arm", bad]), &wired(), "").is_err(),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn read_takes_only_a_listed_wired_interface() {
        assert_eq!(
            parse(&args(&["read", "enp5s0"]), &wired(), "").unwrap(),
            Request::Read {
                iface: "enp5s0".into()
            }
        );
        assert!(parse(&args(&["read", "wlp4s0"]), &wired(), "").is_err());
        assert!(parse(&args(&["read"]), &wired(), "").is_err());
    }

    #[test]
    fn anything_but_the_subcommands_is_refused() {
        for a in [
            vec![],
            vec!["arm"],
            vec!["arm", "enp5s0", "extra"],
            vec!["persist", "aa:bb:cc:dd:ee:01"],
            vec!["set", "enp5s0"],
            vec!["--help"],
        ] {
            assert!(
                parse(&args(&a), &wired(), "aa:bb:cc:dd:ee:01").is_err(),
                "{a:?}"
            );
        }
    }

    #[test]
    fn persist_reads_up_to_eight_parsed_macs_from_stdin() {
        let macs: Vec<String> = (1..=8).map(|i| format!("aa:bb:cc:dd:ee:{i:02x}")).collect();
        let Request::Persist { macs: parsed } =
            parse(&args(&["persist"]), &wired(), &macs.join("\n")).unwrap()
        else {
            panic!("not a persist request");
        };
        assert_eq!(parsed.len(), 8);
        let nine = format!("{} aa:bb:cc:dd:ee:09", macs.join(" "));
        assert!(parse(&args(&["persist"]), &wired(), &nine).is_err());
        assert!(parse(&args(&["persist"]), &wired(), "").is_err());
        assert!(parse(&args(&["persist"]), &wired(), "aa:bb:cc:dd:ee:01 [Link]").is_err());
        assert!(
            parse(
                &args(&["persist"]),
                &wired(),
                "aa:bb:cc:dd:ee:01 02:00:00:00:00:01"
            )
            .is_err()
        );
        let dup = parse(
            &args(&["persist"]),
            &wired(),
            "aa:bb:cc:dd:ee:01 AA-BB-CC-DD-EE-01",
        )
        .unwrap();
        assert_eq!(
            dup,
            Request::Persist {
                macs: vec![parse_mac("aa:bb:cc:dd:ee:01").unwrap()]
            }
        );
    }

    #[test]
    fn the_link_file_is_replaced_whole() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("50-orca-wol.link");
        std::fs::write(&path, "old").unwrap();
        write_atomic(&path, b"new").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o644);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn persist_refuses_a_mac_this_host_does_not_have() {
        let err = parse(&args(&["persist"]), &wired(), "02:00:00:00:00:01").unwrap_err();
        assert!(err.to_string().contains("not the MAC of a wired interface"));
        assert!(parse(&args(&["persist"]), &[], "aa:bb:cc:dd:ee:01").is_err());
    }
}
