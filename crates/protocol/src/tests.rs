use super::*;
use serde_json::json;

fn sample_job() -> JobInfo {
    JobInfo {
        id: "j1".into(),
        client_id: "c1".into(),
        client_name: Some("Mac".into()),
        label: Some("chair.png".into()),
        state: JobState::Queued,
        request: JobRequest {
            label: Some("chair.png".into()),
            inputs: vec![JobInput {
                kind: InputKind::Image,
                name: "chair.png".into(),
                upload_id: Some("u1".into()),
                text: None,
            }],
            stages: vec![StageSpec {
                kind: StageKind::Generate,
                adapter_id: "mock".into(),
                params: serde_json::from_value(json!({"steps": 10})).unwrap(),
            }],
        },
        created_at: 1,
        started_at: None,
        finished_at: None,
        position: Some(0),
        progress: None,
        error: None,
        outputs: vec![],
        outputs_expired: false,
    }
}

#[test]
fn version_compatibility() {
    assert_eq!(major_of("1.0"), Some(1));
    assert_eq!(major_of(" 2.7 "), Some(2));
    assert_eq!(major_of("x"), None);
    assert!(check_compatible(&protocol_version()).is_ok());
    assert!(check_compatible(&format!("{PROTOCOL_MAJOR}.99")).is_ok());
    let err = check_compatible(&format!("{}.0", PROTOCOL_MAJOR + 1)).unwrap_err();
    assert!(err.contains("mismatch"), "{err}");
    assert!(check_compatible("garbage").is_err());
}

#[test]
fn client_message_is_flat_on_the_wire() {
    let msg = ClientMessage::new("c1", ClientBody::CancelJob { job_id: "j1".into() });
    let v = serde_json::to_value(&msg).unwrap();
    assert_eq!(v, json!({"client_id": "c1", "type": "cancel_job", "job_id": "j1"}));
    let back: ClientMessage = serde_json::from_value(v).unwrap();
    assert_eq!(back, msg);

    let unit = ClientMessage::new("c1", ClientBody::ListAdapters {});
    let v = serde_json::to_value(&unit).unwrap();
    assert_eq!(v, json!({"client_id": "c1", "type": "list_adapters"}));
    assert_eq!(serde_json::from_value::<ClientMessage>(v).unwrap(), unit);
}

#[test]
fn hello_round_trip() {
    let msg = ClientMessage::new(
        "c1",
        ClientBody::Hello {
            protocol_version: protocol_version(),
            app_version: "0.1.0".into(),
            token: "t".into(),
            client_name: None,
        },
    );
    let text = serde_json::to_string(&msg).unwrap();
    assert_eq!(serde_json::from_str::<ClientMessage>(&text).unwrap(), msg);
    assert_eq!(msg.body.tag(), "hello");
}

#[test]
fn server_messages_have_expected_shape() {
    let p = ServerMessage::JobProgress {
        job_id: "j1".into(),
        progress: Progress {
            stage_index: 0,
            stage_kind: StageKind::Generate,
            adapter_id: "mock".into(),
            stage: "shape".into(),
            step: 3,
            total: 10,
            message: None,
        },
    };
    let v = serde_json::to_value(&p).unwrap();
    assert_eq!(v["type"], "job_progress");
    assert_eq!(v["stage"], "shape");
    assert_eq!(v["step"], 3);
    assert_eq!(serde_json::from_value::<ServerMessage>(v).unwrap(), p);

    let s = ServerMessage::Stats(Stats {
        timestamp: 5,
        gpu: vec![],
        gpu_note: Some("GPU stats unavailable".into()),
        cpu: CpuStats { usage_pct: 12.5, cores: 8 },
        ram: RamStats { used: 1, total: 2 },
    });
    let v = serde_json::to_value(&s).unwrap();
    assert_eq!(v["type"], "stats");
    assert_eq!(v["cpu"]["cores"], 8);
    assert_eq!(serde_json::from_value::<ServerMessage>(v).unwrap(), s);

    let job = sample_job();
    let st = ServerMessage::JobState { job_id: job.id.clone(), state: job.state, error: None, job };
    let text = serde_json::to_string(&st).unwrap();
    assert_eq!(serde_json::from_str::<ServerMessage>(&text).unwrap(), st);
}

#[test]
fn enums_parse_their_own_names() {
    for k in StageKind::ALL {
        assert_eq!(StageKind::parse(k.as_str()), Some(k));
        assert_eq!(serde_json::to_value(k).unwrap(), k.as_str());
    }
    for k in InputKind::ALL {
        assert_eq!(InputKind::parse(k.as_str()), Some(k));
    }
    for s in JobState::ALL {
        assert_eq!(JobState::parse(s.as_str()), Some(s));
        assert_eq!(serde_json::to_value(s).unwrap(), s.as_str());
    }
    assert!(JobState::Done.is_terminal() && !JobState::Running.is_terminal());
}

#[test]
fn percent_encoding_round_trips() {
    for s in ["model.glb", "my model (1).glb", "モデル.obj", "a/b\\c?d#e%f", ""] {
        assert_eq!(percent_decode(&percent_encode(s)), s);
    }
    assert_eq!(percent_encode("a b"), "a%20b");
    assert_eq!(percent_decode("100%"), "100%");
    assert_eq!(job_file_path("j1", "my model.glb"), "/jobs/j1/files/my%20model.glb");
}

/// Pulls every `"type": "..."` tag out of a generated TypeScript declaration.
fn ts_tags(decl: &str) -> Vec<String> {
    let mut tags = Vec::new();
    let mut rest = decl;
    while let Some(i) = rest.find("\"type\": \"") {
        rest = &rest[i + 9..];
        if let Some(end) = rest.find('"') {
            tags.push(rest[..end].to_string());
            rest = &rest[end..];
        }
    }
    tags
}

/// Every message type in the Rust enums must have a `### \`tag\`` heading in docs/protocol.md.
#[test]
fn every_message_is_documented() {
    use ts_rs::{Config, TS};
    let cfg = Config::default();
    let doc_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/protocol.md");
    let doc = std::fs::read_to_string(&doc_path).expect("docs/protocol.md exists");

    let client = ts_tags(&ClientBody::decl(&cfg));
    let server = ts_tags(&ServerMessage::decl(&cfg));
    assert_eq!(client.len(), 9, "client tags: {client:?}");
    assert_eq!(server.len(), 11, "server tags: {server:?}");

    let mut missing = Vec::new();
    for tag in client.iter().chain(server.iter()) {
        if !doc.contains(&format!("### `{tag}`")) {
            missing.push(tag.clone());
        }
    }
    assert!(missing.is_empty(), "docs/protocol.md is missing headings for: {missing:?}");
}
