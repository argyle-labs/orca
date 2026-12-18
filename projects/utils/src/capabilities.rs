#[cfg(target_os = "linux")]
pub fn clear_inherited_ambient() {
    rustix::thread::clear_ambient_capability_set().ok();
}

#[cfg(not(target_os = "linux"))]
pub const fn clear_inherited_ambient() {}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::clear_inherited_ambient;
    use rustix::thread::{CapabilitySet, capability_is_in_ambient_set};

    #[test]
    fn the_ambient_set_is_empty_after_the_clear() {
        clear_inherited_ambient();
        for capability in CapabilitySet::all().iter() {
            assert!(!capability_is_in_ambient_set(capability).unwrap_or(false));
        }
    }
}
