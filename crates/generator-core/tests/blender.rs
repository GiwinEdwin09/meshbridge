//! How the generator starts adapters that run inside Blender. A small script stands in for Blender,
//! so that this runs in CI. It needs a shell, hence Unix only; needs Python 3.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use meshbridge_generator_core::{Generator, GeneratorOptions, GeneratorSettings};
use meshbridge_protocol::*;

const MANIFEST: &str = r#"
id = "in-blender"
kind = "generate"
inputs = ["text"]
outputs = ["txt"]
[run]
entry = "run_adapter.py"
blender = "4.2"
"#;

const RUN: &str = r#"
import json, os, sys
job = json.load(open(sys.argv[sys.argv.index("--job") + 1], encoding="utf-8"))
if job["inputs"][0]["text"] == "crash":
    raise RuntimeError("lost the plot")
print("Info: some chatter of Blender's own")
with open(os.path.join(job["output_dir"], "out.txt"), "w", encoding="utf-8") as f:
    f.write(os.environ["STAND_IN_OPTIONS"])
print(json.dumps({"type": "output", "path": "out.txt"}))
"#;

/// Like Blender: options, the script, and after `--` what the script may read.
const STAND_IN: &str = r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "Blender VERSION LTS"; exit 0; fi
while [ "$1" != "--python" ]; do STAND_IN_OPTIONS="$STAND_IN_OPTIONS$1 "; shift; done
export STAND_IN_OPTIONS
script=$2
shift 2
[ "$1" = "--" ] || { echo "expected --, got $1" >&2; exit 9; }
exec python3 "$script" blender --python "$script" "$@"
"#;

fn write_blender(path: &Path, version: &str) {
    std::fs::write(path, STAND_IN.replace("VERSION", version)).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

async fn run(generator: &Generator, text: &str) -> JobInfo {
    let input = JobInput { kind: InputKind::Text, name: "prompt".into(), upload_id: None, text: Some(text.into()) };
    let stage = StageSpec { kind: StageKind::Generate, adapter_id: "in-blender".into(), params: Default::default() };
    let job = generator.engine().submit("client", None, JobRequest { label: None, inputs: vec![input], stages: vec![stage] }).unwrap();
    for _ in 0..600 {
        if let Some(done) = generator.engine().job(&job.id).filter(|j| j.state.is_terminal()) {
            return done;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the job didn't end");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runs_an_adapter_inside_blender() {
    let root = std::env::temp_dir().join(format!("mb tést blender {}", std::process::id()));
    let adapter = root.join("adapters").join("in-blender");
    std::fs::create_dir_all(&adapter).unwrap();
    std::fs::write(adapter.join("adapter.toml"), MANIFEST).unwrap();
    std::fs::write(adapter.join("run_adapter.py"), RUN).unwrap();
    let blender = root.join("my blender");
    write_blender(&blender, "4.1.3");

    let mut opts = GeneratorOptions::in_dir(root.clone());
    opts.bind_host = Some("127.0.0.1".parse().unwrap());
    opts.port_override = Some(0);
    opts.stats_interval = None;
    opts.settings =
        Some(GeneratorSettings { keep_awake: false, blender_path: Some(blender.display().to_string()), ..GeneratorSettings::default() });
    let generator = Generator::start(opts).await.unwrap();
    let reason = || generator.engine().adapters().into_iter().find(|a| a.id == "in-blender").unwrap().unavailable_reason;
    assert_eq!(reason().as_deref(), Some("Needs Blender 4.2 or newer; this machine has 4.1.3"));

    // Updating Blender and pressing Rescan is enough.
    write_blender(&blender, "5.2.0");
    generator.engine().rescan_adapters().await;
    assert_eq!(reason(), None);

    let done = run(&generator, "go").await;
    assert_eq!(done.state, JobState::Done, "{:?}", done.error);
    let out = root.join("jobs").join(&done.id).join("files").join("out.txt");
    assert_eq!(std::fs::read_to_string(out).unwrap(), "--background --factory-startup --python-exit-code 1 ");

    let failed = run(&generator, "crash").await;
    assert_eq!(failed.state, JobState::Failed);
    assert!(failed.error.unwrap().contains("lost the plot"));

    generator.shutdown().await;
    std::fs::remove_dir_all(root).ok();
}
