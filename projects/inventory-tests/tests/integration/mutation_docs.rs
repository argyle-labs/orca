//! Conformance test for the `[MUTATES STATE]` doc marker.
//!
//! Lives here, not in `dispatch`, for the same reason as `dry_run_gate.rs`:
//! `dispatch`'s own test binary links no buckets, so anything iterating
//! `data_mutation_names()` there passes vacuously.

use dispatch::ToolRegistration;

const MARKER: &str = "[MUTATES STATE] ";

/// Verbs that mutate but deliberately do not carry the marker.
///
/// Each entry needs a written reason. The list is not a parking lot for verbs
/// nobody got around to documenting — that is the defect this test exists to
/// catch.
const ALLOWLIST: &[(&str, &str)] = &[];

#[test]
fn every_data_mutation_verb_documents_itself_as_mutating() {
    let mutations = dispatch::data_mutation_names();
    assert!(
        !mutations.is_empty(),
        "no tool is data_mutation — the inventory is not linked and this test \
         would pass vacuously"
    );

    let mut missing: Vec<&str> = Vec::new();
    for entry in inventory::iter::<ToolRegistration> {
        if !mutations.contains(&entry.name) {
            continue;
        }
        if ALLOWLIST.iter().any(|(n, _)| *n == entry.name) {
            continue;
        }
        let description = (entry.make_erased)().description();
        if !description.starts_with(MARKER) {
            missing.push(entry.name);
        }
    }
    missing.sort_unstable();
    assert!(
        missing.is_empty(),
        "{} data-mutation verbs do not start their description with `{MARKER}`: {missing:#?}",
        missing.len()
    );
}

/// An allowlist entry for a verb that is no longer a mutation (or no longer
/// exists) is stale, and a stale exception silently excuses the next verb that
/// reuses the name.
#[test]
fn the_allowlist_has_no_stale_entries() {
    let mutations = dispatch::data_mutation_names();
    for (name, _why) in ALLOWLIST {
        assert!(
            mutations.contains(name),
            "allowlisted `{name}` is not a data_mutation verb — drop the entry"
        );
    }
}
