use std::collections::BTreeSet;

use crate::common::{RuntimeId, Slug};
use crate::kind::Document;
use crate::problem::{LintProblem, ProblemKind};
use crate::settings::{self, SchemaProvider};
use crate::system::{System, WorkloadFile};
use crate::tree::{FleetTree, Item};

pub(crate) struct SourceUse {
    pub name: String,
    pub problem: LintProblem,
}

pub(crate) fn undeclared_secret_sources(
    fleet: &FleetTree,
    uses: Vec<SourceUse>,
) -> Vec<LintProblem> {
    let Some(declared) = fleet.items().find_map(|item| {
        let Document::Fleet(f) = &item.document else {
            return None;
        };
        Some(
            f.secrets
                .source
                .iter()
                .map(|s| s.name.as_str())
                .collect::<BTreeSet<_>>(),
        )
    }) else {
        return Vec::new();
    };
    uses.into_iter()
        .filter(|u| !declared.contains(u.name.as_str()))
        .map(|u| u.problem)
        .collect()
}

fn parent_system<'a>(fleet: &'a FleetTree, item: &Item) -> Option<&'a System> {
    let parent = item.parent.as_ref()?;
    fleet.items().find_map(|candidate| {
        let Document::System(f) = &candidate.document else {
            return None;
        };
        (&candidate.file == parent).then_some(&f.system)
    })
}

pub(crate) fn workload_kinds(fleet: &FleetTree, schemas: &dyn SchemaProvider) -> Vec<LintProblem> {
    fleet
        .items()
        .filter_map(|item| {
            let Document::Workload(f) = &item.document else {
                return None;
            };
            Some((item, f))
        })
        .flat_map(|(item, f)| workload_kind(item, f, parent_system(fleet, item), schemas))
        .collect()
}

fn workload_kind(
    item: &Item,
    f: &WorkloadFile,
    host: Option<&System>,
    schemas: &dyn SchemaProvider,
) -> Vec<LintProblem> {
    let file = item.file.to_string_lossy();
    let problem = |kind, message: String| LintProblem::whole_file(&file, kind, message);
    let workload = &f.workload;
    let name = workload
        .resolved_name()
        .map_or_else(|| file.to_string(), ToString::to_string);
    let host_name = host.map_or_else(|| "its parent".to_owned(), |h| h.name.to_string());
    let inherited = host
        .and_then(|h| h.default_workload.as_ref())
        .map(|d| &d.kind);
    let Some(kind) = workload.kind.as_ref().or(inherited) else {
        return vec![problem(
            ProblemKind::Shape,
            format!(
                "workload {name} has no kind and {host_name} declares no default_workload.kind"
            ),
        )];
    };
    let mut found = Vec::new();
    if workload.kind.is_some() && workload.kind.as_ref() == inherited {
        found.push(problem(
            ProblemKind::RedundantDefault,
            format!(
                "`kind = \"{kind}\"` repeats {host_name}'s default_workload.kind; leave it out"
            ),
        ));
    }
    if host.is_some_and(|h| !h.runtimes.is_empty() && !h.runtimes.contains(kind)) {
        found.push(problem(
            ProblemKind::Conflict,
            format!("{host_name} cannot host kind `{kind}`"),
        ));
    }
    if plugin_rejects(
        workload.runs.plugin.as_ref().map(Slug::as_str),
        kind,
        schemas,
    ) {
        found.push(problem(
            ProblemKind::Settings,
            format!("the plugin does not support kind `{kind}`"),
        ));
    }
    found
}

fn plugin_rejects(plugin: Option<&str>, kind: &RuntimeId, schemas: &dyn SchemaProvider) -> bool {
    plugin
        .and_then(|p| schemas.schema(p))
        .is_some_and(|schema| settings::unsupported_runtime(&schema, kind))
}
