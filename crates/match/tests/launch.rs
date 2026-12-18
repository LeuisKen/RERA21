use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

fn example() -> Value {
    serde_json::from_str(include_str!("../../../examples/platform.json")).unwrap()
}

fn run(args: &[&str], input: &[u8], code: i32) -> Vec<Value> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_rera21-match"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    assert!(output.stderr.is_empty());
    let lines = String::from_utf8(output.stdout).unwrap();
    lines
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn send(request: &Value, code: i32) -> Vec<Value> {
    run(
        &["--launch", "-"],
        &serde_json::to_vec(request).unwrap(),
        code,
    )
}

#[test]
fn file_and_pipe_reach_the_same_probe_without_a_lobby() {
    let file = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/platform.json");
    let events = run(&["--launch", file], &[], 0);
    assert_eq!(events, send(&example(), 0));
    assert_eq!(
        events,
        vec![
            json!({"event":"probe-started","gameId":"demo-001","hostMode":true}),
            json!({"event":"probe-ended","gameId":"demo-001","frames":1024,"checksum":1486768170}),
        ]
    );
}

#[test]
fn player_can_join_without_host_settings_but_online_is_never_simulated() {
    let mut input = example();
    input["mode"] = json!("online");
    input["hostMode"] = json!(false);
    input["gservUrl"] = json!("ws://[::1]:18966/gserv");
    input.as_object_mut().unwrap().remove("gameOpts");
    let check = run(
        &["--launch", "-", "--check"],
        &serde_json::to_vec(&input).unwrap(),
        0,
    );
    assert_eq!(
        check,
        vec![json!({"event":"validated","gameId":"demo-001"})]
    );
    assert_eq!(
        send(&input, 3),
        vec![json!({"event":"error","gameId":"demo-001","code":"session_unavailable"})]
    );
    input["hostMode"] = json!(true);
    assert_eq!(send(&input, 2)[0]["code"], "missing_game_opts");
}

#[test]
fn invalid_input_returns_one_error_without_echoing_sensitive_fields() {
    for (field, value) in [
        ("pass", json!("SENSITIVE")),
        ("schemaVersion", json!(2)),
        ("gameId", json!(" ")),
        ("timestamp", json!(9_007_199_254_740_992u64)),
        ("gameOpts", json!(["map", 4])),
        ("gameOpts", json!({"mapId":"", "seed":10})),
        ("gservUrl", json!("wss://host:bad/")),
        ("gservUrl", json!("ws://host:65536/")),
        ("gservUrl", json!("ws://host:0")),
        ("gservUrl", json!("wss://user:SENSITIVE@host")),
        ("gservUrl", json!("wss://host/path?ticket=SENSITIVE")),
    ] {
        let mut input = example();
        input[field] = value;
        let events = send(&input, 2);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["event"], "error");
        assert!(!events[0].to_string().contains("SENSITIVE"));
    }
}

#[test]
fn no_fallback_for_missing_bad_or_extra_arguments() {
    for args in [vec![], vec!["--launch"], vec!["--launch", "-", "--lobby"]] {
        assert_eq!(run(&args, &[], 2)[0]["code"], "usage");
    }
    assert_eq!(
        run(&["--launch", "missing-request.json"], &[], 2)[0]["code"],
        "input_unreadable"
    );
    assert_eq!(
        run(&["--launch", "-"], b"{", 2)[0]["code"],
        "invalid_request"
    );
}

#[test]
fn profile_discovery_is_a_standalone_command() {
    assert_eq!(
        run(&["--list-profiles"], &[], 0),
        vec![json!({
            "schemaVersion": 2,
            "profiles": [
                {"id":"ra2", "name":"Red Alert 2", "module":"classic-rts", "revision":1},
                {"id":"yuri", "name":"Yuri's Revenge", "module":"classic-rts", "revision":1}
            ]
        })]
    );
    for args in [
        &["--list-profiles", "--check"][..],
        &["--list-profiles", "--launch", "-"],
        &["--launch", "-", "--list-profiles"],
    ] {
        assert_eq!(run(args, &[], 2)[0]["code"], "usage");
    }
}

fn profiled(id: &str) -> Value {
    let mut request = example();
    request["schemaVersion"] = json!(2);
    request["profileId"] = json!(id);
    request
}

#[test]
fn v2_identifies_the_selected_profile_on_every_successful_event() {
    for id in ["ra2", "yuri"] {
        let mut request = profiled(id);
        assert_eq!(
            send(&request, 0),
            vec![
                json!({"event":"probe-started", "gameId":"demo-001", "hostMode":true,
                    "profileId":id, "profileRevision":1}),
                json!({"event":"probe-ended", "gameId":"demo-001", "frames":1024,
                    "checksum":1486768170, "profileId":id, "profileRevision":1})
            ]
        );
        request["hostMode"] = json!(false);
        request["mode"] = json!("online");
        request.as_object_mut().unwrap().remove("gameOpts");
        assert_eq!(
            run(
                &["--launch", "-", "--check"],
                &serde_json::to_vec(&request).unwrap(),
                0
            ),
            vec![json!({"event":"validated", "gameId":"demo-001",
                "profileId":id, "profileRevision":1})]
        );
        assert_eq!(send(&request, 3)[0]["code"], "session_unavailable");
        request["hostMode"] = json!(true);
        assert_eq!(send(&request, 2)[0]["code"], "missing_game_opts");
    }
}

#[test]
fn profile_selection_is_explicit_and_strictly_versioned() {
    let mut legacy = example();
    legacy["profileId"] = json!("ra2");
    assert_eq!(send(&legacy, 2)[0]["code"], "invalid_request");
    let mut absent = example();
    absent["schemaVersion"] = json!(2);
    assert_eq!(send(&absent, 2)[0]["code"], "missing_profile");
    absent["schemaVersion"] = json!(99);
    assert_eq!(send(&absent, 2)[0]["code"], "unsupported_version");
    for id in ["", "Yuri", "ra2 ", "unknown-SENSITIVE"] {
        let events = send(&profiled(id), 2);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["code"], "unknown_profile");
        assert!(!events[0].to_string().contains("SENSITIVE"));
    }
    for id in [Value::Null, json!(4), json!(false), json!([]), json!({})] {
        let mut request = profiled("ra2");
        request["profileId"] = id;
        assert_eq!(send(&request, 2)[0]["code"], "invalid_request");
    }
    let mut injected = profiled("ra2");
    injected["profileRevision"] = json!(1);
    assert_eq!(send(&injected, 2)[0]["code"], "invalid_request");
    let mut nested = profiled("ra2");
    nested["gameOpts"]["profileId"] = json!("yuri");
    assert_eq!(send(&nested, 2)[0]["code"], "invalid_request");

    // A decoded JSON object cannot retain duplicate keys. Send the original bytes.
    let duplicate = profiled("ra2")
        .to_string()
        .replacen('{', r#"{"profileId":"yuri","#, 1);
    assert_eq!(
        run(&["--launch", "-"], duplicate.as_bytes(), 2)[0]["code"],
        "invalid_request"
    );
    for mut input in [example(), profiled("yuri")] {
        input["gameOpts"] = json!({"mapId":"alpha","seed":1});
        let raw = input
            .to_string()
            .replace(r#""seed":1"#, r#""seed":1,"seed":2"#);
        assert_eq!(
            run(&["--launch", "-"], raw.as_bytes(), 2)[0]["code"],
            "invalid_request"
        );
    }
}
