use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use anyhow::Result;
use futures::StreamExt;
use futures::stream::BoxStream;
use tokio::sync::broadcast;

use super::control::{PowerAction, unsupported};
use super::provider::{
    ArmReport, InhibitMode, Inhibitor, NicWol, PowerEvent, PowerProvider, ShutdownView,
};
use crate::power_inspect_tools::LogindState;

type IoConnect = u32;
type IoObject = u32;
type NotificationPort = *mut c_void;
type RunLoopSource = *const c_void;
type CfString = *const c_void;
type PowerCallback = extern "C" fn(*mut c_void, IoObject, u32, *mut c_void);

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IORegisterForSystemPower(
        refcon: *mut c_void,
        port: *mut NotificationPort,
        callback: PowerCallback,
        notifier: *mut IoObject,
    ) -> IoConnect;
    fn IONotificationPortGetRunLoopSource(port: NotificationPort) -> RunLoopSource;
    fn IOAllowPowerChange(root_port: IoConnect, notification_id: isize) -> i32;
    fn IOPMAssertionCreateWithName(kind: CfString, level: u32, name: CfString, id: *mut u32)
    -> i32;
    fn IOPMAssertionRelease(id: u32) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFRunLoopDefaultMode: CfString;
    fn CFRunLoopGetCurrent() -> *const c_void;
    fn CFRunLoopAddSource(run_loop: *const c_void, source: RunLoopSource, mode: CfString);
    fn CFRunLoopRun();
    fn CFStringCreateWithBytes(
        alloc: *const c_void,
        bytes: *const u8,
        len: isize,
        encoding: u32,
        external: u8,
    ) -> CfString;
    fn CFRelease(cf: *const c_void);
}

const CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const ASSERTION_LEVEL_ON: u32 = 255;
const PREVENT_IDLE_SLEEP: &str = "PreventUserIdleSystemSleep";

pub const CAN_SYSTEM_SLEEP: u32 = 0xE000_0270;
pub const SYSTEM_WILL_SLEEP: u32 = 0xE000_0280;
pub const SYSTEM_WILL_POWER_OFF: u32 = 0xE000_0250;
pub const SYSTEM_WILL_RESTART: u32 = 0xE000_0310;
pub const SYSTEM_HAS_POWERED_ON: u32 = 0xE000_0300;

/// The event an IOKit power message stands for, and whether the system waits
/// for an acknowledgement before going on.
pub fn event_for(message: u32) -> Option<(PowerEvent, bool)> {
    match message {
        SYSTEM_WILL_SLEEP => Some((PowerEvent::Sleep(true), true)),
        SYSTEM_HAS_POWERED_ON => Some((PowerEvent::Sleep(false), false)),
        SYSTEM_WILL_POWER_OFF | SYSTEM_WILL_RESTART => Some((PowerEvent::Shutdown(true), true)),
        _ => None,
    }
}

static ROOT_PORT: AtomicU32 = AtomicU32::new(0);
/// The notification waiting on orca's acknowledgement; 0 when none is.
static PENDING: AtomicIsize = AtomicIsize::new(0);
/// Delay holders. While any lives, a will-sleep or will-power-off waits for
/// the last one to drop, as a logind delay inhibitor does.
static DELAY_HOLDERS: AtomicUsize = AtomicUsize::new(0);

fn events() -> &'static broadcast::Sender<PowerEvent> {
    static TX: OnceLock<broadcast::Sender<PowerEvent>> = OnceLock::new();
    TX.get_or_init(|| broadcast::channel(16).0)
}

fn allow(notification_id: isize) {
    let root = ROOT_PORT.load(Ordering::SeqCst);
    if root != 0 && notification_id != 0 {
        // SAFETY: `root` is the port IORegisterForSystemPower returned.
        unsafe { IOAllowPowerChange(root, notification_id) };
    }
}

extern "C" fn on_power(_: *mut c_void, _: IoObject, message: u32, argument: *mut c_void) {
    let notification_id = argument as isize;
    if message == CAN_SYSTEM_SLEEP {
        allow(notification_id);
        return;
    }
    let Some((event, waits)) = event_for(message) else {
        return;
    };
    if waits {
        if DELAY_HOLDERS.load(Ordering::SeqCst) == 0 {
            allow(notification_id);
        } else {
            PENDING.store(notification_id, Ordering::SeqCst);
        }
    }
    drop(events().send(event));
}

fn register() -> Result<()> {
    static STARTED: Mutex<bool> = Mutex::new(false);
    let mut started = STARTED.lock().unwrap_or_else(|e| e.into_inner());
    if *started {
        return Ok(());
    }
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("orca-iokit-power".into())
        .spawn(move || {
            let mut port: NotificationPort = std::ptr::null_mut();
            let mut notifier: IoObject = 0;
            // SAFETY: both out-pointers are valid; the callback is 'static.
            let root = unsafe {
                IORegisterForSystemPower(std::ptr::null_mut(), &mut port, on_power, &mut notifier)
            };
            if root == 0 {
                ready_tx.send(false).ok();
                return;
            }
            ROOT_PORT.store(root, Ordering::SeqCst);
            // SAFETY: `port` was set by a successful registration and this
            // thread's run loop owns the source for the life of the process.
            unsafe {
                CFRunLoopAddSource(
                    CFRunLoopGetCurrent(),
                    IONotificationPortGetRunLoopSource(port),
                    kCFRunLoopDefaultMode,
                );
            }
            ready_tx.send(true).ok();
            // SAFETY: runs this thread's run loop; it never returns.
            unsafe { CFRunLoopRun() };
        })?;
    anyhow::ensure!(
        ready_rx.recv().unwrap_or(false),
        "IOKit refused the system power notification"
    );
    *started = true;
    Ok(())
}

struct DelayHold;

impl Drop for DelayHold {
    fn drop(&mut self) {
        if DELAY_HOLDERS.fetch_sub(1, Ordering::SeqCst) == 1 {
            allow(PENDING.swap(0, Ordering::SeqCst));
        }
    }
}

fn cf_string(s: &str) -> CfString {
    // SAFETY: `s` is valid UTF-8 for its length and is copied.
    unsafe {
        CFStringCreateWithBytes(
            std::ptr::null(),
            s.as_ptr(),
            s.len() as isize,
            CF_STRING_ENCODING_UTF8,
            0,
        )
    }
}

struct Assertion(u32);

impl Drop for Assertion {
    fn drop(&mut self) {
        // SAFETY: the id came from a successful IOPMAssertionCreateWithName.
        unsafe { IOPMAssertionRelease(self.0) };
    }
}

fn prevent_idle_sleep(why: &str) -> Result<Assertion> {
    let kind = cf_string(PREVENT_IDLE_SLEEP);
    let name = cf_string(why);
    anyhow::ensure!(
        !kind.is_null() && !name.is_null(),
        "could not name a power assertion"
    );
    let mut id = 0u32;
    // SAFETY: both strings are live CFStrings and `id` is writable.
    let status = unsafe { IOPMAssertionCreateWithName(kind, ASSERTION_LEVEL_ON, name, &mut id) };
    // SAFETY: each string is released exactly once, after its last use.
    unsafe {
        CFRelease(kind);
        CFRelease(name);
    }
    anyhow::ensure!(status == 0, "IOKit refused the power assertion ({status})");
    Ok(Assertion(id))
}

/// Notifications and keep-awake assertions need no privilege; sleeping,
/// powering off and restarting do, so they are reported unsupported.
pub struct MacPower;

#[async_trait::async_trait]
impl PowerProvider for MacPower {
    async fn wol(&self) -> Result<Vec<NicWol>> {
        Ok(Vec::new())
    }

    async fn arm_wol(&self, _iface: Option<&str>) -> Result<Vec<ArmReport>> {
        anyhow::bail!("arming wake-on-LAN is not supported on macOS")
    }

    async fn suspend(&self) -> Result<()> {
        Err(unsupported(PowerAction::Sleep).into())
    }

    async fn power_off(&self) -> Result<()> {
        Err(unsupported(PowerAction::Shutdown).into())
    }

    async fn reboot(&self) -> Result<()> {
        Err(unsupported(PowerAction::Reboot).into())
    }

    async fn inhibit(&self, why: &str, mode: InhibitMode) -> Result<Inhibitor> {
        match mode {
            InhibitMode::Block => Ok(Inhibitor::new(prevent_idle_sleep(why)?)),
            InhibitMode::Delay => {
                DELAY_HOLDERS.fetch_add(1, Ordering::SeqCst);
                Ok(Inhibitor::new(DelayHold))
            }
        }
    }

    async fn idle_since(&self) -> Result<Option<SystemTime>> {
        Ok(None)
    }

    async fn power_events(&self) -> Result<BoxStream<'static, PowerEvent>> {
        let rx = events().subscribe();
        tokio::task::spawn_blocking(register).await??;
        Ok(futures::stream::unfold(rx, |mut rx| async move {
            loop {
                match rx.recv().await {
                    Ok(event) => return Some((event, rx)),
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return None,
                }
            }
        })
        .boxed())
    }

    async fn shutdown_view(&self) -> Result<ShutdownView> {
        Ok(ShutdownView::default())
    }

    async fn logind_state(&self) -> Result<LogindState> {
        anyhow::bail!("logind is not available on macOS")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn will_sleep_and_power_off_wait_for_orca_and_wake_does_not() {
        assert_eq!(
            event_for(SYSTEM_WILL_SLEEP),
            Some((PowerEvent::Sleep(true), true))
        );
        assert_eq!(
            event_for(SYSTEM_WILL_POWER_OFF),
            Some((PowerEvent::Shutdown(true), true))
        );
        assert_eq!(
            event_for(SYSTEM_WILL_RESTART),
            Some((PowerEvent::Shutdown(true), true))
        );
        assert_eq!(
            event_for(SYSTEM_HAS_POWERED_ON),
            Some((PowerEvent::Sleep(false), false))
        );
        assert_eq!(event_for(CAN_SYSTEM_SLEEP), None);
    }
}
