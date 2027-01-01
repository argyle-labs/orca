use std::ffi::{OsStr, OsString};
use std::net::IpAddr;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::time::Duration;

use utils::secret::Secret;

pub trait Kind {
    type Out;
    const EXPECTED: &'static str;
    const SECRET: bool = false;
    fn parse(raw: &OsStr) -> Option<Self::Out>;
}

fn text(raw: &OsStr) -> Option<&str> {
    raw.to_str()
}

#[derive(Debug, Clone, Copy)]
pub struct Path;

impl Kind for Path {
    type Out = PathBuf;
    const EXPECTED: &'static str = "a filesystem path";
    fn parse(raw: &OsStr) -> Option<PathBuf> {
        Some(PathBuf::from(raw))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Os;

impl Kind for Os {
    type Out = OsString;
    const EXPECTED: &'static str = "any value";
    fn parse(raw: &OsStr) -> Option<OsString> {
        Some(raw.to_owned())
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Text;

impl Kind for Text {
    type Out = String;
    const EXPECTED: &'static str = "UTF-8 text";
    fn parse(raw: &OsStr) -> Option<String> {
        text(raw).map(str::to_owned)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Token;

impl Kind for Token {
    type Out = Secret<String>;
    const EXPECTED: &'static str = "a UTF-8 secret";
    const SECRET: bool = true;
    fn parse(raw: &OsStr) -> Option<Secret<String>> {
        text(raw).map(|t| Secret::new(t.to_owned()))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Url;

impl Kind for Url {
    type Out = String;
    const EXPECTED: &'static str = "an http:// or https:// URL";
    fn parse(raw: &OsStr) -> Option<String> {
        text(raw)
            .filter(|t| {
                ["http://", "https://"]
                    .iter()
                    .any(|scheme| t.strip_prefix(scheme).is_some_and(|rest| !rest.is_empty()))
            })
            .map(|t| t.trim_end_matches('/').to_owned())
    }
}

#[derive(Debug, Clone, Copy)]
pub struct PortValue;

impl Kind for PortValue {
    type Out = u16;
    const EXPECTED: &'static str = "a TCP port (1-65535)";
    fn parse(raw: &OsStr) -> Option<u16> {
        text(raw)?.trim().parse().ok().filter(|p| *p > 0)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Integer;

impl Kind for Integer {
    type Out = u32;
    const EXPECTED: &'static str = "a non-negative integer";
    fn parse(raw: &OsStr) -> Option<u32> {
        text(raw)?.trim().parse().ok()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Megabytes;

impl Kind for Megabytes {
    type Out = u64;
    const EXPECTED: &'static str = "a whole number of megabytes (0 disables)";
    fn parse(raw: &OsStr) -> Option<u64> {
        text(raw)?.trim().parse().ok()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Seconds;

impl Kind for Seconds {
    type Out = Duration;
    const EXPECTED: &'static str = "a positive whole number of seconds";
    fn parse(raw: &OsStr) -> Option<Duration> {
        text(raw)?
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|s| *s > 0)
            .map(Duration::from_secs)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Count;

impl Kind for Count {
    type Out = NonZeroUsize;
    const EXPECTED: &'static str = "a positive whole number";
    fn parse(raw: &OsStr) -> Option<NonZeroUsize> {
        text(raw)?.trim().parse().ok()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Ip;

impl Kind for Ip {
    type Out = IpAddr;
    const EXPECTED: &'static str = "an IPv4 or IPv6 address";
    fn parse(raw: &OsStr) -> Option<IpAddr> {
        text(raw)?.trim().parse().ok()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Flag;

impl Kind for Flag {
    type Out = bool;
    const EXPECTED: &'static str = "a boolean (1/0, true/false, yes/no)";
    fn parse(raw: &OsStr) -> Option<bool> {
        let t = text(raw)?.trim();
        if ["1", "true", "yes"]
            .iter()
            .any(|v| t.eq_ignore_ascii_case(v))
        {
            Some(true)
        } else if ["0", "false", "no"]
            .iter()
            .any(|v| t.eq_ignore_ascii_case(v))
        {
            Some(false)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Present;

impl Kind for Present {
    type Out = bool;
    const EXPECTED: &'static str = "any value (presence is the signal)";
    fn parse(_raw: &OsStr) -> Option<bool> {
        Some(true)
    }
}
