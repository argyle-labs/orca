use crate::managed_mounts::ManagedMount;
use plugin_toolkit::storage::{MountOutcome, MountStyle, StorageCapability, backend};

#[derive(Debug, Clone, Default)]
pub struct UserspaceOutcome {
    pub mounted: Vec<String>,
    pub unmounted: Vec<String>,
    pub errors: Vec<String>,
}

#[must_use]
pub fn is_userspace_mount(m: &ManagedMount) -> bool {
    backend(&m.backend).is_some_and(|b| b.mount_style() == MountStyle::UserspaceProcess)
}

fn share_id(m: &ManagedMount) -> &str {
    &m.source
}

pub async fn reconcile(mounts: &[ManagedMount]) -> UserspaceOutcome {
    let mut out = UserspaceOutcome::default();
    for m in mounts.iter().filter(|m| is_userspace_mount(m)) {
        if m.enabled {
            reconcile_up(m, &mut out).await;
        } else {
            reconcile_down(m, &mut out).await;
        }
    }
    out
}

async fn reconcile_up(m: &ManagedMount, out: &mut UserspaceOutcome) {
    let Some(b) = backend(&m.backend) else {
        out.errors.push(format!(
            "{}: backend `{}` not registered",
            m.target, m.backend
        ));
        return;
    };
    if !b.supports(StorageCapability::Mount) {
        out.errors.push(format!(
            "{}: backend `{}` does not support mount",
            m.target, m.backend
        ));
        return;
    }

    if let Some(secret_name) = m.credential.as_deref().filter(|c| !c.is_empty()) {
        match plugin_toolkit::secrets::get_required(secret_name) {
            Ok(_resolved) => {}
            Err(e) => {
                tracing::warn!(
                    target = %m.target,
                    "resolve userspace mount credential: {e}; mount will fail closed"
                );
                out.errors
                    .push(format!("{}: credential unresolved", m.target));
                return;
            }
        }
    }

    match b.mount(share_id(m), &m.target).await {
        Ok(MountOutcome { mounted: true, .. }) => out.mounted.push(m.target.clone()),
        Ok(MountOutcome { mounted: false, .. }) => out
            .errors
            .push(format!("{}: backend reported not mounted", m.target)),
        Err(e) => out.errors.push(format!("{}: mount: {e}", m.target)),
    }
}

async fn reconcile_down(m: &ManagedMount, out: &mut UserspaceOutcome) {
    let Some(b) = backend(&m.backend) else {
        return;
    };
    if !b.supports(StorageCapability::Unmount) {
        return;
    }
    match b.unmount(&m.target).await {
        Ok(_) => out.unmounted.push(m.target.clone()),
        Err(e) => out.errors.push(format!("{}: unmount: {e}", m.target)),
    }
}

pub async fn teardown(pairs: &[(String, String)]) -> Vec<String> {
    let mut errors = Vec::new();
    for (backend_name, target) in pairs {
        let Some(b) = backend(backend_name) else {
            continue;
        };
        if b.mount_style() != MountStyle::UserspaceProcess
            || !b.supports(StorageCapability::Unmount)
        {
            continue;
        }
        if let Err(e) = b.unmount(target).await {
            errors.push(format!("{target}: unmount: {e}"));
        }
    }
    errors
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_storage::Registered;
    use plugin_toolkit::storage::{
        Share, StorageBackend, StorageError, StorageKind, StorageProvider, Usage,
    };
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn mount(name: &str, backend: &str, kind: &str, credential: Option<&str>) -> ManagedMount {
        ManagedMount {
            name: name.into(),
            backend: backend.into(),
            kind: kind.into(),
            source: format!("s3://bucket/{name}"),
            failover_sources: None,
            target: format!("/mnt/{name}"),
            fstype: "fuse".into(),
            options: None,
            credential: credential.map(str::to_owned),
            remount_policy: None,
            routes: utils::route::Routes::default(),
            enabled: true,
        }
    }

    #[derive(Default)]
    struct FakeObject {
        name: String,
        mount_calls: Arc<AtomicUsize>,
        unmount_calls: Arc<AtomicUsize>,
        last_id: Arc<std::sync::Mutex<Option<String>>>,
    }

    #[derive::orca_async]
    impl StorageBackend for FakeObject {
        fn name(&self) -> &str {
            &self.name
        }
        fn kind(&self) -> StorageKind {
            StorageKind::Object
        }
        fn capabilities(&self) -> Vec<StorageCapability> {
            vec![
                StorageCapability::Mount,
                StorageCapability::Unmount,
                StorageCapability::Usage,
            ]
        }
        fn endpoint(&self) -> String {
            "s3://bucket".into()
        }
        fn mount_style(&self) -> MountStyle {
            MountStyle::UserspaceProcess
        }
        async fn mount(&self, id: &str, target: &str) -> Result<MountOutcome, StorageError> {
            self.mount_calls.fetch_add(1, Ordering::SeqCst);
            *self.last_id.lock().unwrap() = Some(id.to_owned());
            Ok(MountOutcome {
                target: target.to_owned(),
                mounted: true,
                recovered: false,
                detail: None,
            })
        }
        async fn unmount(&self, target: &str) -> Result<MountOutcome, StorageError> {
            self.unmount_calls.fetch_add(1, Ordering::SeqCst);
            Ok(MountOutcome {
                target: target.to_owned(),
                mounted: false,
                recovered: false,
                detail: None,
            })
        }
        async fn usage(&self, id: &str) -> Result<Usage, StorageError> {
            Ok(Usage {
                id: id.to_owned(),
                total_bytes: 0,
                used_bytes: 0,
                available_bytes: 0,
            })
        }
        fn provider(&self) -> StorageProvider {
            StorageProvider {
                name: self.name.clone(),
                kind: self.kind(),
                endpoint: self.endpoint(),
                capabilities: self.capabilities(),
            }
        }
        async fn list_shares(&self) -> Result<Vec<Share>, StorageError> {
            Ok(vec![])
        }
    }

    #[derive(Default)]
    struct FakeNas {
        name: String,
        mount_calls: Arc<AtomicUsize>,
    }

    #[derive::orca_async]
    impl StorageBackend for FakeNas {
        fn name(&self) -> &str {
            &self.name
        }
        fn kind(&self) -> StorageKind {
            StorageKind::NetworkShare
        }
        fn capabilities(&self) -> Vec<StorageCapability> {
            vec![StorageCapability::Mount, StorageCapability::Unmount]
        }
        fn endpoint(&self) -> String {
            "nfs://nas".into()
        }
        async fn mount(&self, _id: &str, target: &str) -> Result<MountOutcome, StorageError> {
            self.mount_calls.fetch_add(1, Ordering::SeqCst);
            Ok(MountOutcome {
                target: target.to_owned(),
                mounted: true,
                recovered: false,
                detail: None,
            })
        }
    }

    #[tokio::test]
    #[serial_test::serial(storage_registry)]
    async fn userspace_mount_dispatches_to_backend_not_autofs() {
        let calls = Arc::new(AtomicUsize::new(0));
        let _reg = Registered::new(Arc::new(FakeObject {
            name: "obj-dispatch".into(),
            mount_calls: Arc::clone(&calls),
            ..Default::default()
        }));
        let m = mount("d1", "obj-dispatch", "object", None);
        assert!(is_userspace_mount(&m));

        let out = reconcile(&[m]).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1, "mount() must be called");
        assert_eq!(out.mounted, vec!["/mnt/d1".to_owned()]);
        assert!(out.errors.is_empty(), "errors: {:?}", out.errors);
    }

    #[tokio::test]
    #[serial_test::serial(storage_registry)]
    async fn kernel_mount_is_not_a_userspace_mount() {
        let calls = Arc::new(AtomicUsize::new(0));
        let _reg = Registered::new(Arc::new(FakeNas {
            name: "nas-guard".into(),
            mount_calls: Arc::clone(&calls),
        }));
        let m = mount("k1", "nas-guard", "network_share", None);
        assert!(!is_userspace_mount(&m));
        let out = reconcile(&[m]).await;
        assert_eq!(calls.load(Ordering::SeqCst), 0, "autofs owns kernel mounts");
        assert!(out.mounted.is_empty());
    }

    #[tokio::test]
    #[serial_test::serial(storage_registry)]
    async fn disabled_userspace_mount_is_torn_down() {
        let mounts = Arc::new(AtomicUsize::new(0));
        let unmounts = Arc::new(AtomicUsize::new(0));
        let _reg = Registered::new(Arc::new(FakeObject {
            name: "obj-teardown".into(),
            mount_calls: Arc::clone(&mounts),
            unmount_calls: Arc::clone(&unmounts),
            ..Default::default()
        }));
        let mut m = mount("t1", "obj-teardown", "object", None);
        m.enabled = false;

        let out = reconcile(&[m]).await;
        assert_eq!(mounts.load(Ordering::SeqCst), 0, "disabled must not mount");
        assert_eq!(unmounts.load(Ordering::SeqCst), 1, "disabled must unmount");
        assert_eq!(out.unmounted, vec!["/mnt/t1".to_owned()]);
    }

    #[tokio::test]
    #[serial_test::serial(storage_registry)]
    async fn teardown_kills_the_process_for_removed_mounts() {
        let unmounts = Arc::new(AtomicUsize::new(0));
        let _reg = Registered::new(Arc::new(FakeObject {
            name: "obj-removed".into(),
            unmount_calls: Arc::clone(&unmounts),
            ..Default::default()
        }));
        let errors = teardown(&[("obj-removed".into(), "/mnt/gone".into())]).await;
        assert_eq!(unmounts.load(Ordering::SeqCst), 1);
        assert!(errors.is_empty(), "errors: {errors:?}");
    }

    #[tokio::test]
    #[serial_test::serial(storage_registry)]
    async fn credential_is_resolved_before_mount_and_never_logged() {
        let calls = Arc::new(AtomicUsize::new(0));
        let _reg = Registered::new(Arc::new(FakeObject {
            name: "obj-cred".into(),
            mount_calls: Arc::clone(&calls),
            ..Default::default()
        }));
        let m = mount("c1", "obj-cred", "object", Some("no-such-secret"));
        let out = reconcile(&[m]).await;
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "must not mount when credential unresolved"
        );
        assert_eq!(out.errors.len(), 1);
        assert!(
            out.errors[0].contains("credential unresolved"),
            "got: {}",
            out.errors[0]
        );
        assert!(
            !out.errors[0].contains("no-such-secret"),
            "secret name must not leak into the error"
        );
    }

    #[tokio::test]
    #[serial_test::serial(storage_registry)]
    async fn mount_receives_the_declared_source_as_share_id() {
        let last = Arc::new(std::sync::Mutex::new(None));
        let _reg = Registered::new(Arc::new(FakeObject {
            name: "obj-id".into(),
            last_id: Arc::clone(&last),
            ..Default::default()
        }));
        let m = mount("s1", "obj-id", "object", None);
        drop(reconcile(&[m]).await);
        assert_eq!(last.lock().unwrap().as_deref(), Some("s3://bucket/s1"));
    }
}
