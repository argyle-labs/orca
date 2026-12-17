#![cfg(not(feature = "in-process"))]

use plugin_toolkit::dispatch::IN_PROCESS;

#[test]
fn thin_plugin_build_leaves_dispatch_in_process_off() {
    const { assert!(!IN_PROCESS) };
}
