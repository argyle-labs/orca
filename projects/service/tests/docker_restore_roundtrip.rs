fn sh(args: &[&str]) -> (bool, String) {
    let Some((program, rest)) = args.split_first() else {
        return (false, String::new());
    };
    match utils::command::new(program).args(rest).output() {
        Ok(o) => (
            o.status.success(),
            String::from_utf8_lossy(&o.stdout).trim().to_owned(),
        ),
        Err(_) => (false, String::new()),
    }
}

fn docker_available() -> bool {
    sh(&["docker", "info", "--format", "{{.ServerVersion}}"]).0
}

#[tokio::test]
async fn a_restore_actually_brings_back_the_backed_up_bytes() {
    struct Cleanup(String);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            drop(sh(&["docker", "rm", "-f", &self.0]));
        }
    }

    if !docker_available() {
        eprintln!(
            "SKIP: no reachable docker daemon. This is the only test that proves \
             a real backup can be read back; run it with a daemon up."
        );
        return;
    }

    let name = format!("orca-restore-it-{}", std::process::id());
    drop(sh(&["docker", "rm", "-f", &name]));

    let (ok, err) = sh(&[
        "docker", "run", "-d", "--name", &name, "alpine:3", "sleep", "600",
    ]);
    assert!(ok, "could not start the fixture container: {err}");

    let _guard = Cleanup(name.clone());

    {
        assert!(
            sh(&[
                "docker",
                "exec",
                &name,
                "sh",
                "-c",
                "mkdir -p /data && printf ORIGINAL > /data/state.txt",
            ])
            .0,
            "could not seed the fixture data"
        );

        let method = service::backup_method("tar").expect("tar method registered");
        let paths = ["/data".to_owned()];
        let env = service::BackupEnv::from_process();
        let ctx = || service::BackupContext {
            runtime: service::Runtime::Docker,
            instance: &name,
            provider: "orca-it",
            data_paths: &paths,
            exclude: &[],
            env: &env,
        };

        let artifact = method.backup(ctx()).await.expect("backup");
        assert!(
            std::path::Path::new(&artifact.path).exists(),
            "backup reported `{}` but nothing is there",
            artifact.path
        );

        assert!(
            sh(&[
                "docker",
                "exec",
                &name,
                "sh",
                "-c",
                "printf CORRUPTED > /data/state.txt",
            ])
            .0
        );
        assert_eq!(
            sh(&["docker", "exec", &name, "cat", "/data/state.txt"]).1,
            "CORRUPTED",
            "the fixture did not actually change"
        );

        method.restore(ctx(), &artifact).await.expect("restore");

        assert_eq!(
            sh(&["docker", "exec", &name, "cat", "/data/state.txt"]).1,
            "ORIGINAL",
            "restore reported success but the data did not come back"
        );
        assert_eq!(
            sh(&["docker", "inspect", "-f", "{{.State.Running}}", &name]).1,
            "true",
            "the unit was not restarted after the restore"
        );

        drop(std::fs::remove_file(&artifact.path));
    }
}
