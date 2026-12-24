//! How to unblock something orca cannot do on its own.
//!
//! A tool that hits a wall (no official API, a missing grant, a host setting
//! only the operator can flip) answers with a [`Remediation`]: either an
//! [`Automatic`](Remediation::Automatic) tool call orca can run, or
//! [`ManualSteps`] for the operator. It rides on [`OrcaError::remediation`] so
//! every surface carries it intact: REST as the JSON error body, MCP as
//! `structuredContent`, the CLI as numbered steps.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::OrcaError;
use crate::json_any::JsonAny;

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "One operator action.")]
pub struct ManualStep {
    pub title: String,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "A command to run, verbatim.")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The file the step edits or inspects.")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "How to confirm the step took effect.")]
    pub verify: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Where `command` runs (e.g. \"any Proxmox cluster node\").")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The account `command` runs as (e.g. \"root\").")]
    pub run_as: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "camelCase")]
#[schemars(description = "The access the blocked call lacked.")]
pub enum MissingAccess {
    Permission {
        principal: String,
        privilege: String,
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        role: Option<String>,
    },
    #[schemars(description = "A setting only the superuser may apply, whatever the grants.")]
    RootOnly { setting: String, superuser: String },
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "camelCase")]
#[schemars(description = "Where a value passed back on completion is kept.")]
pub enum SaveTarget {
    Secret { name: String },
    Setting { key: String },
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "A value the operator passes back when the steps are done.")]
pub struct CompletionInput {
    pub name: String,
    pub label: String,
    #[serde(default)]
    pub secret: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub save_to: Option<SaveTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The retry argument this value fills.")]
    pub arg: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct FollowUpCall {
    pub tool: String,
    pub args: JsonAny,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "What finishes the action: values to pass back, a read that proves the steps took effect, and the call orca retries once they have."
)]
pub struct Completion {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<CompletionInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<FollowUpCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<FollowUpCall>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Ordered operator steps that unblock a capability orca cannot apply itself."
)]
pub struct ManualSteps {
    #[schemars(
        description = "Why this is manual (e.g. \"Unraid exposes no API for this setting\")."
    )]
    pub reason: String,
    pub steps: Vec<ManualStep>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "What becomes possible once the steps are done.")]
    pub unblocks: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing_access: Option<Box<MissingAccess>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion: Option<Box<Completion>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The pending action item orca keeps for these steps.")]
    pub action_id: Option<String>,
}

impl ManualSteps {
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            steps: Vec::new(),
            unblocks: None,
            warning: None,
            missing_access: None,
            completion: None,
            action_id: None,
        }
    }

    /// Append a step; `command`/`file`/`verify` then apply to it.
    #[must_use]
    pub fn step(mut self, title: impl Into<String>, detail: impl Into<String>) -> Self {
        self.steps.push(ManualStep {
            title: title.into(),
            detail: detail.into(),
            command: None,
            file: None,
            verify: None,
            host: None,
            run_as: None,
        });
        self
    }

    #[must_use]
    pub fn command(self, command: impl Into<String>) -> Self {
        self.with_last(|step| step.command = Some(command.into()))
    }

    #[must_use]
    pub fn file(self, file: impl Into<String>) -> Self {
        self.with_last(|step| step.file = Some(file.into()))
    }

    #[must_use]
    pub fn verify(self, verify: impl Into<String>) -> Self {
        self.with_last(|step| step.verify = Some(verify.into()))
    }

    #[must_use]
    pub fn on(self, host: impl Into<String>, run_as: impl Into<String>) -> Self {
        self.with_last(|step| {
            step.host = Some(host.into());
            step.run_as = Some(run_as.into());
        })
    }

    #[must_use]
    pub fn missing_access(mut self, access: MissingAccess) -> Self {
        self.missing_access = Some(Box::new(access));
        self
    }

    #[must_use]
    pub fn completion(mut self, completion: Completion) -> Self {
        self.completion = Some(Box::new(completion));
        self
    }

    #[must_use]
    pub fn unblocks(mut self, unblocks: impl Into<String>) -> Self {
        self.unblocks = Some(unblocks.into());
        self
    }

    #[must_use]
    pub fn warning(mut self, warning: impl Into<String>) -> Self {
        self.warning = Some(warning.into());
        self
    }

    fn with_last(mut self, edit: impl FnOnce(&mut ManualStep)) -> Self {
        if let Some(step) = self.steps.last_mut() {
            edit(step);
        }
        self
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "camelCase")]
#[schemars(description = "The way out of a blocked state.")]
pub enum Remediation {
    #[schemars(description = "A granted or declared op orca can run: invoke `tool` with `args`.")]
    Automatic {
        tool: String,
        args: JsonAny,
    },
    Manual(ManualSteps),
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "A state that needs attention, with what orca knows about why and the ways out, best first."
)]
pub struct Remedy {
    #[schemars(description = "Stable code for the state, e.g. `system.asleep`.")]
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<String>,
    #[schemars(
        description = "The fixes, best first. An `automatic` one runs `tool` with `args`: call it with `dryRun: true` for a plan, then `plan.apply`."
    )]
    pub actions: Vec<Remediation>,
}

impl Remedy {
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            cause: None,
            actions: Vec::new(),
        }
    }

    #[must_use]
    pub fn cause(mut self, cause: impl Into<String>) -> Self {
        self.cause = Some(cause.into());
        self
    }

    #[must_use]
    pub fn action(mut self, action: impl Into<Remediation>) -> Self {
        self.actions.push(action.into());
        self
    }
}

impl From<ManualSteps> for Remediation {
    fn from(steps: ManualSteps) -> Self {
        Self::Manual(steps)
    }
}

/// Renders for a terminal: numbered steps, indented specifics.
impl fmt::Display for Remediation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Automatic { tool, args } => {
                write!(f, "orca can fix this automatically: run `{tool}`")?;
                if !args.0.is_null() {
                    write!(f, " with {}", args.0)?;
                }
                Ok(())
            }
            Self::Manual(m) => {
                writeln!(f, "Manual steps required: {}", m.reason)?;
                match m.missing_access.as_deref() {
                    Some(MissingAccess::Permission {
                        principal,
                        privilege,
                        path,
                        ..
                    }) => writeln!(f, "Missing: {principal} lacks {privilege} on {path}")?,
                    Some(MissingAccess::RootOnly { setting, superuser }) => {
                        writeln!(f, "Missing: only {superuser} can set {setting}")?;
                    }
                    None => {}
                }
                if let Some(w) = &m.warning {
                    writeln!(f, "Warning: {w}")?;
                }
                for (i, s) in m.steps.iter().enumerate() {
                    writeln!(f, "  {}. {}", i + 1, s.title)?;
                    writeln!(f, "     {}", s.detail)?;
                    if let Some(file) = &s.file {
                        writeln!(f, "     file:    {file}")?;
                    }
                    if let Some(cmd) = &s.command {
                        writeln!(f, "     run:     {cmd}")?;
                    }
                    if let Some(host) = &s.host {
                        writeln!(f, "     on:      {host}")?;
                    }
                    if let Some(user) = &s.run_as {
                        writeln!(f, "     as:      {user}")?;
                    }
                    if let Some(v) = &s.verify {
                        writeln!(f, "     verify:  {v}")?;
                    }
                }
                if let Some(c) = &m.completion {
                    for input in &c.inputs {
                        writeln!(f, "Pass back: {} ({})", input.label, input.name)?;
                    }
                    if let Some(r) = &c.retry {
                        writeln!(f, "When done, orca retries `{}`", r.tool)?;
                    }
                }
                if let Some(id) = &m.action_id {
                    writeln!(
                        f,
                        "Pending action {id}: `orca action complete --id {id}` when done"
                    )?;
                }
                if let Some(u) = &m.unblocks {
                    write!(f, "This unblocks: {u}")?;
                }
                Ok(())
            }
        }
    }
}

/// Output field a successful call uses to carry follow-up [`Remediation`]
/// (e.g. a create that left out a root-only setting).
pub const ACTION_REQUIRED_FIELD: &str = "actionRequired";

#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ActionState {
    Pending,
    #[schemars(description = "Claimed by one `action.complete` while its check and retry run.")]
    Running,
    Completed,
    Dismissed,
}

impl ActionState {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Dismissed => "dismissed",
        }
    }

    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "pending" => Some(Self::Pending),
            "running" => Some(Self::Running),
            "completed" => Some(Self::Completed),
            "dismissed" => Some(Self::Dismissed),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "A persisted [`ManualSteps`] the operator still has to carry out.")]
pub struct ActionItem {
    pub id: String,
    #[schemars(description = "Same blocked call, same steps: the item is raised once.")]
    pub dedup_key: String,
    #[schemars(description = "The tool whose call was blocked.")]
    pub tool: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    pub detail: String,
    pub steps: ManualSteps,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Who made the blocked call; the retry runs only within their role.")]
    pub principal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    pub state: ActionState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Success-path answer for a status/availability query whose capability is unavailable. A failing call uses [`OrcaError::blocked`] instead."
)]
pub struct Blocked {
    #[schemars(description = "Always `false`; a single field for callers to branch on.")]
    pub available: bool,
    #[schemars(
        description = "Stable machine-readable reason (e.g. `\"unraid.vm_service_disabled\"`)."
    )]
    pub reason_code: String,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remediation: Option<Remediation>,
}

impl Blocked {
    pub fn new(reason_code: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            available: false,
            reason_code: reason_code.into(),
            detail: detail.into(),
            remediation: None,
        }
    }

    #[must_use]
    pub fn with_remediation(mut self, remediation: impl Into<Remediation>) -> Self {
        self.remediation = Some(remediation.into());
        self
    }
}

impl From<Blocked> for OrcaError {
    fn from(b: Blocked) -> Self {
        let e = Self::unavailable(b.detail).with_code(b.reason_code);
        match b.remediation {
            Some(r) => e.with_remediation(r),
            None => e,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> ManualSteps {
        ManualSteps::new("no API exists for this setting")
            .step("Enable VMs", "Settings → VM Manager → Enable VMs: Yes")
            .file("/boot/config/domain.cfg")
            .verify("virsh list succeeds")
            .step("Restart", "Restart the VM service")
            .command("/etc/rc.d/rc.libvirt restart")
            .unblocks("vm.list")
            .warning("running VMs stop")
    }

    #[test]
    fn builder_attaches_specifics_to_the_last_step() {
        let m = sample();
        assert_eq!(m.steps.len(), 2);
        assert_eq!(m.steps[0].file.as_deref(), Some("/boot/config/domain.cfg"));
        assert_eq!(m.steps[0].command, None);
        assert_eq!(
            m.steps[1].command.as_deref(),
            Some("/etc/rc.d/rc.libvirt restart")
        );
    }

    #[test]
    fn manual_round_trips_camel_case_and_tagged() {
        let r = Remediation::from(sample());
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v["type"], "manual");
        assert_eq!(v["reason"], "no API exists for this setting");
        assert_eq!(v["steps"][1]["command"], "/etc/rc.d/rc.libvirt restart");
        assert!(v["steps"][1].get("file").is_none());
        let back: Remediation = serde_json::from_value(v).unwrap();
        let Remediation::Manual(m) = back else {
            panic!("expected manual")
        };
        assert_eq!(m, sample());
    }

    #[test]
    fn automatic_round_trips() {
        let r = Remediation::Automatic {
            tool: "unraid.vm.enable".into(),
            args: serde_json::json!({"id": "x"}).into(),
        };
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v["type"], "automatic");
        assert_eq!(v["tool"], "unraid.vm.enable");
        let back: Remediation = serde_json::from_value(v).unwrap();
        assert!(matches!(back, Remediation::Automatic { tool, .. } if tool == "unraid.vm.enable"));
    }

    #[test]
    fn blocked_serializes_camel_case_and_converts_to_error() {
        let b = Blocked::new("unraid.vm_service_disabled", "VM service is off")
            .with_remediation(sample());
        let v = serde_json::to_value(&b).unwrap();
        assert_eq!(v["available"], false);
        assert_eq!(v["reasonCode"], "unraid.vm_service_disabled");
        assert_eq!(v["remediation"]["type"], "manual");

        let e = OrcaError::from(b);
        assert_eq!(e.kind, crate::ErrorKind::Unavailable);
        assert_eq!(e.code.as_deref(), Some("unraid.vm_service_disabled"));
        assert!(e.remediation.is_some());
    }

    #[test]
    fn manual_renders_numbered_steps() {
        let text = Remediation::from(sample()).to_string();
        assert!(text.starts_with("Manual steps required: no API exists"));
        assert!(text.contains("Warning: running VMs stop"));
        assert!(text.contains("  1. Enable VMs\n"));
        assert!(text.contains("     file:    /boot/config/domain.cfg\n"));
        assert!(text.contains("  2. Restart\n"));
        assert!(text.contains("     run:     /etc/rc.d/rc.libvirt restart\n"));
        assert!(text.ends_with("This unblocks: vm.list"));
    }

    #[test]
    fn access_gap_round_trips_and_renders_host_user_and_retry() {
        let m = ManualSteps::new("token lacks SDN.Use")
            .missing_access(MissingAccess::Permission {
                principal: "orca@pve!orca".into(),
                privilege: "SDN.Use".into(),
                path: "/sdn/zones/localnetwork/vmbr0".into(),
                role: Some("PVESDNUser".into()),
            })
            .step("Grant", "grant to the token")
            .command("sudo /usr/sbin/pveum acl modify /sdn/zones/localnetwork/vmbr0 --tokens 'orca@pve!orca' --roles PVESDNUser")
            .on("a cluster node", "a sudoer")
            .completion(Completion {
                inputs: vec![],
                check: None,
                retry: Some(FollowUpCall {
                    tool: "proxmox.post_create_vm_nodes_node_lxc".into(),
                    args: serde_json::json!({"node": "node-14"}).into(),
                }),
            });
        let v = serde_json::to_value(Remediation::from(m.clone())).unwrap();
        assert_eq!(v["missingAccess"]["type"], "permission");
        assert_eq!(v["steps"][0]["runAs"], "a sudoer");
        assert_eq!(
            v["completion"]["retry"]["tool"],
            "proxmox.post_create_vm_nodes_node_lxc"
        );
        let Remediation::Manual(back) = serde_json::from_value(v).unwrap() else {
            panic!("expected manual")
        };
        assert_eq!(back, m);
        let text = Remediation::from(m).to_string();
        assert!(
            text.contains("Missing: orca@pve!orca lacks SDN.Use on /sdn/zones/localnetwork/vmbr0")
        );
        assert!(text.contains("     on:      a cluster node\n"));
        assert!(text.contains("     as:      a sudoer\n"));
        assert!(text.contains("When done, orca retries `proxmox.post_create_vm_nodes_node_lxc`"));
    }
}
