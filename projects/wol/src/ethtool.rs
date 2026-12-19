//! Wake-on-LAN through the kernel's ethtool generic-netlink family.

use anyhow::{Context, Result};

const NLMSG_HDR_LEN: usize = 16;
const GENL_HDR_LEN: usize = 4;
const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;
const NLM_F_REQUEST: u16 = 0x1;
const NLM_F_ACK: u16 = 0x4;
const NLA_F_NESTED: u16 = 0x8000;
const NLA_TYPE_MASK: u16 = 0x3FFF;

const GENL_ID_CTRL: u16 = 0x10;
const CTRL_CMD_GETFAMILY: u8 = 3;
const CTRL_ATTR_FAMILY_ID: u16 = 1;
const CTRL_ATTR_FAMILY_NAME: u16 = 2;

const ETHTOOL_GENL_NAME: &str = "ethtool";
const ETHTOOL_GENL_VERSION: u8 = 1;
const ETHTOOL_MSG_WOL_GET: u8 = 9;
const ETHTOOL_MSG_WOL_SET: u8 = 10;
const ETHTOOL_A_WOL_HEADER: u16 = 1;
const ETHTOOL_A_WOL_MODES: u16 = 2;
const ETHTOOL_A_HEADER_DEV_NAME: u16 = 2;
const ETHTOOL_A_HEADER_FLAGS: u16 = 3;
const ETHTOOL_FLAG_COMPACT_BITSETS: u32 = 1;
const ETHTOOL_A_BITSET_NOMASK: u16 = 1;
const ETHTOOL_A_BITSET_SIZE: u16 = 2;
const ETHTOOL_A_BITSET_VALUE: u16 = 4;
const ETHTOOL_A_BITSET_MASK: u16 = 5;

pub const WAKE_MAGIC: u32 = 1 << 5;
const WAKE_BITS: u32 = 8;
const WAKE_LETTERS: [char; 8] = ['p', 'u', 'm', 'b', 'a', 'g', 's', 'f'];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WolModes {
    pub enabled: u32,
    pub supported: u32,
}

/// ethtool's letters: `g` is magic packet; an empty string is `d`, disabled.
#[must_use]
pub fn letters(bits: u32) -> String {
    let s: String = WAKE_LETTERS
        .iter()
        .enumerate()
        .filter(|(i, _)| bits & (1 << i) != 0)
        .map(|(_, c)| *c)
        .collect();
    if s.is_empty() { "d".to_owned() } else { s }
}

fn attr(kind: u16, payload: &[u8]) -> Vec<u8> {
    let len = 4 + payload.len();
    let mut out = Vec::with_capacity(len.next_multiple_of(4));
    out.extend_from_slice(&(len as u16).to_ne_bytes());
    out.extend_from_slice(&kind.to_ne_bytes());
    out.extend_from_slice(payload);
    out.resize(len.next_multiple_of(4), 0);
    out
}

fn nested(kind: u16, children: &[Vec<u8>]) -> Vec<u8> {
    attr(kind | NLA_F_NESTED, &children.concat())
}

fn cstr(s: &str) -> Vec<u8> {
    let mut b = s.as_bytes().to_vec();
    b.push(0);
    b
}

fn message(family: u16, cmd: u8, seq: u32, attrs: &[Vec<u8>]) -> Vec<u8> {
    let body = attrs.concat();
    let len = NLMSG_HDR_LEN + GENL_HDR_LEN + body.len();
    let mut out = Vec::with_capacity(len);
    out.extend_from_slice(&(len as u32).to_ne_bytes());
    out.extend_from_slice(&family.to_ne_bytes());
    out.extend_from_slice(&(NLM_F_REQUEST | NLM_F_ACK).to_ne_bytes());
    out.extend_from_slice(&seq.to_ne_bytes());
    out.extend_from_slice(&0u32.to_ne_bytes());
    out.extend_from_slice(&[cmd, ETHTOOL_GENL_VERSION, 0, 0]);
    out.extend_from_slice(&body);
    out
}

fn header(iface: &str) -> Vec<u8> {
    nested(
        ETHTOOL_A_WOL_HEADER,
        &[
            attr(ETHTOOL_A_HEADER_DEV_NAME, &cstr(iface)),
            attr(
                ETHTOOL_A_HEADER_FLAGS,
                &ETHTOOL_FLAG_COMPACT_BITSETS.to_ne_bytes(),
            ),
        ],
    )
}

#[must_use]
pub fn family_request(seq: u32) -> Vec<u8> {
    message(
        GENL_ID_CTRL,
        CTRL_CMD_GETFAMILY,
        seq,
        &[attr(CTRL_ATTR_FAMILY_NAME, &cstr(ETHTOOL_GENL_NAME))],
    )
}

#[must_use]
pub fn wol_get_request(family: u16, iface: &str, seq: u32) -> Vec<u8> {
    message(family, ETHTOOL_MSG_WOL_GET, seq, &[header(iface)])
}

/// `NOMASK` makes the value the whole mode set, so every other wake source is
/// cleared: unicast, ARP or multicast traffic can no longer wake the machine.
#[must_use]
pub fn wol_set_magic_only_request(family: u16, iface: &str, seq: u32) -> Vec<u8> {
    let modes = nested(
        ETHTOOL_A_WOL_MODES,
        &[
            attr(ETHTOOL_A_BITSET_NOMASK, &[]),
            attr(ETHTOOL_A_BITSET_SIZE, &WAKE_BITS.to_ne_bytes()),
            attr(ETHTOOL_A_BITSET_VALUE, &WAKE_MAGIC.to_ne_bytes()),
        ],
    );
    message(family, ETHTOOL_MSG_WOL_SET, seq, &[header(iface), modes])
}

fn attrs(mut buf: &[u8]) -> Vec<(u16, &[u8])> {
    let mut out = Vec::new();
    while buf.len() >= 4 {
        let len = u16::from_ne_bytes([buf[0], buf[1]]) as usize;
        let kind = u16::from_ne_bytes([buf[2], buf[3]]) & NLA_TYPE_MASK;
        if len < 4 || len > buf.len() {
            break;
        }
        out.push((kind, &buf[4..len]));
        buf = &buf[len.next_multiple_of(4).min(buf.len())..];
    }
    out
}

fn find(buf: &[u8], kind: u16) -> Option<&[u8]> {
    attrs(buf)
        .into_iter()
        .find(|(k, _)| *k == kind)
        .map(|(_, p)| p)
}

fn u32_prefix(b: &[u8]) -> u32 {
    let mut word = [0u8; 4];
    let n = b.len().min(4);
    word[..n].copy_from_slice(&b[..n]);
    u32::from_ne_bytes(word)
}

/// Data payloads (after the netlink header) of each message in one datagram,
/// stopping at the ack. A non-zero ack is the kernel refusing the request.
pub fn split_reply(mut buf: &[u8]) -> Result<(Vec<Vec<u8>>, bool)> {
    let mut data = Vec::new();
    while buf.len() >= NLMSG_HDR_LEN {
        let len = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
        let kind = u16::from_ne_bytes([buf[4], buf[5]]);
        anyhow::ensure!(
            (NLMSG_HDR_LEN..=buf.len()).contains(&len),
            "truncated netlink message"
        );
        let payload = &buf[NLMSG_HDR_LEN..len];
        match kind {
            NLMSG_ERROR => {
                let code = i32::from_ne_bytes(
                    payload
                        .get(..4)
                        .context("truncated netlink error")?
                        .try_into()?,
                );
                if code != 0 {
                    let errno = code
                        .checked_neg()
                        .context("netlink error code out of range")?;
                    return Err(std::io::Error::from_raw_os_error(errno).into());
                }
                return Ok((data, true));
            }
            NLMSG_DONE => return Ok((data, true)),
            _ => data.push(payload.to_vec()),
        }
        buf = &buf[len.next_multiple_of(4).min(buf.len())..];
    }
    Ok((data, false))
}

pub fn family_id(payload: &[u8]) -> Result<u16> {
    let id = find(
        payload.get(GENL_HDR_LEN..).unwrap_or_default(),
        CTRL_ATTR_FAMILY_ID,
    )
    .context("the kernel has no ethtool netlink family")?;
    Ok(u16::from_ne_bytes(
        id.get(..2).context("short family id")?.try_into()?,
    ))
}

pub fn wol_modes(payload: &[u8]) -> Result<WolModes> {
    let modes = find(
        payload.get(GENL_HDR_LEN..).unwrap_or_default(),
        ETHTOOL_A_WOL_MODES,
    )
    .context("wake-on-lan reply carries no modes")?;
    Ok(WolModes {
        enabled: find(modes, ETHTOOL_A_BITSET_VALUE).map_or(0, u32_prefix),
        supported: find(modes, ETHTOOL_A_BITSET_MASK).map_or(0, u32_prefix),
    })
}

#[cfg(target_os = "linux")]
pub use linux::{is_eperm, read_wol, set_magic_only};

#[cfg(target_os = "linux")]
mod linux {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    use super::*;

    const NETLINK_GENERIC: libc::c_int = 16;

    struct Socket {
        fd: OwnedFd,
        seq: u32,
    }

    impl Socket {
        fn open() -> Result<Self> {
            // SAFETY: plain socket(2); the fd is owned immediately below.
            let raw = unsafe {
                libc::socket(
                    libc::AF_NETLINK,
                    libc::SOCK_RAW | libc::SOCK_CLOEXEC,
                    NETLINK_GENERIC,
                )
            };
            if raw < 0 {
                return Err(std::io::Error::last_os_error()).context("open netlink socket");
            }
            // SAFETY: `raw` is a fresh fd nothing else owns.
            let fd = unsafe { OwnedFd::from_raw_fd(raw) };
            let timeout = libc::timeval {
                tv_sec: 2,
                tv_usec: 0,
            };
            // SAFETY: valid fd, option value points at a live timeval of the stated size.
            let set = unsafe {
                libc::setsockopt(
                    fd.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_RCVTIMEO,
                    (&timeout as *const libc::timeval).cast(),
                    std::mem::size_of::<libc::timeval>() as libc::socklen_t,
                )
            };
            if set != 0 {
                return Err(std::io::Error::last_os_error())
                    .context("set a receive timeout on the netlink socket");
            }
            Ok(Self { fd, seq: 1 })
        }

        fn transact(&mut self, build: impl FnOnce(u32) -> Vec<u8>) -> Result<Vec<Vec<u8>>> {
            self.seq += 1;
            let msg = build(self.seq);
            // SAFETY: valid fd; buffer pointer and length describe `msg`.
            let sent =
                unsafe { libc::send(self.fd.as_raw_fd(), msg.as_ptr().cast(), msg.len(), 0) };
            if sent < 0 {
                return Err(std::io::Error::last_os_error()).context("send netlink request");
            }
            let mut data = Vec::new();
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                // SAFETY: valid fd; buffer pointer and length describe `buf`.
                let n = unsafe {
                    libc::recv(self.fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), 0)
                };
                if n < 0 {
                    return Err(std::io::Error::last_os_error()).context("read netlink reply");
                }
                let (mut chunk, done) = split_reply(&buf[..n as usize])?;
                data.append(&mut chunk);
                if done {
                    return Ok(data);
                }
            }
        }

        fn ethtool_family(&mut self) -> Result<u16> {
            let replies = self.transact(family_request)?;
            family_id(replies.first().context("no family reply")?)
        }
    }

    #[must_use]
    pub fn is_eperm(e: &anyhow::Error) -> bool {
        e.chain()
            .filter_map(|c| c.downcast_ref::<std::io::Error>())
            .any(|io| io.raw_os_error() == Some(libc::EPERM))
    }

    pub fn read_wol(iface: &str) -> Result<WolModes> {
        read(iface).with_context(|| format!("read wake-on-lan on {iface}"))
    }

    fn read(iface: &str) -> Result<WolModes> {
        let mut socket = Socket::open()?;
        let family = socket.ethtool_family()?;
        let replies = socket
            .transact(|seq| wol_get_request(family, iface, seq))
            .map_err(|e| {
                if is_eperm(&e) {
                    e.context("the kernel requires CAP_NET_ADMIN")
                } else {
                    e
                }
            })?;
        wol_modes(replies.first().context("no wake-on-lan reply")?)
    }

    pub fn set_magic_only(iface: &str) -> Result<()> {
        let mut socket = Socket::open()?;
        let family = socket.ethtool_family()?;
        socket
            .transact(|seq| wol_set_magic_only_request(family, iface, seq))
            .with_context(|| format!("set wake-on-lan on {iface} (needs CAP_NET_ADMIN)"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(kind: u16, payload: &[u8]) -> Vec<u8> {
        let len = NLMSG_HDR_LEN + payload.len();
        let mut out = (len as u32).to_ne_bytes().to_vec();
        out.extend_from_slice(&kind.to_ne_bytes());
        out.extend_from_slice(&[0; 10]);
        out.extend_from_slice(payload);
        out.resize(len.next_multiple_of(4), 0);
        out
    }

    fn ack(code: i32) -> Vec<u8> {
        let mut payload = code.to_ne_bytes().to_vec();
        payload.extend_from_slice(&[0; 16]);
        reply(NLMSG_ERROR, &payload)
    }

    #[test]
    fn letters_follow_ethtool() {
        assert_eq!(letters(WAKE_MAGIC), "g");
        assert_eq!(letters(0), "d");
        assert_eq!(letters(0b0010_0011), "pug");
    }

    #[test]
    fn the_set_request_is_magic_only_with_nomask() {
        let msg = wol_set_magic_only_request(30, "enp5s0", 7);
        assert_eq!(
            u32::from_ne_bytes(msg[..4].try_into().unwrap()) as usize,
            msg.len()
        );
        assert_eq!(u16::from_ne_bytes([msg[4], msg[5]]), 30);
        assert_eq!(msg[NLMSG_HDR_LEN], ETHTOOL_MSG_WOL_SET);
        let body = &msg[NLMSG_HDR_LEN + GENL_HDR_LEN..];
        let header = find(body, ETHTOOL_A_WOL_HEADER).unwrap();
        assert_eq!(
            find(header, ETHTOOL_A_HEADER_DEV_NAME).unwrap(),
            b"enp5s0\0"
        );
        let modes = find(body, ETHTOOL_A_WOL_MODES).unwrap();
        assert!(find(modes, ETHTOOL_A_BITSET_NOMASK).is_some());
        assert_eq!(
            u32_prefix(find(modes, ETHTOOL_A_BITSET_VALUE).unwrap()),
            WAKE_MAGIC
        );
        assert!(find(modes, ETHTOOL_A_BITSET_MASK).is_none());
    }

    #[test]
    fn nested_attributes_carry_the_nested_flag() {
        let msg = wol_get_request(30, "eth0", 1);
        let first = &msg[NLMSG_HDR_LEN + GENL_HDR_LEN..];
        let kind = u16::from_ne_bytes([first[2], first[3]]);
        assert_eq!(kind, ETHTOOL_A_WOL_HEADER | NLA_F_NESTED);
    }

    #[test]
    fn a_wol_reply_decodes_enabled_and_supported_modes() {
        let modes = nested(
            ETHTOOL_A_WOL_MODES,
            &[
                attr(ETHTOOL_A_BITSET_SIZE, &8u32.to_ne_bytes()),
                attr(ETHTOOL_A_BITSET_VALUE, &(WAKE_MAGIC | 1).to_ne_bytes()),
                attr(ETHTOOL_A_BITSET_MASK, &0b0010_0111u32.to_ne_bytes()),
            ],
        );
        let mut payload = vec![ETHTOOL_MSG_WOL_GET, 1, 0, 0];
        payload.extend_from_slice(&header("eth0"));
        payload.extend_from_slice(&modes);
        let mut datagram = reply(30, &payload);
        datagram.extend_from_slice(&ack(0));
        let (data, done) = split_reply(&datagram).unwrap();
        assert!(done);
        let got = wol_modes(&data[0]).unwrap();
        assert_eq!(letters(got.enabled), "pg");
        assert_eq!(letters(got.supported), "pumg");
    }

    #[test]
    fn the_family_id_comes_from_the_controller_reply() {
        let mut payload = vec![1, 2, 0, 0];
        payload.extend_from_slice(&attr(CTRL_ATTR_FAMILY_NAME, &cstr("ethtool")));
        payload.extend_from_slice(&attr(CTRL_ATTR_FAMILY_ID, &29u16.to_ne_bytes()));
        let (data, _) = split_reply(&reply(GENL_ID_CTRL, &payload)).unwrap();
        assert_eq!(family_id(&data[0]).unwrap(), 29);
    }

    #[test]
    fn a_kernel_refusal_is_an_os_error() {
        let err = split_reply(&ack(-1)).unwrap_err();
        let io = err.downcast_ref::<std::io::Error>().unwrap();
        assert_eq!(io.raw_os_error(), Some(1));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn eperm_is_found_under_context() {
        let refused = split_reply(&ack(-1)).unwrap_err().context("read");
        assert!(is_eperm(&refused));
        let other = split_reply(&ack(-19)).unwrap_err().context("read");
        assert!(!is_eperm(&other));
    }

    #[test]
    fn an_unnegatable_error_code_is_refused_not_overflowed() {
        assert!(split_reply(&ack(i32::MIN)).is_err());
    }

    #[test]
    fn truncated_datagrams_are_refused_not_overread() {
        let mut datagram = reply(30, &[0; 8]);
        datagram.truncate(18);
        assert!(split_reply(&datagram).is_err());
    }
}
