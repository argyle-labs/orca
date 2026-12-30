use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use fleet_config::common::RouteDecl;
use fleet_config::common::{
    CredentialDecl, EndpointDecl, HttpUrl, ReleaseChannel, RuntimeId, SystemEndpoint,
    WorkloadEndpoint,
};
use fleet_config::network::{AllAccessPoints, BroadcastOn, ClientKind};
use fleet_config::system::{
    AllMembers, ClusterEndpoint, ClusterMembers, MountBinding, PluginResolution, RunnerCache,
    SlotBinding, VolumeCache,
};
use fleet_config::{
    Document, LintProblem, LintReport, LintSeverity, PluginSettingsSchema, ProblemKind,
    RuntimeProviders, SchemaProvider, TreeFileKind, load, load_with,
};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn report(name: &str) -> LintReport {
    load(&fixture(name)).report
}

fn try_tree(files: &[(&str, &str)]) -> std::io::Result<tempfile::TempDir> {
    let dir = tempfile::tempdir()?;
    for (file, source) in files {
        let path = dir.path().join(file);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, source)?;
    }
    Ok(dir)
}

fn problems_of(report: &LintReport, kind: ProblemKind) -> Vec<LintProblem> {
    report
        .problems
        .iter()
        .filter(|p| p.kind == kind)
        .cloned()
        .collect()
}

fn single(report: &LintReport, kind: ProblemKind) -> LintProblem {
    let mut matching = problems_of(report, kind);
    assert_eq!(matching.len(), 1, "{:#?}", report.problems);
    matching.swap_remove(0)
}

const HOST: (&str, &str) = (
    "host-a/system.toml",
    "[system]\nname = \"host-a\"\nkind = \"workstation\"\n",
);

fn only_problem(name: &str, kind: ProblemKind) -> Vec<LintProblem> {
    let report = report(name);
    let matching = report
        .problems
        .iter()
        .filter(|p| p.kind == kind)
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(matching.len(), 1, "{:#?}", report.problems);
    matching
}

#[test]
fn clean_fixture_passes_and_claims_every_kind() {
    let loaded = load(&fixture("clean"));
    assert!(loaded.report.is_clean(), "{:#?}", loaded.report.problems);
    assert_eq!(loaded.report.files, loaded.fleet.items().count());
    let seen = loaded
        .fleet
        .items()
        .map(|i| i.document.kind())
        .collect::<BTreeSet<_>>();
    assert_eq!(seen, TreeFileKind::ALL.iter().copied().collect());
    let ntfy = loaded
        .fleet
        .items()
        .find(|i| i.file.ends_with("ntfy.toml"))
        .unwrap();
    assert!(matches!(ntfy.document, Document::Workload(_)));
    assert_eq!(
        ntfy.parent.as_deref(),
        Some(Path::new("cluster-a/node-b/workloads/docker-b/system.toml"))
    );
    let docker_b = loaded
        .fleet
        .items()
        .find(|i| i.file == Path::new("cluster-a/node-b/workloads/docker-b/system.toml"))
        .unwrap();
    assert_eq!(
        docker_b.parent.as_deref(),
        Some(Path::new("cluster-a/node-b/system.toml"))
    );
}

#[test]
fn unclaimed_files_fail_and_are_all_reported() {
    let report = report("unclaimed");
    let files = report
        .problems
        .iter()
        .filter(|p| p.kind == ProblemKind::Unclaimed)
        .map(|p| p.file.as_str())
        .collect::<Vec<_>>();
    assert_eq!(files, ["stray-folder/notes.toml", "stray.toml"]);
}

#[test]
fn unknown_key_fails_at_its_line() {
    let problem = &only_problem("unknown_key", ProblemKind::Shape)[0];
    assert_eq!((problem.file.as_str(), problem.line), ("networks.toml", 3));
    assert!(problem.message.contains("colour"), "{}", problem.message);
}

#[test]
fn bad_route_element_fails() {
    let problem = &only_problem("bad_route", ProblemKind::Shape)[0];
    assert_eq!(problem.file, "host-a/system.toml");
    assert_eq!(problem.line, 4);
    assert!(
        problem.message.contains("unknown field `net`"),
        "{}",
        problem.message
    );
}

#[test]
fn two_segment_secret_path_fails() {
    let problem = &only_problem("short_secret", ProblemKind::Shape)[0];
    assert_eq!(problem.line, 5);
    assert!(problem.message.contains("exactly 3"), "{}", problem.message);
}

#[test]
fn plaintext_secret_in_opaque_config_fails() {
    let problem = &only_problem("plaintext_secret", ProblemKind::PlaintextSecret)[0];
    assert_eq!(problem.file, "host-a/plugins/onepassword.toml");
    assert_eq!((problem.line, problem.column), (6, 9));
}

#[test]
fn every_value_secret_shape_fails_under_a_neutral_key() {
    let report = report("value_secrets");
    let files = problems_of(&report, ProblemKind::PlaintextSecret)
        .into_iter()
        .map(|p| p.file)
        .collect::<Vec<_>>();
    assert_eq!(
        files,
        [
            "host-a/plugins/api-key.toml",
            "host-a/plugins/chat-token.toml",
            "host-a/plugins/cloud-key-id.toml",
            "host-a/plugins/forge-token.toml",
            "host-a/plugins/gitlab-token.toml",
            "host-a/plugins/jwt.toml",
            "host-a/plugins/private-key.toml",
            "host-a/plugins/random-token.toml",
        ]
    );
}

#[test]
fn dataset_parents_come_from_the_path() {
    let loaded = load(&fixture("clean"));
    let tv = loaded
        .fleet
        .items()
        .find(|i| i.file == Path::new("datasets/data/media/tv.toml"))
        .unwrap();
    assert_eq!(
        tv.parent.as_deref(),
        Some(Path::new("datasets/data/media.toml"))
    );
}

#[test]
fn a_dataset_folder_without_a_sibling_file_is_a_grouping_namespace() {
    let root = try_tree(&[("datasets/s3/cache.toml", "[dataset]\nname = \"s3/cache\"\n")]).unwrap();
    let loaded = load(root.path());
    assert!(loaded.report.is_clean(), "{:#?}", loaded.report.problems);
    let cache = loaded.fleet.items().next().unwrap();
    assert_eq!(cache.file, Path::new("datasets/s3/cache.toml"));
    assert_eq!(cache.parent, None);
}

#[test]
fn a_dataset_name_must_match_its_path() {
    let root = try_tree(&[("datasets/s3/cache.toml", "[dataset]\nname = \"s3-cache\"\n")]).unwrap();
    let problem = single(&load(root.path()).report, ProblemKind::NameMismatch);
    assert_eq!((problem.line, problem.column), (2, 8));
    assert!(
        problem.message.contains("`s3/cache`"),
        "{}",
        problem.message
    );
}

fn plugin_tree(plugin: &str) -> std::io::Result<tempfile::TempDir> {
    try_tree(&[HOST, ("host-a/plugins/walrus.toml", plugin)])
}

fn loaded_plugin(loaded: &fleet_config::LoadedTree) -> Option<&fleet_config::system::PluginFile> {
    loaded.fleet.items().find_map(|i| {
        if let Document::Plugin(plugin) = &i.document {
            Some(plugin)
        } else {
            None
        }
    })
}

#[test]
fn a_plugin_channel_defaults_to_stable() {
    let root = plugin_tree("[plugin]\nname = \"walrus\"\n").unwrap();
    let loaded = load(root.path());
    assert!(loaded.report.is_clean(), "{:#?}", loaded.report.problems);
    assert_eq!(
        loaded_plugin(&loaded).unwrap().plugin.channel,
        ReleaseChannel::Stable
    );
}

#[test]
fn a_plugin_may_name_one_source() {
    let root = plugin_tree("[plugin]\nname = \"walrus\"\nsource = \"gitea\"\n").unwrap();
    let loaded = load(root.path());
    assert!(loaded.report.is_clean(), "{:#?}", loaded.report.problems);
    assert_eq!(
        loaded_plugin(&loaded).unwrap().plugin.resolution,
        PluginResolution::Source("gitea".to_owned())
    );
}

#[test]
fn a_plugin_with_both_source_and_repo_fails() {
    let root = plugin_tree(
        "[plugin]\nname = \"walrus\"\nsource = \"gitea\"\nrepo = { source = \"gitea\", path = \"org/walrus\" }\n",
    )
    .unwrap();
    let problem = single(&load(root.path()).report, ProblemKind::Shape);
    assert_eq!(problem.file, "host-a/plugins/walrus.toml");
    assert!(problem.message.contains("keep one"), "{}", problem.message);
}

fn client_file(kind: &str, interfaces: &str) -> String {
    format!("[client]\nname = \"watch-a\"\nkind = \"{kind}\"\n{interfaces}")
}

const WIFI: &str = "\n[[client.interface]]\nname = \"wifi\"\nkind = \"wireless\"\nmac = \"02:00:00:00:00:01\"\nnetwork = \"lan\"\n";

#[test]
fn a_precise_client_kind_is_clean() {
    let root = try_tree(&[("network/clients/watch-a.toml", &client_file("watch", WIFI))]).unwrap();
    let report = load(root.path()).report;
    assert!(report.problems.is_empty(), "{:#?}", report.problems);
}

#[test]
fn other_and_iot_client_kinds_warn_but_pass() {
    for kind in ["other", "iot"] {
        let root = try_tree(&[("network/clients/watch-a.toml", &client_file(kind, WIFI))]).unwrap();
        let report = load(root.path()).report;
        let problem = single(&report, ProblemKind::ImpreciseKind);
        assert_eq!(problem.severity, LintSeverity::Warning);
        assert_eq!((problem.line, problem.column), (3, 8));
        assert!(problem.to_string().contains("warning: "), "{problem}");
        assert!(report.is_clean(), "{:#?}", report.problems);
    }
}

#[test]
fn iot_reads_as_sensor() {
    let root = try_tree(&[("network/clients/watch-a.toml", &client_file("iot", WIFI))]).unwrap();
    let loaded = load(root.path());
    let Some(Document::Client(client)) = loaded.fleet.items().next().map(|i| &i.document) else {
        panic!("client did not load");
    };
    assert_eq!(client.client.kind, ClientKind::Sensor);
}

#[test]
fn a_client_needs_an_interface() {
    let root = try_tree(&[(
        "network/clients/watch-a.toml",
        &client_file("watch", "interface = []\n"),
    )])
    .unwrap();
    let problem = single(&load(root.path()).report, ProblemKind::Shape);
    assert!(
        problem.message.contains("at least one"),
        "{}",
        problem.message
    );
}

#[test]
fn client_interfaces_may_not_share_a_mac() {
    let twice = format!(
        "{WIFI}{}",
        WIFI.replace("\"wifi\"", "\"ethernet\"")
            .replace("wireless", "wired")
    );
    let root = try_tree(&[(
        "network/clients/watch-a.toml",
        &client_file("watch", &twice),
    )])
    .unwrap();
    let problem = single(&load(root.path()).report, ProblemKind::Conflict);
    assert!(
        problem.message.contains("`ethernet`"),
        "{}",
        problem.message
    );
}

#[test]
fn ssids_live_on_the_controller_workload() {
    let loaded = load(&fixture("clean"));
    let Some(Document::Workload(controller)) = loaded
        .fleet
        .items()
        .find(|i| i.file.ends_with("wifi-controller.toml"))
        .map(|i| &i.document)
    else {
        panic!("controller did not load");
    };
    let ssids = &controller.body.wifi.as_ref().unwrap().ssid;
    assert_eq!(
        ssids[0].broadcast_on,
        BroadcastOn::All(AllAccessPoints::All)
    );
    assert_eq!(
        ssids[1].broadcast_on,
        BroadcastOn::AccessPoints(vec!["ap-b".to_owned()])
    );
}

#[test]
fn access_points_hold_hardware_facts_only() {
    let ap = "[access_point]\nname = \"ap-a\"\nmodel = \"x\"\nmanaged_by = { workload = \"c\" }\nuplink = { switch = \"s\", port = \"1\" }\nups = \"none\"\n";
    let with_ssids = format!("{ap}ssids = {{ same_as = \"ap-b\" }}\n");
    let legacy = ap.replace(
        "{ workload = \"c\" }",
        "{ system = \"c\", plugin = \"unifi\" }",
    );
    let unmanaged = ap.replace("managed_by = { workload = \"c\" }\n", "");
    for bad in [with_ssids.as_str(), legacy.as_str(), unmanaged.as_str()] {
        let root = try_tree(&[("network/access-points/ap-a.toml", bad)]).unwrap();
        single(&load(root.path()).report, ProblemKind::Shape);
    }
}

#[test]
fn a_wireless_interface_cannot_have_an_uplink() {
    let wired_uplink = WIFI.replace(
        "network = \"lan\"\n",
        "network = \"lan\"\nuplink = { switch = \"s\", port = \"1\" }\n",
    );
    let root = try_tree(&[(
        "network/clients/watch-a.toml",
        &client_file("watch", &wired_uplink),
    )])
    .unwrap();
    let problem = single(&load(root.path()).report, ProblemKind::Conflict);
    assert!(problem.message.contains("`wifi`"), "{}", problem.message);
}

#[test]
fn policy_allow_names_things_and_rejects_bare_ports() {
    let policy = |allow: &str| {
        format!(
            "[[network]]\nname = \"iot\"\n\n[[network.policy]]\nto = \"lan\"\nallow = {allow}\n"
        )
    };
    let clean = try_tree(&[(
        "networks.toml",
        &policy("[\"mqtt\", \"haos:8123\", \"lan\"]"),
    )])
    .unwrap();
    let report = load(clean.path()).report;
    assert!(report.is_clean(), "{:#?}", report.problems);
    for bad in ["[\"1883\"]", "[1883]"] {
        let root = try_tree(&[("networks.toml", &policy(bad))]).unwrap();
        single(&load(root.path()).report, ProblemKind::Shape);
    }
}

#[test]
fn served_ports_need_a_known_protocol() {
    let root = try_tree(&[
        HOST,
        (
            "host-a/workloads/broker.toml",
            "[workload]\nname = \"broker\"\nkind = \"docker\"\nserves = [{ port = 1883, protocol = \"sctp\", name = \"mqtt\" }]\n",
        ),
    ])
    .unwrap();
    let problem = single(&load(root.path()).report, ProblemKind::Shape);
    assert_eq!(problem.file, "host-a/workloads/broker.toml");
}

#[test]
fn endpoints_take_a_url_a_workload_a_system_or_cluster_members() {
    let cluster = |endpoint: &str| {
        format!(
            "[cluster]\nname = \"c\"\nkind = \"proxmox\"\nendpoint = {endpoint}\ncredential = {{ path = \"v/i/f\" }}\n"
        )
    };
    let cases = [
        (
            "\"https://c.example.com\"",
            ClusterEndpoint::Endpoint(EndpointDecl::Url(
                HttpUrl::try_from("https://c.example.com".to_owned()).unwrap(),
            )),
        ),
        (
            "{ workload = \"w\" }",
            ClusterEndpoint::Endpoint(EndpointDecl::Workload(WorkloadEndpoint {
                workload: "w".to_owned(),
            })),
        ),
        (
            "{ system = \"s\" }",
            ClusterEndpoint::Endpoint(EndpointDecl::System(SystemEndpoint {
                system: "s".to_owned(),
            })),
        ),
        (
            "{ members = true }",
            ClusterEndpoint::Members(ClusterMembers {
                members: AllMembers,
            }),
        ),
    ];
    for (endpoint, expected) in cases {
        let root = try_tree(&[("c/cluster.toml", &cluster(endpoint))]).unwrap();
        let loaded = load(root.path());
        assert!(loaded.report.is_clean(), "{:#?}", loaded.report.problems);
        let Some(Document::Cluster(file)) = loaded.fleet.items().next().map(|i| &i.document) else {
            panic!("cluster did not load");
        };
        assert_eq!(file.cluster.endpoint, expected);
    }
    for bad in [
        "{ host = \"x\" }",
        "{ members = false }",
        "\"gitea\"",
        "\"ftp://c\"",
    ] {
        let root = try_tree(&[("c/cluster.toml", &cluster(bad))]).unwrap();
        single(&load(root.path()).report, ProblemKind::Shape);
    }
}

#[test]
fn container_networks_replace_docker_networks() {
    let system = |table: &str| {
        format!(
            "[system]\nname = \"host-a\"\nkind = \"workstation\"\n\n[[{table}]]\nname = \"shared\"\ndriver = \"bridge\"\n"
        )
    };
    let root = try_tree(&[("host-a/system.toml", &system("container_network"))]).unwrap();
    let loaded = load(root.path());
    assert!(loaded.report.is_clean(), "{:#?}", loaded.report.problems);
    let root = try_tree(&[("host-a/system.toml", &system("docker_network"))]).unwrap();
    single(&load(root.path()).report, ProblemKind::Shape);
}

#[test]
fn tailnet_is_added_to_every_route_list_unless_turned_off() {
    let workload = |name: &str, extra: &str| {
        (
            format!("host-a/workloads/{name}.toml"),
            format!("[workload]\nname = \"{name}\"\nkind = \"docker\"\n{extra}"),
        )
    };
    let files = [
        workload("defaulted", ""),
        workload("declared", "routes = [\"wan\"]\n"),
        workload("off", "routes = [\"wan\"]\ntailnet = false\n"),
    ];
    let mut tree = vec![HOST];
    tree.extend(files.iter().map(|(f, s)| (f.as_str(), s.as_str())));
    let root = try_tree(&tree).unwrap();
    let loaded = load(root.path());
    assert!(loaded.report.is_clean(), "{:#?}", loaded.report.problems);
    let resolved = |file: &str| {
        loaded
            .fleet
            .items()
            .find(|i| i.file == Path::new(file))
            .and_then(|i| {
                if let Document::System(f) = &i.document {
                    Some(f.system.resolved_routes())
                } else if let Document::Workload(f) = &i.document {
                    Some(f.workload.resolved_routes())
                } else {
                    None
                }
            })
    };
    let routes = |names: &[&str]| {
        Some(
            names
                .iter()
                .map(|n| RouteDecl::FleetNetwork((*n).to_owned()))
                .collect::<Vec<_>>(),
        )
    };
    assert_eq!(resolved("host-a/system.toml"), routes(&["lan", "tailnet"]));
    assert_eq!(
        resolved("host-a/workloads/defaulted.toml"),
        routes(&["lan", "tailnet"])
    );
    assert_eq!(
        resolved("host-a/workloads/declared.toml"),
        routes(&["wan", "tailnet"])
    );
    assert_eq!(resolved("host-a/workloads/off.toml"), routes(&["wan"]));
}

#[test]
fn an_address_pinned_on_a_route_and_an_attach_fails() {
    let workload = |attach_ip: &str| {
        format!(
            "[workload]\nname = \"w\"\nkind = \"docker\"\nroutes = [{{ network = \"lan\", ipv4 = \"10.0.0.5\" }}]\n\n[[attach]]\nnetwork = \"lan\"\n{attach_ip}"
        )
    };
    let clean = try_tree(&[HOST, ("host-a/workloads/w.toml", &workload(""))]).unwrap();
    let report = load(clean.path()).report;
    assert!(report.is_clean(), "{:#?}", report.problems);
    let twice = try_tree(&[
        HOST,
        (
            "host-a/workloads/w.toml",
            &workload("ipv4 = \"10.0.0.5\"\n"),
        ),
    ])
    .unwrap();
    let problem = single(&load(twice.path()).report, ProblemKind::Conflict);
    assert!(problem.message.contains("10.0.0.5"), "{}", problem.message);
}

fn placement(extra: &str) -> std::io::Result<tempfile::TempDir> {
    try_tree(&[
        HOST,
        (
            "host-a/workloads/plex.toml",
            &format!("[workload]\nplugin = \"plex\"\nkind = \"docker\"\n{extra}"),
        ),
    ])
}

#[test]
fn a_plugin_workload_is_a_placement_without_kind_image_or_paths() {
    let root = placement("\n[appdata]\n\n[[mount]]\ndataset = \"tv\"\n").unwrap();
    let report = load(root.path()).report;
    assert!(report.is_clean(), "{:#?}", report.problems);
}

#[test]
fn image_beside_plugin_fails_but_an_override_with_a_reason_passes() {
    let beside = placement("image = \"example/plex:1\"\n").unwrap();
    let problem = single(&load(beside.path()).report, ProblemKind::Conflict);
    assert!(
        problem.message.contains("[override]"),
        "{}",
        problem.message
    );
    let overridden = placement(
        "\n[override]\nimage = \"example/plex:1\"\nreason = \"pinned for a codec bug\"\n",
    )
    .unwrap();
    let report = load(overridden.path()).report;
    assert!(report.is_clean(), "{:#?}", report.problems);
    let no_reason = placement("\n[override]\nimage = \"example/plex:1\"\n").unwrap();
    let problem = single(&load(no_reason.path()).report, ProblemKind::Shape);
    assert!(problem.message.contains("reason"), "{}", problem.message);
}

#[test]
fn mount_slots_bind_a_dataset_name_or_a_table() {
    let root = placement(
        "\n[mounts]\nmedia = \"data/media\"\ntv = { dataset = \"data/media/tv\", access = \"ro\", export = \"media-smb\" }\n",
    )
    .unwrap();
    let loaded = load(root.path());
    assert!(loaded.report.is_clean(), "{:#?}", loaded.report.problems);
    let Some(Document::Workload(file)) = loaded
        .fleet
        .items()
        .find(|i| i.file.ends_with("plex.toml"))
        .map(|i| &i.document)
    else {
        panic!("placement did not load");
    };
    assert_eq!(
        file.body.mounts.get("media"),
        Some(&MountBinding::Dataset("data/media".to_owned()))
    );
    assert!(matches!(
        file.body.mounts.get("tv"),
        Some(MountBinding::Bound(SlotBinding {
            access: Some(_),
            ..
        }))
    ));
    let bad = placement("\n[mounts]\ntv = { dataset = \"tv\", at = \"/tv\" }\n").unwrap();
    single(&load(bad.path()).report, ProblemKind::Shape);
}

struct FixtureSchemas;

impl SchemaProvider for FixtureSchemas {
    fn schema(&self, plugin: &str) -> Option<PluginSettingsSchema> {
        let source =
            std::fs::read_to_string(fixture("schemas").join(format!("{plugin}.toml"))).ok()?;
        toml::from_str(&source).ok()
    }
}

fn plex_problems(extra: &str) -> std::io::Result<Vec<(ProblemKind, String)>> {
    let root = placement(extra)?;
    Ok(load_with(root.path(), &FixtureSchemas)
        .report
        .problems
        .into_iter()
        .map(|p| (p.kind, p.message))
        .collect())
}

const CLAIM: &str = "\n[secrets]\nclaim_token = { path = \"v/plex/claim\" }\n";

#[test]
fn the_fixture_schema_loads() {
    assert!(FixtureSchemas.schema("plex").is_some());
}

#[test]
fn a_placement_that_meets_its_schema_is_clean() {
    let problems = plex_problems(&format!(
        "\n[plugin.config]\nserver_name = \"den\"\n{CLAIM}"
    ))
    .unwrap();
    assert!(problems.is_empty(), "{problems:#?}");
}

#[test]
fn missing_required_settings_and_ungeneratable_slots_fail() {
    let problems = plex_problems("").unwrap();
    assert_eq!(
        problems,
        [
            (
                ProblemKind::Settings,
                "required setting `server_name` is missing".to_owned()
            ),
            (
                ProblemKind::Settings,
                "required secret slot `claim_token` is not bound and cannot be generated"
                    .to_owned()
            ),
        ]
    );
}

#[test]
fn unknown_keys_and_restated_defaults_are_reported() {
    let problems = plex_problems(&format!(
        "\n[override]\nport = 32400\nreason = \"r\"\n\n[appdata]\nat = \"/config\"\n\n[plugin.config]\nserver_name = \"den\"\ntranscode = \"auto\"\ncolour = \"red\"\n{CLAIM}stray = {{ path = \"v/plex/stray\" }}\n"
    )).unwrap();
    let mut kinds = problems
        .iter()
        .map(|(k, m)| (*k, m.as_str()))
        .collect::<Vec<_>>();
    kinds.sort_unstable_by_key(|(_, m)| *m);
    assert_eq!(
        kinds,
        [
            (
                ProblemKind::RedundantDefault,
                "`appdata.at` restates the plugin's default"
            ),
            (
                ProblemKind::RedundantDefault,
                "`override.port` restates the plugin's default"
            ),
            (
                ProblemKind::Settings,
                "secret slot `stray` is not in the plugin's schema"
            ),
            (
                ProblemKind::Settings,
                "setting `colour` is not in the plugin's schema"
            ),
            (
                ProblemKind::RedundantDefault,
                "setting `transcode` restates the plugin's default"
            ),
        ]
    );
}

fn workload_problems(file: &str, source: &str) -> std::io::Result<Vec<LintProblem>> {
    let root = try_tree(&[HOST, (file, source)])?;
    Ok(load(root.path()).report.problems)
}

#[test]
fn a_workload_name_defaults_to_its_plugin() {
    let root = try_tree(&[
        HOST,
        (
            "host-a/workloads/plex.toml",
            "[workload]\nplugin = \"plex\"\nkind = \"docker\"\n",
        ),
    ])
    .unwrap();
    let loaded = load(root.path());
    assert!(
        loaded.report.problems.is_empty(),
        "{:#?}",
        loaded.report.problems
    );
    let Some(Document::Workload(file)) = loaded
        .fleet
        .items()
        .find(|i| i.file.ends_with("plex.toml"))
        .map(|i| &i.document)
    else {
        panic!("workload did not load");
    };
    assert_eq!(
        file.workload
            .resolved_name()
            .map(fleet_config::common::Slug::as_str),
        Some("plex")
    );
}

#[test]
fn a_workload_needs_a_name_or_a_plugin() {
    let problems =
        workload_problems("host-a/workloads/x.toml", "[workload]\nkind = \"docker\"\n").unwrap();
    assert_eq!(problems.len(), 1, "{problems:#?}");
    assert!(
        problems[0].message.contains("`name` or a `plugin`"),
        "{}",
        problems[0].message
    );
}

#[test]
fn a_workload_file_stem_must_match_its_resolved_name() {
    let problems = workload_problems(
        "host-a/workloads/media.toml",
        "[workload]\nplugin = \"plex\"\nkind = \"docker\"\n",
    )
    .unwrap();
    assert_eq!(problems.len(), 1, "{problems:#?}");
    assert_eq!(problems[0].kind, ProblemKind::NameMismatch);
}

#[test]
fn a_name_that_repeats_the_plugin_warns() {
    let problems = workload_problems(
        "host-a/workloads/plex.toml",
        "[workload]\nname = \"plex\"\nplugin = \"plex\"\nkind = \"docker\"\n",
    )
    .unwrap();
    assert_eq!(problems.len(), 1, "{problems:#?}");
    assert_eq!(problems[0].kind, ProblemKind::RedundantDefault);
    assert_eq!(problems[0].severity, LintSeverity::Warning);
}

#[test]
fn every_workload_declares_a_kind_slug() {
    let missing =
        workload_problems("host-a/workloads/x.toml", "[workload]\nname = \"x\"\n").unwrap();
    assert_eq!(missing.len(), 1, "{missing:#?}");
    assert!(
        missing[0].message.contains("kind"),
        "{}",
        missing[0].message
    );
    let bad = workload_problems(
        "host-a/workloads/x.toml",
        "[workload]\nname = \"x\"\nkind = \"Docker\"\n",
    )
    .unwrap();
    assert_eq!(bad[0].kind, ProblemKind::Shape);
    for kind in ["docker", "podman", "apple-container"] {
        let problems = workload_problems(
            "host-a/workloads/x.toml",
            &format!("[workload]\nname = \"x\"\nkind = \"{kind}\"\n"),
        )
        .unwrap();
        assert!(problems.is_empty(), "{problems:#?}");
    }
}

struct FixtureRuntimes;

impl RuntimeProviders for FixtureRuntimes {
    fn provided_by(&self, plugin: &str) -> Vec<RuntimeId> {
        let ids: &[&str] = match plugin {
            "docker" => &["docker"],
            "proxmox" => &["lxc", "vm"],
            _ => &[],
        };
        ids.iter()
            .filter_map(|id| RuntimeId::try_from((*id).to_owned()).ok())
            .collect()
    }
}

#[test]
fn runtime_providers_report_the_runtimes_a_plugin_registers() {
    let ids = FixtureRuntimes.provided_by("proxmox");
    assert_eq!(
        ids.iter().map(RuntimeId::as_str).collect::<Vec<_>>(),
        ["lxc", "vm"]
    );
    assert!(FixtureRuntimes.provided_by("walrus").is_empty());
}

#[test]
fn a_kind_the_plugin_does_not_support_fails() {
    let root = try_tree(&[
        HOST,
        ("host-a/workloads/plex.toml", "[workload]\nplugin = \"plex\"\nkind = \"vm\"\n\n[plugin.config]\nserver_name = \"den\"\n\n[secrets]\nclaim_token = { path = \"v/plex/claim\" }\n"),
    ])
    .unwrap();
    let problem = single(
        &load_with(root.path(), &FixtureSchemas).report,
        ProblemKind::Settings,
    );
    assert!(problem.message.contains("kind `vm`"), "{}", problem.message);
}

#[test]
fn a_nested_system_needs_no_runtime_and_rejects_one() {
    let guest = |extra: &str| {
        format!("[system]\nname = \"guest\"\nkind = \"vm\"\nruntimes = [\"docker\"]\n{extra}")
    };
    let root = try_tree(&[HOST, ("host-a/workloads/guest/system.toml", &guest(""))]).unwrap();
    let loaded = load(root.path());
    assert!(
        loaded.report.problems.is_empty(),
        "{:#?}",
        loaded.report.problems
    );
    let root = try_tree(&[
        HOST,
        (
            "host-a/workloads/guest/system.toml",
            &guest("runtime = \"vm\"\n"),
        ),
    ])
    .unwrap();
    single(&load(root.path()).report, ProblemKind::Shape);
}

#[test]
fn an_override_may_pin_a_port_with_a_reason() {
    let root = placement("\n[override]\nport = 7879\nreason = \"second instance beside radarr\"\n")
        .unwrap();
    let loaded = load(root.path());
    assert!(
        loaded.report.problems.is_empty(),
        "{:#?}",
        loaded.report.problems
    );
    let Some(Document::Workload(file)) = loaded.fleet.items().last().map(|i| &i.document) else {
        panic!("placement did not load");
    };
    assert_eq!(
        file.body.manifest_override.as_ref().and_then(|o| o.port),
        Some(7879)
    );
}

#[test]
fn a_mount_slot_may_mount_locally() {
    let root =
        placement("\n[mounts]\nmedia = { dataset = \"data/media\", local = true }\n").unwrap();
    let loaded = load(root.path());
    assert!(
        loaded.report.problems.is_empty(),
        "{:#?}",
        loaded.report.problems
    );
    let Some(Document::Workload(file)) = loaded.fleet.items().last().map(|i| &i.document) else {
        panic!("placement did not load");
    };
    assert!(matches!(
        file.body.mounts.get("media"),
        Some(MountBinding::Bound(SlotBinding {
            local: Some(true),
            ..
        }))
    ));
}

#[test]
fn a_runner_cache_may_be_a_host_volume() {
    let root = placement(
        "\n[[ci.runner]]\nname = \"r\"\nforge = \"gitea\"\ncache = { volume = \"ci-cache\", budget = \"160G\" }\n",
    )
    .unwrap();
    let loaded = load(root.path());
    assert!(
        loaded.report.problems.is_empty(),
        "{:#?}",
        loaded.report.problems
    );
    let Some(Document::Workload(file)) = loaded.fleet.items().last().map(|i| &i.document) else {
        panic!("placement did not load");
    };
    let cache = file
        .body
        .ci
        .as_ref()
        .and_then(|ci| ci.runner[0].cache.as_ref());
    assert!(
        matches!(
            cache,
            Some(RunnerCache::Volume(VolumeCache {
                budget: Some(_),
                ..
            }))
        ),
        "{cache:?}"
    );
}

#[test]
fn secret_ref_paths_are_never_scanned_as_secrets() {
    let root = try_tree(&[(
        "networks.toml",
        "[[network]]\nname = \"vpn\"\ncredential = { source = \"onepassword\", path = \"orca/ierb3dcv76h7akysgckwmniqwi/credential\" }\n",
    )])
    .unwrap();
    let report = load(root.path()).report;
    assert!(report.is_clean(), "{:#?}", report.problems);
}

#[cfg(unix)]
#[test]
fn symlinks_are_reported_and_never_followed() {
    let outside = try_tree(&[("secret.toml", "[fleet]\n")]).unwrap();
    let root = try_tree(&[HOST]).unwrap();
    std::os::unix::fs::symlink(
        outside.path().join("secret.toml"),
        root.path().join("fleet.toml"),
    )
    .unwrap();
    std::os::unix::fs::symlink(root.path(), root.path().join("host-a/plugins")).unwrap();
    let report = load(root.path()).report;
    let files = problems_of(&report, ProblemKind::Symlink)
        .into_iter()
        .map(|p| p.file)
        .collect::<Vec<_>>();
    assert_eq!(files, ["fleet.toml", "host-a/plugins"]);
    assert_eq!(report.problems.len(), 2, "{:#?}", report.problems);
    assert_eq!(report.files, 1);
}

#[test]
fn only_git_is_skipped_among_dot_entries() {
    let root = try_tree(&[
        (".git/config.toml", "x"),
        (".hidden.toml", "x"),
        (".hidden-folder/inner.toml", "x"),
    ])
    .unwrap();
    let files = problems_of(&load(root.path()).report, ProblemKind::Unclaimed)
        .into_iter()
        .map(|p| p.file)
        .collect::<Vec<_>>();
    assert_eq!(files, [".hidden-folder/inner.toml", ".hidden.toml"]);
}

#[test]
fn syntax_errors_report_line_and_column() {
    let root = try_tree(&[("networks.toml", "[[network]]\nname = \"lan\"\nvlan = = 1\n")]).unwrap();
    let problem = single(&load(root.path()).report, ProblemKind::Syntax);
    assert_eq!((problem.line, problem.column), (3, 8));
}

#[test]
fn columns_count_characters_not_bytes() {
    let root = try_tree(&[(
        "networks.toml",
        "[[network]]\nname = \"lan\"\ndescription = \"caf\u{e9}\" x\n",
    )])
    .unwrap();
    let problem = single(&load(root.path()).report, ProblemKind::Syntax);
    assert_eq!((problem.line, problem.column), (3, 22));
}

#[test]
fn crlf_line_endings_count_lines_once() {
    let root = try_tree(&[(
        "networks.toml",
        "[[network]]\r\nname = \"lan\"\r\ncolour = \"red\"\r\n",
    )])
    .unwrap();
    let problem = single(&load(root.path()).report, ProblemKind::Shape);
    assert_eq!((problem.line, problem.column), (3, 1));
}

#[test]
fn split_credentials_parse() {
    let root = try_tree(&[(
        "networks.toml",
        "[[network]]\nname = \"vpn\"\ncredential = { read = { path = \"v/i/read\" }, admin = { path = \"v/i/admin\" } }\n",
    )]).unwrap();
    let loaded = load(root.path());
    assert!(loaded.report.is_clean(), "{:#?}", loaded.report.problems);
    let Some(Document::Networks(networks)) = loaded.fleet.items().next().map(|i| &i.document)
    else {
        panic!("networks.toml did not load");
    };
    assert!(matches!(
        networks.network[0].credential,
        Some(CredentialDecl::Split(_))
    ));
}

#[test]
fn bad_forwards_and_mounts_fail() {
    let root = try_tree(&[
        HOST,
        (
            "host-a/workloads/forwarder.toml",
            "[workload]\nname = \"forwarder\"\nkind = \"docker\"\n\n[[forward]]\nnetwork = \"wan\"\nport = 1\nprotocol = \"icmp\"\nto = { workload = \"forwarder\" }\n",
        ),
        (
            "host-a/workloads/mounter.toml",
            "[workload]\nname = \"mounter\"\nkind = \"docker\"\n\n[[mount]]\ndataset = \"data\"\nprotocol = \"ftp\"\nat = \"/data\"\n",
        ),
    ]).unwrap();
    let problems = problems_of(&load(root.path()).report, ProblemKind::Shape);
    let found = problems
        .iter()
        .map(|p| {
            (
                p.file.as_str(),
                p.message.contains("icmp") || p.message.contains("ftp"),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        found,
        [
            ("host-a/workloads/forwarder.toml", true),
            ("host-a/workloads/mounter.toml", true),
        ]
    );
}

#[test]
fn unknown_keys_in_flattened_files_still_fail() {
    let root = try_tree(&[
        HOST,
        (
            "host-a/workloads/extra.toml",
            "[workload]\nname = \"extra\"\nkind = \"docker\"\n\n[colour]\nshade = \"red\"\n",
        ),
    ])
    .unwrap();
    let problem = single(&load(root.path()).report, ProblemKind::Shape);
    assert!(problem.message.contains("colour"), "{}", problem.message);
}

#[test]
fn problems_render_as_file_line_column_message() {
    let problem = &only_problem("unknown_key", ProblemKind::Shape)[0];
    assert_eq!(
        problem.to_string(),
        format!("networks.toml:3:{}: {}", problem.column, problem.message)
    );
}

#[test]
fn nested_workload_folders_need_a_system_toml() {
    let root = try_tree(&[HOST, ("host-a/workloads/guest/plugins/x.toml", "x")]).unwrap();
    let problem = single(&load(root.path()).report, ProblemKind::Unclaimed);
    assert_eq!(problem.file, "host-a/workloads/guest/plugins/x.toml");
}

#[test]
fn system_and_cluster_in_one_folder_fail() {
    let root = try_tree(&[HOST, ("host-a/cluster.toml", "x")]).unwrap();
    let problem = single(&load(root.path()).report, ProblemKind::Unclaimed);
    assert_eq!(problem.file, "host-a/cluster.toml");
    assert!(problem.message.contains("not both"), "{}", problem.message);
}

#[test]
fn a_non_directory_root_is_reported_relative() {
    let root = try_tree(&[("file.toml", "")]).unwrap();
    let problem = single(
        &load(&root.path().join("file.toml")).report,
        ProblemKind::Io,
    );
    assert_eq!(problem.file, ".");
}

#[test]
fn every_file_kind_has_a_json_schema() {
    for &kind in TreeFileKind::ALL {
        let schema = serde_json::to_value(kind.schema()).unwrap();
        assert_eq!(schema["type"], "object", "{kind:?}");
        assert!(schema["properties"].is_object(), "{kind:?}");
    }
}

#[cfg(unix)]
#[test]
fn a_symlinked_root_is_a_symlink_problem() {
    let real = try_tree(&[HOST]).unwrap();
    let holder = tempfile::tempdir().unwrap();
    let link = holder.path().join("fleet");
    std::os::unix::fs::symlink(real.path(), &link).unwrap();
    let problem = single(&load(&link).report, ProblemKind::Symlink);
    assert_eq!(problem.file, ".");
}

const FLEET: (&str, &str) = (
    "fleet.toml",
    "[fleet]\nname = \"home\"\ndomain = \"example.com\"\n\n[[secrets.source]]\nname = \"vault\"\nplugin = \"vault\"\nvaults = [{ name = \"v\" }]\n\n[release]\nchannel = \"stable\"\n",
);

#[test]
fn secret_refs_name_a_declared_source() {
    let host = |source: &str| {
        format!(
            "[system]\nname = \"host-a\"\nkind = \"workstation\"\n\n[secrets]\nkey = {{ source = \"{source}\", path = \"v/item/field\" }}\n"
        )
    };
    let root = try_tree(&[FLEET, ("host-a/system.toml", &host("vault"))]).unwrap();
    let report = load(root.path()).report;
    assert!(report.problems.is_empty(), "{:#?}", report.problems);
    let root = try_tree(&[FLEET, ("host-a/system.toml", &host("nowhere"))]).unwrap();
    let problem = single(&load(root.path()).report, ProblemKind::Conflict);
    assert!(problem.message.contains("`nowhere`"), "{}", problem.message);
    assert_eq!(problem.line, 6);
}

fn kind_tree(host_extra: &str, workload_kind: &str) -> std::io::Result<tempfile::TempDir> {
    try_tree(&[
        (
            "host-a/system.toml",
            &format!("[system]\nname = \"host-a\"\nkind = \"workstation\"\n{host_extra}"),
        ),
        (
            "host-a/workloads/w.toml",
            &format!("[workload]\nname = \"w\"\n{workload_kind}"),
        ),
    ])
}

const DEFAULT_DOCKER: &str = "\n[system.default_workload]\nkind = \"docker\"\n";

#[test]
fn a_workload_without_kind_inherits_its_parents_default() {
    let root = kind_tree(DEFAULT_DOCKER, "").unwrap();
    let loaded = load(root.path());
    assert!(
        loaded.report.problems.is_empty(),
        "{:#?}",
        loaded.report.problems
    );
}

#[test]
fn a_workload_without_kind_or_parent_default_fails() {
    let root = kind_tree("", "").unwrap();
    let problem = single(&load(root.path()).report, ProblemKind::Shape);
    assert_eq!(
        problem.message,
        "workload w has no kind and host-a declares no default_workload.kind"
    );
}

#[test]
fn a_kind_repeating_the_parents_default_warns() {
    let root = kind_tree(DEFAULT_DOCKER, "kind = \"docker\"\n").unwrap();
    let report = load(root.path()).report;
    let problem = single(&report, ProblemKind::RedundantDefault);
    assert_eq!(problem.severity, LintSeverity::Warning);
    assert!(report.is_clean());
    let root = kind_tree(DEFAULT_DOCKER, "kind = \"podman\"\n").unwrap();
    let loaded = load(root.path());
    assert!(
        loaded.report.problems.is_empty(),
        "{:#?}",
        loaded.report.problems
    );
}

#[test]
fn a_parent_must_host_the_resolved_kind() {
    let host = "runtimes = [\"podman\"]\n\n[system.default_workload]\nkind = \"docker\"\n";
    let root = kind_tree(host, "").unwrap();
    let problem = single(&load(root.path()).report, ProblemKind::Conflict);
    assert_eq!(problem.message, "host-a cannot host kind `docker`");
}

#[test]
fn override_carries_any_manifest_default_with_a_reason() {
    let workload =
        |body: &str| format!("[workload]\nname = \"w\"\nkind = \"docker\"\n\n[override]\n{body}");
    let full = "image = \"i\"\nport = 1\nappdata = \"/a\"\nmounts = { tv = \"/tv\" }\nresources = { memory = \"1G\" }\nreason = \"r\"\n";
    let root = try_tree(&[HOST, ("host-a/workloads/w.toml", &workload(full))]).unwrap();
    let loaded = load(root.path());
    assert!(
        loaded.report.problems.is_empty(),
        "{:#?}",
        loaded.report.problems
    );
    let root = try_tree(&[HOST, ("host-a/workloads/w.toml", &workload("port = 1\n"))]).unwrap();
    single(&load(root.path()).report, ProblemKind::Shape);
}

#[test]
fn a_workload_port_belongs_in_override_or_serves() {
    let root = try_tree(&[
        HOST,
        (
            "host-a/workloads/w.toml",
            "[workload]\nname = \"w\"\nkind = \"docker\"\nport = 80\n",
        ),
    ])
    .unwrap();
    single(&load(root.path()).report, ProblemKind::Shape);
}
