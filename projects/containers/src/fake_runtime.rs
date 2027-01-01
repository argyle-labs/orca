use std::collections::HashMap;
use std::sync::Mutex;

use container_runtime::{
    AdapterError, Container, ContainerExecOutput, ContainerState, DaemonSecurity, HostObservation,
    ListFilter, Liveness, LogTail, RuntimeAdapter, RuntimeKind, WedgeRecoverer,
};

pub(crate) struct ScriptedRecoverer {
    refusal: Option<String>,
    calls: Mutex<u32>,
}

impl ScriptedRecoverer {
    pub(crate) fn succeeding() -> Self {
        Self {
            refusal: None,
            calls: Mutex::new(0),
        }
    }

    pub(crate) fn refusing(message: &str) -> Self {
        Self {
            refusal: Some(message.to_owned()),
            calls: Mutex::new(0),
        }
    }
}

#[orca::seam]
impl WedgeRecoverer for ScriptedRecoverer {
    async fn attempt_unwedge(&self, _c: &Container) -> Result<(), AdapterError> {
        *self.calls.lock().expect("mutex poisoned") += 1;
        self.refusal.as_ref().map_or(Ok(()), |message| {
            Err(AdapterError::Refused(message.clone()))
        })
    }
}

fn as_recoverer(recoverer: &ScriptedRecoverer) -> &dyn WedgeRecoverer {
    recoverer
}

pub(crate) struct FakeRuntime {
    kind: RuntimeKind,
    containers: Mutex<Vec<Container>>,
    started: Mutex<Vec<String>>,
    list_err: Mutex<Option<AdapterError>>,
    start_err: Mutex<HashMap<String, AdapterError>>,
    observation: Mutex<HostObservation>,
    liveness: Mutex<Vec<Liveness>>,
    recoverer: Option<ScriptedRecoverer>,
    daemon: Option<DaemonSecurity>,
}

impl FakeRuntime {
    pub(crate) fn new(kind: RuntimeKind, containers: Vec<Container>) -> Self {
        Self {
            kind,
            containers: Mutex::new(containers),
            started: Mutex::new(Vec::new()),
            list_err: Mutex::new(None),
            start_err: Mutex::new(HashMap::new()),
            observation: Mutex::new(HostObservation::default()),
            liveness: Mutex::new(Vec::new()),
            recoverer: None,
            daemon: None,
        }
    }

    pub(crate) fn empty(kind: RuntimeKind) -> Self {
        Self::new(kind, Vec::new())
    }

    pub(crate) fn with_liveness(self, sequence: Vec<Liveness>) -> Self {
        *self.liveness.lock().expect("mutex poisoned") = sequence;
        self
    }

    pub(crate) fn with_daemon(mut self, daemon: Option<DaemonSecurity>) -> Self {
        self.daemon = daemon;
        self
    }

    pub(crate) fn with_recoverer(mut self, recoverer: ScriptedRecoverer) -> Self {
        self.recoverer = Some(recoverer);
        self
    }

    pub(crate) fn started_ids(&self) -> Vec<String> {
        self.started.lock().expect("mutex poisoned").clone()
    }

    pub(crate) fn recover_calls(&self) -> u32 {
        self.recoverer.as_ref().map_or(0, |recoverer| {
            *recoverer.calls.lock().expect("mutex poisoned")
        })
    }

    pub(crate) fn set_list_error(&self, err: AdapterError) {
        *self.list_err.lock().expect("mutex poisoned") = Some(err);
    }

    pub(crate) fn set_start_error(&self, id: &str, err: AdapterError) {
        self.start_err
            .lock()
            .expect("mutex poisoned")
            .insert(id.to_owned(), err);
    }

    pub(crate) fn set_state(&self, id: &str, state: ContainerState) {
        let mut containers = self.containers.lock().expect("mutex poisoned");
        for c in containers.iter_mut().filter(|c| c.id == id) {
            c.state = state;
        }
    }

    pub(crate) fn set_observation(&self, obs: HostObservation) {
        *self.observation.lock().expect("mutex poisoned") = obs;
    }
}

#[orca::seam]
impl RuntimeAdapter for FakeRuntime {
    fn kind(&self) -> RuntimeKind {
        self.kind
    }
    async fn list(&self, _f: &ListFilter) -> Result<Vec<Container>, AdapterError> {
        let injected = self.list_err.lock().expect("mutex poisoned").take();
        if let Some(e) = injected {
            return Err(e);
        }
        Ok(self.containers.lock().expect("mutex poisoned").clone())
    }
    async fn inspect(&self, id: &str) -> Result<Container, AdapterError> {
        self.containers
            .lock()
            .expect("mutex poisoned")
            .iter()
            .find(|c| c.id == id)
            .cloned()
            .ok_or_else(|| AdapterError::NotFound(id.into()))
    }
    async fn start(&self, id: &str) -> Result<(), AdapterError> {
        let injected = self.start_err.lock().expect("mutex poisoned").remove(id);
        if let Some(e) = injected {
            return Err(e);
        }
        self.started
            .lock()
            .expect("mutex poisoned")
            .push(id.to_owned());
        Ok(())
    }
    async fn stop(&self, _id: &str) -> Result<(), AdapterError> {
        Ok(())
    }
    async fn restart(&self, _id: &str) -> Result<(), AdapterError> {
        Ok(())
    }
    async fn logs(&self, id: &str, tail: LogTail) -> Result<String, AdapterError> {
        Ok(format!("{}:{}:{}", self.kind.as_str(), id, tail.0))
    }
    async fn exec(
        &self,
        id: &str,
        cmd: &[String],
        _stdin: Option<String>,
    ) -> Result<ContainerExecOutput, AdapterError> {
        Ok(ContainerExecOutput {
            exit_code: Some(0),
            stdout: format!("{}:{}:{}", self.kind.as_str(), id, cmd.join(" ")),
            stderr: String::new(),
        })
    }
    async fn observe(&self, _c: &Container) -> HostObservation {
        self.observation.lock().expect("mutex poisoned").clone()
    }
    async fn probe_liveness(&self, _c: &Container) -> Liveness {
        let mut sequence = self.liveness.lock().expect("mutex poisoned");
        match sequence.len() {
            0 => Liveness::NotApplicable,
            1 => sequence[0],
            _ => sequence.remove(0),
        }
    }
    fn wedge_recoverer(&self) -> Option<&dyn WedgeRecoverer> {
        self.recoverer.as_ref().map(as_recoverer)
    }
    async fn daemon_security(&self) -> Result<DaemonSecurity, AdapterError> {
        self.daemon
            .clone()
            .ok_or_else(|| AdapterError::Refused("unknown".into()))
    }
}
