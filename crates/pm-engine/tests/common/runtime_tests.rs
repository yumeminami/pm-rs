//! Exercise real engine, control client and independent venue processes.
use super::*;
use std::os::unix::fs::PermissionsExt;

fn config(s: &Scenario) -> PathBuf {
    let path = s.dir.join("service.json");
    fs::write(&path, json!({"version":1,"socket":"ctl.sock","poll_ms":100,"transport":{"kind":"mock","address":s.addr}}).to_string()).unwrap();
    path
}

fn maintenance_config(
    s: &Scenario,
    clob: &Path,
    a: &balance_rpc::Rpc,
    b: &balance_rpc::Rpc,
) -> PathBuf {
    let path = config(s);
    edit(
        &path,
        json!({"transport":{"kind":"clob","config":clob},"maintenance":{"version":1,"providers":[a.endpoint,b.endpoint],"balances_ms":200,"authorizations_ms":400,"discovery_ms":1000,"receipt_ms":200}}),
    );
    path
}

#[test]
fn maintenance_qualifies_funds_and_permissions_and_survives_key_and_rpc_failures() {
    let (s, proxy, clob) = auth_orders::setup(3);
    let (a, b) = (balance_rpc::Rpc::new(100), balance_rpc::Rpc::new(102));
    let config = maintenance_config(&s, &clob, &a, &b);
    let mut service = start_file(&s, &config);
    let state = wait_for(&s, |v| v["authorizations"]["gate"] == "Checked");
    assert_eq!(state["balances"]["gate"], "Open");
    assert_eq!(state["runtime"]["paused"], true);
    assert_eq!(state["maintenance"]["enabled"], true);
    assert_eq!(state["runtime"]["maintenance"], true);
    assert!(
        !request(
            &s,
            1,
            pm_ctl::Action::ResumeBalances {
                instrument: None,
                approval: "not-latched".into()
            }
        )
        .ok
    );
    identity_tests::remove_key(&s);
    let missing = wait_for(&s, |v| {
        v["authorizations"]["state"]["fault"] == "ChallengeUnavailable"
    });
    assert_eq!(missing["authorizations"]["gate"], "Held");
    identity_tests::write_key(&s, hex::encode([2; 32]).as_bytes());
    wait_for(&s, |v| v["authorizations"]["gate"] == "Checked");
    b.set(json!({"fail_id":1,"fault":"http"}));
    wait_for(&s, |v| v["balances"]["rpc_fault"] == "Http");
    assert!(
        request(
            &s,
            1,
            pm_ctl::Action::Pause {
                reason: "RPC unavailable".into()
            }
        )
        .ok
    );
    b.set(json!({"fail_id":0}));
    wait_for(&s, |v| {
        v["balances"]["rpc_fault"].is_null() && v["authorizations"]["gate"] == "Checked"
    });
    assert!(
        request(
            &s,
            1,
            pm_ctl::Action::Shutdown {
                reason: "maintenance test".into()
            }
        )
        .ok
    );
    assert!(exited(&mut service).success());
    assert_eq!(s.posts(), 0);
    auth_orders::secrets_absent(&s, &proxy);
    edit(&config, json!({"maintenance":null}));
    s.rejects("serve", &[config.to_str().unwrap()]);
}

#[test]
fn slow_background_rpc_does_not_block_operator_pause_or_info() {
    let (s, _proxy, clob) = auth_orders::setup(0);
    let (a, b) = (balance_rpc::Rpc::new(100), balance_rpc::Rpc::new(102));
    b.set(json!({"fail_id":1,"fault":"timeout"}));
    let mut service = start_file(&s, &maintenance_config(&s, &clob, &a, &b));
    let deadline = Instant::now() + Duration::from_secs(4);
    while b.calls().is_empty() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    }
    let started = Instant::now();
    assert_eq!(info(&s)["maintenance"]["active"], "balances");
    assert!(
        request(
            &s,
            1,
            pm_ctl::Action::Pause {
                reason: "slow RPC".into()
            }
        )
        .ok
    );
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "owner waited for RPC"
    );
    assert!(
        request(
            &s,
            1,
            pm_ctl::Action::Shutdown {
                reason: "slow RPC complete".into()
            }
        )
        .ok
    );
    assert!(exited(&mut service).success());
}

#[test]
fn maintenance_read_and_authorization_begin_crashes_require_new_reads() {
    for point in ["after-maintenance-read", "after-authorization-begin"] {
        let (s, _proxy, clob) = auth_orders::setup(0);
        let (a, b) = (balance_rpc::Rpc::new(100), balance_rpc::Rpc::new(102));
        let config = maintenance_config(&s, &clob, &a, &b);
        let mut service = Process(
            s.command("serve", &[config.to_str().unwrap()])
                .env("PM_ENGINE_PAUSE_AT", point)
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let stdout = service.0.stdout.take().unwrap();
        let (sender, receiver) = std::sync::mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if sender.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        let ready: Value =
            serde_json::from_str(&receiver.recv_timeout(Duration::from_secs(10)).unwrap()).unwrap();
        assert_eq!(ready["event"], "ready");
        assert_eq!(
            receiver.recv_timeout(Duration::from_secs(10)).unwrap(),
            format!("CHECKPOINT {point}")
        );
        service.0.kill().unwrap();
        service.0.wait().unwrap();
        let old_reads = a.calls().len();
        let state = s.run("info", &[]);
        assert_eq!(state["authorizations"]["gate"], "Held");
        assert_eq!(a.calls().len(), old_reads);
        let mut service = start_file(&s, &config);
        let checked = wait_for(&s, |v| v["authorizations"]["gate"] == "Checked");
        assert!(a.calls().len() > old_reads);
        assert_eq!(checked["runtime"]["paused"], true);
        assert!(
            request(
                &s,
                2,
                pm_ctl::Action::Shutdown {
                    reason: "maintenance crash test".into()
                }
            )
            .ok
        );
        assert!(exited(&mut service).success());
        assert_eq!(s.posts(), 0);
    }
}
fn start(s: &Scenario) -> Process {
    start_file(s, &config(s))
}
fn start_file(s: &Scenario, config: &Path) -> Process {
    let mut service = Process(
        s.command("serve", &[config.to_str().unwrap()])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    // Keep stdout open after readiness so final shutdown output can drain.
    let stdout = service.0.stdout.take().unwrap();
    let (sender, receiver) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut text = String::new();
        reader.read_line(&mut text).unwrap();
        let _ = sender.send((text, reader.into_inner()));
    });
    let (ready, stdout) = receiver.recv_timeout(Duration::from_secs(10)).unwrap();
    service.0.stdout = Some(stdout);
    let ready: Value = serde_json::from_str(&ready).unwrap();
    assert_eq!(ready["event"], "ready");
    assert_eq!(ready["runtime"]["paused"], true);
    service
}

#[test]
fn authenticated_service_uses_all_signer_modes_and_cancels_without_signing_key() {
    for (kind, role) in [
        (0, pm_venue::WalletSigner::Owner),
        (3, pm_venue::WalletSigner::Owner),
        (3, pm_venue::WalletSigner::SessionKey),
    ] {
        let (s, proxy, clob) = auth_orders::setup_role(kind, role);
        let path = config(&s);
        edit(&path, json!({"transport":{"kind":"clob","config":clob}}));
        let mut service = start_file(&s, &path);
        resume(&s, 1);
        assert!(place(&s, 1, 1).ok);
        identity_tests::remove_key(&s);
        assert!(
            request(
                &s,
                1,
                pm_ctl::Action::Pause {
                    reason: "key removed".into()
                }
            )
            .ok
        );
        assert!(request(&s, 1, pm_ctl::Action::Cancel { id: 1 }).ok);
        let state = info(&s);
        held(&state, "Canceled", 10_000_000, 0, 0);
        assert!(
            request(
                &s,
                1,
                pm_ctl::Action::Shutdown {
                    reason: "authenticated test".into()
                }
            )
            .ok
        );
        assert!(exited(&mut service).success());
        assert_eq!(s.posts(), 1);
        auth_orders::secrets_absent(&s, &proxy);
    }
}

#[test]
fn unsafe_or_live_socket_paths_are_refused_without_removal() {
    let s = Scenario::new(&[], 10_000_000);
    let path = config(&s);
    let socket = s.dir.join("ctl.sock");
    fs::write(&socket, "unrelated file").unwrap();
    s.rejects("serve", &[path.to_str().unwrap()]);
    assert_eq!(fs::read_to_string(&socket).unwrap(), "unrelated file");
    fs::remove_file(&socket).unwrap();
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    s.rejects("serve", &[path.to_str().unwrap()]);
    assert!(socket.exists());
    drop(listener);
    fs::remove_file(&socket).unwrap();
    fs::set_permissions(&s.dir, fs::Permissions::from_mode(0o777)).unwrap();
    s.rejects("serve", &[path.to_str().unwrap()]);
    assert!(!socket.exists());
    fs::set_permissions(&s.dir, fs::Permissions::from_mode(0o700)).unwrap();
    edit(&path, json!({"socket":"journal/ctl.sock"}));
    s.rejects("serve", &[path.to_str().unwrap()]);
    assert!(!s.journal.join("ctl.sock").exists());
    assert_eq!(s.run("info", &[])["orders"], json!([]));
}

#[test]
fn startup_runtime_commit_survives_real_sigkill() {
    for (point, next_session) in [
        ("before-runtime-control-commit", 1),
        ("after-runtime-control-commit", 2),
    ] {
        let s = Scenario::new(&[], 10_000_000);
        let path = config(&s);
        s.kill_at("serve", &[path.to_str().unwrap()], point);
        let mut service = start(&s);
        assert_eq!(info(&s)["runtime"]["session"], next_session);
        assert_eq!(s.posts(), 0);
        assert!(
            request(
                &s,
                next_session,
                pm_ctl::Action::Shutdown {
                    reason: "runtime crash test".into()
                }
            )
            .ok
        );
        assert!(exited(&mut service).success());
    }
}
fn request(s: &Scenario, session: u64, action: pm_ctl::Action) -> pm_ctl::Response {
    pm_ctl::call(
        &s.dir.join("ctl.sock"),
        &pm_ctl::Request {
            version: 1,
            session,
            request_id: "integration-test".into(),
            action,
        },
    )
    .unwrap()
}
fn info(s: &Scenario) -> Value {
    let r = request(s, 0, pm_ctl::Action::Info);
    assert!(r.ok);
    r.data
}
fn resume(s: &Scenario, session: u64) {
    assert!(
        request(
            s,
            session,
            pm_ctl::Action::Resume {
                approval: "review-42".into()
            }
        )
        .ok
    );
}
fn place(s: &Scenario, session: u64, id: u64) -> pm_ctl::Response {
    let input = serde_json::from_slice(&fs::read(s.input(id, "BUY")).unwrap()).unwrap();
    request(s, session, pm_ctl::Action::Place { input })
}
fn wait_for(s: &Scenario, predicate: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let value = info(s);
        if predicate(&value) {
            return value;
        }
        assert!(Instant::now() < deadline, "service wait timed out: {value}");
        thread::sleep(Duration::from_millis(20));
    }
}
fn exited(service: &mut Process) -> std::process::ExitStatus {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = service.0.try_wait().unwrap() {
            return status;
        }
        assert!(Instant::now() < deadline, "service exit deadline");
        thread::sleep(Duration::from_millis(10));
    }
}
#[test]
fn service_control_polling_cancel_and_restart_form_a_real_process_loop() {
    let s = Scenario::new(&[], 10_000_000);
    let mut service = start(&s);
    assert_eq!(
        fs::metadata(s.dir.join("ctl.sock"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert_eq!(info(&s)["service_active"], true);
    assert_eq!(place(&s, 1, 1).code, "runtime-paused");
    s.rejects("info", &[]); // The daemon retains the exclusive journal lock.
    assert_eq!(
        request(
            &s,
            99,
            pm_ctl::Action::Resume {
                approval: "stale".into()
            }
        )
        .code,
        "stale-session"
    );
    // Use the shipped CLI for one state-changing operation.
    let output = Command::new(Path::new(ENGINE).with_file_name("pm-ctl"))
        .args([
            "resume",
            s.dir.join("ctl.sock").to_str().unwrap(),
            "1",
            "cli-resume",
            "review-42",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(place(&s, 1, 1).ok);
    assert_eq!(place(&s, 1, 1).code, "duplicate-intent");
    let live = wait_for(&s, |v| {
        v["orders"][0]["state"] == "Ack"
            && fs::read_to_string(s.dir.join("venue-log"))
                .unwrap()
                .contains("ATTEMPT\tGET\t/data/order/")
    });
    assert_eq!(live["cash_micros"], 10_000_000);
    assert_eq!(live["available_cash_micros"], 7_800_000);
    assert_eq!(s.posts(), 1);
    service.0.kill().unwrap();
    assert!(!service.0.wait().unwrap().success());
    s.rejects("place", &[s.input(2, "BUY").to_str().unwrap()]);
    let mut service = start(&s); // Removes only this account's stale socket.
    assert_eq!(info(&s)["runtime"]["session"], 2);
    assert_eq!(place(&s, 2, 2).code, "runtime-paused");
    assert!(request(&s, 2, pm_ctl::Action::CancelAll).ok);
    let canceled = wait_for(&s, |v| {
        v["runtime"]["cancel_all"] == false && v["orders"][0]["state"] == "Canceled"
    });
    assert_eq!(canceled["available_cash_micros"], 10_000_000);
    assert_eq!(canceled["runtime"]["paused"], true);
    assert_eq!(s.posts(), 1);
    assert!(
        request(
            &s,
            2,
            pm_ctl::Action::Shutdown {
                reason: "test complete".into()
            }
        )
        .ok
    );
    assert!(exited(&mut service).success());
    assert!(!s.dir.join("ctl.sock").exists());
    assert_eq!(s.run("info", &[])["runtime"]["paused"], true);
}
#[test]
fn persistent_cancel_all_survives_sigkill_without_reposting_unknown_orders() {
    let s = Scenario::new(&["--drop-reply", "--get-null"], 10_000_000);
    let mut service = start(&s);
    resume(&s, 1);
    assert!(place(&s, 1, 1).ok);
    assert!(request(&s, 1, pm_ctl::Action::CancelAll).ok);
    assert_eq!(info(&s)["runtime"]["cancel_all"], true);
    assert_eq!(
        request(
            &s,
            1,
            pm_ctl::Action::Resume {
                approval: "review-2".into()
            }
        )
        .code,
        "cancel-all-pending"
    );
    service.0.kill().unwrap();
    service.0.wait().unwrap();
    let mut service = start(&s);
    let state = info(&s);
    assert_eq!(state["runtime"]["cancel_all"], true);
    assert_eq!(state["available_cash_micros"], 7_800_000);
    assert_eq!(s.posts(), 1);
    assert!(
        request(
            &s,
            2,
            pm_ctl::Action::Shutdown {
                reason: "retain unresolved order".into()
            }
        )
        .ok
    );
    assert!(exited(&mut service).success());
}
#[test]
fn stop_cli_exits_service_78_and_clear_never_resumes_it() {
    let s = Scenario::new(&[], 10_000_000);
    let mut service = start(&s);
    resume(&s, 1);
    let ctl = Path::new(ENGINE).with_file_name("pm-ctl");
    let output = Command::new(&ctl)
        .args([
            "stop",
            s.dir.to_str().unwrap(),
            "incident-42",
            "operator stop",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(exited(&mut service).code(), Some(78));
    let before = fs::read(s.journal.join("seg-00000000000000000001.pmj")).unwrap();
    // STOP wins before missing credentials/config and before journal recovery.
    let output = s
        .command(
            "place-clob",
            &["missing-credentials.json", "missing-input.json"],
        )
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(78));
    assert_eq!(
        fs::read(s.journal.join("seg-00000000000000000001.pmj")).unwrap(),
        before
    );
    assert!(!Command::new(&ctl)
        .args([
            "clear-stop",
            s.dir.to_str().unwrap(),
            "old-incident",
            "review-42"
        ])
        .output()
        .unwrap()
        .status
        .success());
    assert!(Command::new(&ctl)
        .args([
            "clear-stop",
            s.dir.to_str().unwrap(),
            "incident-42",
            "review-42"
        ])
        .output()
        .unwrap()
        .status
        .success());
    let mut service = start(&s);
    assert_eq!(place(&s, 2, 1).code, "runtime-paused");
    assert_eq!(s.posts(), 0);
    assert!(
        request(
            &s,
            2,
            pm_ctl::Action::Shutdown {
                reason: "stop test".into()
            }
        )
        .ok
    );
    assert!(exited(&mut service).success());
}
#[test]
fn bounded_slow_and_malformed_clients_cannot_mutate_or_disable_service() {
    use std::io::Write;
    use std::os::unix::net::UnixStream;
    let s = Scenario::new(&[], 10_000_000);
    let mut service = start(&s);
    let path = s.dir.join("ctl.sock");
    let mut peers = Vec::new();
    for _ in 0..pm_ctl::CLIENT_LIMIT {
        let mut socket = UnixStream::connect(&path).unwrap();
        socket.write_all(&[0]).unwrap();
        peers.push(socket);
    }
    thread::sleep(pm_ctl::FRAME_TIMEOUT + Duration::from_millis(300));
    drop(peers);
    for bytes in [u32::MAX.to_be_bytes().to_vec(), b"\0\0\0\x02{}".to_vec()] {
        let mut socket = UnixStream::connect(&path).unwrap();
        socket.write_all(&bytes).unwrap();
    }
    let state = info(&s);
    assert_eq!(state["orders"], json!([]));
    assert_eq!(state["runtime"]["paused"], true);
    assert!(
        request(
            &s,
            1,
            pm_ctl::Action::Shutdown {
                reason: "peer bounds test".into()
            }
        )
        .ok
    );
    assert!(exited(&mut service).success());
}
