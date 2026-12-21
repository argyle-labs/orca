use std::path::PathBuf;

use anyhow::{Result, bail, ensure};
use nix::errno::Errno;
use nix::unistd::{Uid, User};

const NOT_FOUND: [Errno; 4] = [Errno::ENOENT, Errno::ESRCH, Errno::EBADF, Errno::EPERM];

fn found(lookup: nix::Result<Option<User>>) -> Result<Option<User>> {
    match lookup {
        Ok(user) => Ok(user),
        Err(e) if NOT_FOUND.contains(&e) => Ok(None),
        Err(e) => bail!("user database lookup failed: {}", std::io::Error::from(e)),
    }
}

fn by_uid(uid: u32) -> Result<Option<User>> {
    found(User::from_uid(Uid::from_raw(uid)))
}

fn by_name(name: &str) -> Result<Option<User>> {
    found(User::from_name(name))
}

fn home_from_dir(home: PathBuf) -> Result<PathBuf> {
    ensure!(
        home.is_absolute(),
        "home directory {} is not absolute",
        home.display()
    );
    Ok(home)
}

pub fn home_for_uid(uid: u32) -> Result<PathBuf> {
    let Some(user) = by_uid(uid)? else {
        bail!("no account for uid {uid}");
    };
    home_from_dir(user.dir)
}

pub fn name_for_uid(uid: u32) -> Result<Option<String>> {
    Ok(by_uid(uid)?.map(|user| user.name))
}

pub fn uid_for_name(name: &str) -> Result<Option<u32>> {
    Ok(by_name(name)?.map(|user| user.uid.as_raw()))
}

pub fn primary_gid_for_name(name: &str) -> Result<Option<u32>> {
    Ok(by_name(name)?.map(|user| user.gid.as_raw()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_for_uid_resolves_the_current_user_home() {
        let uid = rustix::process::getuid().as_raw();
        let home = home_for_uid(uid).unwrap();
        assert!(home.is_absolute());
        assert!(!home.as_os_str().is_empty());
    }

    #[test]
    fn home_for_uid_rejects_a_uid_with_no_account() {
        assert!(home_for_uid(3_999_999_999).is_err());
    }

    #[test]
    fn an_empty_or_relative_home_is_rejected() {
        assert!(home_from_dir(PathBuf::new()).is_err());
        assert!(home_from_dir(PathBuf::from("relative/home")).is_err());
        assert_eq!(
            home_from_dir(PathBuf::from("/home/x")).unwrap(),
            PathBuf::from("/home/x")
        );
    }

    #[test]
    fn not_found_errnos_mean_no_such_user() {
        for errno in NOT_FOUND {
            assert!(found(Err(errno)).unwrap().is_none());
        }
        assert!(found(Err(Errno::EIO)).is_err());
    }

    #[test]
    fn name_and_uid_round_trip_for_the_current_user() {
        let uid = rustix::process::geteuid().as_raw();
        let name = name_for_uid(uid).unwrap().unwrap();
        assert_eq!(uid_for_name(&name).unwrap(), Some(uid));
        let gid = rustix::process::getgid().as_raw();
        assert_eq!(primary_gid_for_name(&name).unwrap(), Some(gid));
        assert_eq!(primary_gid_for_name("no-such-user-x").unwrap(), None);
    }

    #[test]
    fn unknown_names_and_uids_resolve_to_none() {
        assert_eq!(uid_for_name("no-such-user-x").unwrap(), None);
        assert_eq!(uid_for_name("bad\0name").unwrap(), None);
        assert_eq!(name_for_uid(3_999_999_999).unwrap(), None);
    }
}
