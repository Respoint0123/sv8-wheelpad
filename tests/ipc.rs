use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use sv8_wheelpad::fsm::ModeOverride;
use sv8_wheelpad::ipc::IpcServer;
use sv8_wheelpad::ipc_protocol::{
    encode_jsonl, Command, CommandResponse, EventMessage, PROTOCOL_VERSION,
};

static NEXT_SOCKET: AtomicU64 = AtomicU64::new(0);

fn socket_path() -> PathBuf {
    let id = NEXT_SOCKET.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("sv8wp-{}-{id}.sock", std::process::id()))
}

#[test]
fn command_parsing_round_trips_and_rejects_unknown_fields() {
    assert_eq!(
        Command::parse(r#"{"cmd":"ping"}"#).unwrap(),
        Command::Ping {}
    );
    assert_eq!(
        Command::parse(r#"{"cmd":"status"}"#).unwrap(),
        Command::Status {}
    );
    assert_eq!(
        Command::parse(r#"{"cmd":"set_mode","mode":"dial"}"#).unwrap(),
        Command::SetMode {
            mode: ModeOverride::Dial
        }
    );
    assert_eq!(
        Command::parse(
            r#"{"cmd":"set_config","sensitivity":-2,"detent_deg":20.5,"reverse_vertical":true}"#
        )
        .unwrap(),
        Command::SetConfig {
            sensitivity: Some(-2),
            detent_deg: Some(20.5),
            reverse_vertical: Some(true),
        }
    );
    assert_eq!(
        Command::parse(r#"{"cmd":"set_config"}"#).unwrap(),
        Command::SetConfig {
            sensitivity: None,
            detent_deg: None,
            reverse_vertical: None,
        }
    );

    assert!(Command::parse(r#"{"cmd":"status","extra":1}"#).is_err());
    assert!(Command::parse(r#"{"cmd":"ping","extra":1}"#).is_err());
    assert!(Command::parse(r#"{"cmd":"set_mode","mode":"dial","extra":1}"#).is_err());
    assert!(Command::parse(r#"{"cmd":"set_config","bogus":1}"#).is_err());
    assert!(Command::parse(r#"{"cmd":"set_mode","mode":"nonsense"}"#).is_err());
    assert!(Command::parse(r#"{"cmd":"set_mode"}"#).is_err());
    assert!(Command::parse(r#"{"mode":"dial"}"#).is_err());
    assert!(Command::parse(r#"{"cmd":"unknown"}"#).is_err());
    assert!(Command::parse("not json").is_err());
}

#[test]
fn responses_and_events_encode_as_one_json_line() {
    let response = CommandResponse::ok();
    let encoded = encode_jsonl(&response).unwrap();
    assert!(encoded.ends_with('\n'));
    let value: Value = serde_json::from_str(encoded.trim()).unwrap();
    assert_eq!(value, json!({"ok": true}));

    let error = CommandResponse::error("bad command");
    let encoded = encode_jsonl(&error).unwrap();
    let value: Value = serde_json::from_str(encoded.trim()).unwrap();
    assert_eq!(value["ok"], false);
    assert_eq!(value["error"], "bad command");

    let event = EventMessage {
        v: PROTOCOL_VERSION,
        seq: 7,
        ts_ms: 42,
        event: "mode_changed".to_string(),
        mode: "dial".to_string(),
        state: "idle".to_string(),
        theta_deg: 0.0,
        dtheta_deg: 0.0,
        omega_deg_s: 0.0,
        detent: 0,
        r_mm: 0.0,
        quadrant: "N".to_string(),
        mods: vec!["super".to_string(), "alt".to_string()],
        fingers: 0,
    };
    let encoded = encode_jsonl(&event).unwrap();
    let value: Value = serde_json::from_str(encoded.trim()).unwrap();
    assert_eq!(value["event"], "mode_changed");
    assert_eq!(value["v"], json!(PROTOCOL_VERSION));
    assert_eq!(value["mods"], json!(["super", "alt"]));
}

fn write_line(writer: &mut UnixStream, line: &str) {
    writer.write_all(line.as_bytes()).unwrap();
    writer.write_all(b"\n").unwrap();
    writer.flush().unwrap();
}

fn read_json(reader: &mut BufReader<UnixStream>) -> Value {
    let mut line = String::new();
    let count = reader.read_line(&mut line).unwrap();
    assert!(count > 0, "socket closed before a JSON response arrived");
    serde_json::from_str(line.trim()).unwrap()
}

fn wait_for_commands(server: &mut IpcServer, client_id: u64) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        server.read_client(client_id);
        let commands = server.take_commands();
        if !commands.is_empty() {
            return commands.into_iter().map(|command| command.line).collect();
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for an IPC command"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

fn test_response(line: &str) -> CommandResponse {
    match Command::parse(line) {
        Ok(Command::Ping {}) => {
            let mut response = CommandResponse::ok();
            response.data.insert("pong".into(), json!(true));
            response.data.insert("v".into(), json!(PROTOCOL_VERSION));
            response
        }
        Ok(Command::Status {}) => {
            let mut response = CommandResponse::ok();
            response.data.insert("v".into(), json!(PROTOCOL_VERSION));
            response.data.insert("mode".into(), json!("scroll"));
            response.data.insert("state".into(), json!("idle"));
            response
        }
        Ok(Command::SetMode { mode }) => {
            let mut response = CommandResponse::ok();
            response.data.insert("mode".into(), json!(mode.as_str()));
            response
        }
        Ok(Command::SetConfig {
            sensitivity,
            detent_deg,
            reverse_vertical,
        }) => {
            if let Some(value) = sensitivity {
                if !(-2..=2).contains(&value) {
                    return CommandResponse::error("sensitivity must be in -2..=2");
                }
            }
            if let Some(value) = detent_deg {
                if !value.is_finite() || value <= 0.0 {
                    return CommandResponse::error("detent_deg must be finite and > 0");
                }
            }
            let mut response = CommandResponse::ok();
            response.data.insert(
                "config".into(),
                json!({
                    "sensitivity": sensitivity.unwrap_or(-1),
                    "detent_deg": detent_deg.unwrap_or(15.0),
                    "reverse_vertical": reverse_vertical.unwrap_or(false),
                }),
            );
            response
        }
        Err(message) => CommandResponse::error(message),
    }
}

fn round_trip(
    server: &mut IpcServer,
    client_id: u64,
    writer: &mut UnixStream,
    reader: &mut BufReader<UnixStream>,
    request: &str,
) -> Value {
    write_line(writer, request);
    let commands = wait_for_commands(server, client_id);
    assert_eq!(commands.len(), 1);
    let response = test_response(&commands[0]);
    let encoded = encode_jsonl(&response).unwrap();
    server.send_response(client_id, &encoded);
    read_json(reader)
}

#[test]
fn ipc_server_round_trips_commands_and_broadcasts_events() {
    let path = socket_path();
    let mut server = IpcServer::bind(&path).unwrap();
    let mut writer = UnixStream::connect(&path).unwrap();
    writer
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();

    let mut reader = BufReader::new(writer.try_clone().unwrap());
    server.accept_pending();
    let clients = server.client_poll_info();
    assert_eq!(clients.len(), 1);
    let client_id = clients[0].client_id;

    let ping = round_trip(
        &mut server,
        client_id,
        &mut writer,
        &mut reader,
        r#"{"cmd":"ping"}"#,
    );
    assert_eq!(ping["ok"], true);
    assert_eq!(ping["pong"], true);
    assert_eq!(ping["v"], json!(PROTOCOL_VERSION));

    let status = round_trip(
        &mut server,
        client_id,
        &mut writer,
        &mut reader,
        r#"{"cmd":"status"}"#,
    );
    assert_eq!(status["ok"], true);
    assert_eq!(status["mode"], "scroll");
    assert_eq!(status["state"], "idle");

    let set_mode = round_trip(
        &mut server,
        client_id,
        &mut writer,
        &mut reader,
        r#"{"cmd":"set_mode","mode":"dial"}"#,
    );
    assert_eq!(set_mode["ok"], true);
    assert_eq!(set_mode["mode"], "dial");

    let set_config = round_trip(
        &mut server,
        client_id,
        &mut writer,
        &mut reader,
        r#"{"cmd":"set_config","sensitivity":1,"detent_deg":22.5,"reverse_vertical":true}"#,
    );
    assert_eq!(set_config["ok"], true);
    assert_eq!(set_config["config"]["sensitivity"], json!(1));
    assert_eq!(set_config["config"]["detent_deg"], json!(22.5));
    assert_eq!(set_config["config"]["reverse_vertical"], json!(true));

    let rejected = round_trip(
        &mut server,
        client_id,
        &mut writer,
        &mut reader,
        r#"{"cmd":"status","extra":1}"#,
    );
    assert_eq!(rejected["ok"], false);
    assert!(rejected["error"]
        .as_str()
        .is_some_and(|error| !error.is_empty()));

    let event = EventMessage {
        v: PROTOCOL_VERSION,
        seq: 11,
        ts_ms: 1234,
        event: "mode_changed".to_string(),
        mode: "dial".to_string(),
        state: "idle".to_string(),
        theta_deg: 0.0,
        dtheta_deg: 0.0,
        omega_deg_s: 0.0,
        detent: 0,
        r_mm: 0.0,
        quadrant: "N".to_string(),
        mods: Vec::new(),
        fingers: 0,
    };
    let line = encode_jsonl(&event).unwrap();
    server.broadcast(&line);

    let broadcast = read_json(&mut reader);
    assert_eq!(broadcast["event"], "mode_changed");
    assert_eq!(broadcast["seq"], json!(11));
    assert_eq!(broadcast["mode"], "dial");
}
