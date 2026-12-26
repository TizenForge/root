use crate::scripts::{rootd_script, rootinject_script, rootinject_unit, tizenforge_hook};
use crate::test_support::{FAKE_ROOTD_PID, FakeTransport, fast_config};
use crate::{
    DEFAULT_BASE, DEFAULT_HOOK_NAME, DEFAULT_PAYLOAD_DIR, MAX_SHELL_COMMAND, PayloadFile,
    PushOutcome, ROOT_SERVICE_SOCKET, ROOT_SERVICE_STATUS, Scripts,
};

#[test]
fn push_pull_stat_and_list_round_trip_over_the_fake_appcmd_shell() {
    let fake = FakeTransport::new();
    let client = fake.with_config(fast_config());
    let data: Vec<u8> = (0..10_000u32).map(|value| (value * 7) as u8).collect();
    let written = client.push(&data, "/tmp/data.bin", Some(0o755)).unwrap();
    assert_eq!(written, data.len() as u64);
    assert_eq!(fake.files().get("/tmp/data.bin").unwrap(), &data);

    let calls = fake.calls();
    let chunk_calls: Vec<&String> = calls
        .iter()
        .filter(|call| call.starts_with("printf '%s' ") && call.contains(" | base64 -d > "))
        .collect();
    assert_eq!(chunk_calls.len(), 4);
    for call in &calls {
        assert!(call.len() <= MAX_SHELL_COMMAND, "command too long: {call}");
    }
    assert!(
        calls
            .iter()
            .any(|call| call.starts_with("chmod 755 '/tmp/data.bin'"))
    );

    let pulled = client.pull("/tmp/data.bin", Some(4096)).unwrap();
    assert_eq!(pulled, data);
    assert!(client.exists("/tmp/data.bin").unwrap());
    assert!(!client.exists("/tmp/missing").unwrap());
    let stat = client.stat("/tmp/data.bin").unwrap().unwrap();
    assert_eq!(stat.size, data.len() as u64);
    assert_eq!(stat.mode, Some(0o755));
    assert!(client.stat("/tmp/missing").unwrap().is_none());
    assert_eq!(client.list("/tmp").unwrap(), vec!["data.bin".to_string()]);

    let host = b"host".to_vec();
    assert_eq!(
        client.push_if_changed(&host, "/tmp/host", None).unwrap(),
        PushOutcome::Written(4)
    );
    assert_eq!(
        client.push_if_changed(&host, "/tmp/host", None).unwrap(),
        PushOutcome::Unchanged
    );
    let changed = b"host2".to_vec();
    assert_eq!(
        client.push_if_changed(&changed, "/tmp/host", None).unwrap(),
        PushOutcome::Written(5)
    );

    let empty = client.push(&[], "/tmp/empty", Some(0o644)).unwrap();
    assert_eq!(empty, 0);
    assert_eq!(fake.files().get("/tmp/empty").unwrap(), &Vec::<u8>::new());
}

#[test]
fn job_frames_output_and_rc_through_the_fake_rootd() {
    let fake = FakeTransport::new();
    let client = fake.with_config(fast_config());
    let result = client.job("echo killed").unwrap();
    assert_eq!(result.output, "killed\n");
    assert_eq!(result.code, 0);
    let scripts = fake.job_scripts();
    assert_eq!(scripts.len(), 1);
    assert!(scripts[0].ends_with("#END\n"));
    assert!(scripts[0].contains("echo \"__done_"));
    assert!(
        fake.calls()
            .iter()
            .any(|call| call.starts_with("mv -f '/tmp/root.cmd.new' '/tmp/root.cmd'"))
    );
}

#[test]
fn probe_and_status_read_the_chain_state() {
    let fake = FakeTransport::new();
    let client = fake.with_config(fast_config());
    let probe = client.probe().unwrap();
    assert!(probe.identity.contains("uid=5001(owner)"));
    assert_eq!(probe.smack, "System");
    assert_eq!(probe.uptime, Some(1234));

    {
        let mut state = fake.state.borrow_mut();
        state.rootd_running = true;
        state.unit_active = true;
        state.files.insert(
            format!("{DEFAULT_BASE}/hooks/{DEFAULT_HOOK_NAME}"),
            b"hook".to_vec(),
        );
        state.files.insert(
            format!("{DEFAULT_BASE}/rootd.beat"),
            b"1700000000\n".to_vec(),
        );
        state.files.insert(
            ROOT_SERVICE_STATUS.to_string(),
            b"version 1\nuid 0\npid 5151\nstarted 100\nheartbeat 105\n".to_vec(),
        );
        state.sockets.insert(ROOT_SERVICE_SOCKET.to_string());
    }
    let status = client.status().unwrap();
    assert!(status.identity.contains("uid=5001"));
    assert_eq!(status.rootd_pid, Some(FAKE_ROOTD_PID));
    assert_eq!(status.unit_state, "active");
    assert_eq!(status.hooks, vec![DEFAULT_HOOK_NAME.to_string()]);
    assert_eq!(status.rootd_heartbeat, Some(1_700_000_000));
    let service = status.root_service.unwrap();
    assert!(service.socket);
    assert_eq!(service.pid, Some(5151));
    assert_eq!(service.heartbeat, Some(105));
}

#[test]
fn install_and_teardown_the_root_chain_over_the_fake_transport() {
    let fake = FakeTransport::new();
    let config = fast_config();
    let client = fake.with_config(config.clone());
    let payload = vec![
        PayloadFile::new("tfhost", b"host".to_vec()),
        PayloadFile::new("libtizenforge_root_service.so", b"lib".to_vec()).with_mode(0o644),
    ];
    let report = client.install_root_chain(&payload).unwrap();
    assert_eq!(report.rootd_pid, FAKE_ROOTD_PID);
    assert_eq!(report.unit_state, "active");
    assert_eq!(report.hooks, vec![DEFAULT_HOOK_NAME.to_string()]);
    assert_eq!(report.payload_written, 7);
    assert_eq!(report.payload_unchanged, 0);
    assert_eq!(report.service_ready, Some(true));
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);

    let scripts = Scripts::from_config(&config);
    let files = fake.files();
    assert_eq!(
        files.get(&config.rootd_path()).unwrap(),
        rootd_script(&config.base).as_bytes()
    );
    assert_eq!(
        files.get(&config.rootinject_path()).unwrap(),
        rootinject_script(&config.base).as_bytes()
    );
    assert_eq!(
        files.get(&config.unit_path()).unwrap(),
        rootinject_unit(&config.base).as_bytes()
    );
    assert_eq!(
        files.get(&config.hook_path()).unwrap(),
        tizenforge_hook(&config.base, &config.payload_dir).as_bytes()
    );
    assert_eq!(
        files
            .get(&format!("{}/tfhost", config.payload_dir))
            .unwrap(),
        b"host"
    );
    assert_eq!(
        files
            .get(&format!(
                "{}/libtizenforge_root_service.so",
                config.payload_dir
            ))
            .unwrap(),
        b"lib"
    );
    assert_eq!(
        fake.state
            .borrow()
            .links
            .get(&config.unit_link_path())
            .map(String::as_str),
        Some("../rootinject.service")
    );
    let calls = fake.calls();
    assert!(
        calls
            .iter()
            .any(|call| call.starts_with("ln -sf '../rootinject.service'"))
    );
    assert!(
        calls
            .iter()
            .any(|call| call == "systemctl --user start rootinject.service")
    );
    assert!(
        calls
            .iter()
            .any(|call| call.starts_with("chmod 644 '") && call.contains("rootinject.service"))
    );
    assert!(scripts.hook.contains("tizenforge-reconcile.expected"));
    assert!(files.contains_key(&format!("{}/rootinject.sh", config.base)));
    assert_eq!(
        scripts.rootd_sh.as_bytes(),
        files.get(&config.rootd_path()).unwrap().as_slice()
    );

    let second = client.install_root_chain(&payload).unwrap();
    assert_eq!(second.payload_written, 0);
    assert_eq!(second.payload_unchanged, 2);
    assert_eq!(second.rootd_pid, FAKE_ROOTD_PID);
    assert_eq!(second.service_ready, Some(true));

    let unrelated = format!("{}/hooks/40-vetro.sh", config.base);
    fake.state
        .borrow_mut()
        .files
        .insert(unrelated.clone(), b"vetro".to_vec());
    let teardown = client.teardown().unwrap();
    assert_eq!(teardown.rootd_pid, Some(FAKE_ROOTD_PID));
    assert!(teardown.warnings.is_empty(), "{:?}", teardown.warnings);
    let files = fake.files();
    assert!(!files.contains_key(&config.hook_path()));
    assert!(!files.contains_key(&config.unit_path()));
    assert!(!files.contains_key(&config.rootd_path()));
    assert!(!files.contains_key(&config.rootinject_path()));
    assert!(!files.contains_key(&format!("{}/tfhost", config.payload_dir)));
    assert!(!files.contains_key(ROOT_SERVICE_STATUS));
    assert!(
        files.contains_key(&unrelated),
        "an unrelated hook was removed"
    );
    assert!(!fake.state.borrow().rootd_running);
    let teardown_jobs: Vec<String> = fake
        .job_scripts()
        .into_iter()
        .filter(|script| script.contains("echo tidied"))
        .collect();
    assert_eq!(teardown_jobs.len(), 1);
    assert!(teardown_jobs[0].contains("umount"));
    assert!(teardown_jobs[0].contains(&format!("kill -9 {FAKE_ROOTD_PID}")));
    assert!(!teardown_jobs[0].contains("40-vetro"));
    assert!(
        fake.calls()
            .iter()
            .any(|call| call.starts_with("systemctl --user disable --now rootinject.service"))
    );
}

#[test]
fn a_root_owned_script_is_replaced_through_a_root_job() {
    let fake = FakeTransport::new();
    fake.set_rootd_running(true);
    let config = fast_config();
    fake.mark_root_owned(&config.rootd_path());
    fake.state
        .borrow_mut()
        .files
        .insert(config.rootd_path(), b"old".to_vec());
    let client = fake.with_config(config.clone());
    let payload = vec![
        PayloadFile::new("tfhost", b"host".to_vec()),
        PayloadFile::new("libtizenforge_root_service.so", b"lib".to_vec()),
    ];
    let report = client.install_root_chain(&payload).unwrap();
    assert_eq!(report.rootd_pid, FAKE_ROOTD_PID);
    assert_eq!(report.service_ready, Some(true));
    let jobs = fake.job_scripts();
    assert!(
        jobs.iter()
            .any(|script| script.contains("echo swapped") && script.contains("mv -f")),
        "{jobs:?}"
    );
    let files = fake.files();
    assert_eq!(
        files.get(&config.rootd_path()).unwrap(),
        rootd_script(&config.base).as_bytes()
    );
}

#[test]
fn the_default_paths_match_the_root_service_and_reconcile_constants() {
    assert_eq!(ROOT_SERVICE_SOCKET, "/run/tizenforge-root.sock");
    assert_eq!(
        ROOT_SERVICE_STATUS,
        "/opt/usr/home/owner/share/tizenforge-root.status"
    );
    assert_eq!(
        tizenforge_root_reconcile::EXPECTED_MARKER,
        "/run/tizenforge-reconcile.expected"
    );
    assert_eq!(
        tizenforge_root_reconcile::DONE_MARKER,
        "/run/tizenforge-reconcile.done"
    );
    assert_eq!(DEFAULT_BASE, "/opt/usr/home/owner");
    assert_eq!(DEFAULT_PAYLOAD_DIR, "/opt/usr/home/owner/tizenforge-root");
    let service_source = include_str!("../../tizenforge-root-core/src/service.rs");
    assert!(
        service_source.contains("pub const DEFAULT_SOCKET: &str = \"/run/tizenforge-root.sock\";")
    );
    assert!(service_source.contains(
        "pub const STATUS_PATH: &str = \"/opt/usr/home/owner/share/tizenforge-root.status\";"
    ));
}
