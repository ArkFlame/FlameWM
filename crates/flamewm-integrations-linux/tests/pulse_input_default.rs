//! End-to-end check of the default microphone selection against a private `PipeWire-Pulse` server.
//! The harness (bwrap, private `HOME` and `XDG_RUNTIME_DIR`, two null sources, a capture stream and a
//! monitor recorder) sets `FLAMEWM_PRIVATE_PULSE=1`, `PULSE_SERVER` and `FLAMEWM_TEST_INPUT`.
#![cfg(feature = "pulse-audio")]

use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use flamewm_api::system::{AudioDefaultInputAction, AudioEndpointKind, AudioSnapshot};
use flamewm_integrations_linux::pulse::PulseAdapter;

fn pactl(args: &[&str]) -> String {
    let output = Command::new("pactl").args(args).output().expect("pactl");
    assert!(
        output.status.success(),
        "pactl {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("UTF-8 output")
        .trim()
        .to_owned()
}

/// `(source-output index, source index)` for every capture stream. The short format is
/// `index  source  client  driver  format`.
fn source_output_sources() -> Vec<(String, u32)> {
    pactl(&["list", "short", "source-outputs"])
        .lines()
        .filter_map(|line| {
            let cols: Vec<&str> = line.split('\t').collect();
            Some((cols.first()?.to_string(), cols.get(1)?.parse().ok()?))
        })
        .collect()
}

fn source_index(name: &str) -> u32 {
    pactl(&["list", "short", "sources"])
        .lines()
        .find_map(|line| {
            let cols: Vec<&str> = line.split('\t').collect();
            (cols.get(1) == Some(&name)).then(|| cols[0].parse().expect("source index"))
        })
        .unwrap_or_else(|| panic!("source {name} not found"))
}

#[test]
#[ignore = "requires the isolated private PipeWire-Pulse server from the harness"]
fn default_input_moves_capture_streams_and_leaves_monitors() {
    assert_eq!(
        std::env::var("FLAMEWM_PRIVATE_PULSE").as_deref(),
        Ok("1"),
        "refusing to touch a non-private audio server"
    );
    let target_name = std::env::var("FLAMEWM_TEST_INPUT").expect("FLAMEWM_TEST_INPUT");
    let monitor_index = source_index("flamewm_null_sink.monitor");
    let target_index = source_index(&target_name);

    let (tx, rx) = mpsc::channel::<AudioSnapshot>();
    let adapter = PulseAdapter::connect(move |snapshot| {
        let _ = tx.send(snapshot);
    })
    .expect("connect to private server");

    let deadline = Instant::now() + Duration::from_secs(10);
    let action = loop {
        let snapshot = rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("snapshot listing the test source before the deadline");
        // The monitor must be listed as a source in this snapshot, or the monitor guard has no input.
        let monitor_listed = snapshot
            .endpoints
            .iter()
            .any(|e| e.kind == AudioEndpointKind::Source && e.name == "flamewm_null_sink.monitor");
        if let Some(endpoint) = snapshot
            .endpoints
            .iter()
            .find(|e| e.kind == AudioEndpointKind::Source && e.name == target_name)
            .filter(|_| monitor_listed)
        {
            // Same generation fence the volume popup sends with its action.
            break AudioDefaultInputAction {
                endpoint_id: endpoint.id,
                generation: snapshot.generation,
                server_generation: snapshot.server_generation,
            };
        }
    };

    let before = source_output_sources();
    eprintln!("source-outputs before: {before:?}");
    adapter
        .set_default_input(action)
        .expect("set_default_input");
    assert_eq!(pactl(&["get-default-source"]), target_name);

    // Wait for the server to apply the stream moves (the moves are asynchronous).
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let outputs = source_output_sources();
        let mics: Vec<u32> = outputs
            .iter()
            .map(|(_, src)| *src)
            .filter(|src| *src != monitor_index)
            .collect();
        if !mics.is_empty() && mics.iter().all(|src| *src == target_index) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "capture streams did not move to {target_index}: {outputs:?}"
        );
        // Wait for the next server event rather than polling on a timer.
        let _ = rx.recv_timeout(Duration::from_millis(250));
    }

    let after = source_output_sources();
    eprintln!("source-outputs after: {after:?}");
    assert!(
        after.iter().any(|(_, src)| *src == monitor_index),
        "monitor recorder must stay on its monitor source"
    );
    drop(adapter);
}
