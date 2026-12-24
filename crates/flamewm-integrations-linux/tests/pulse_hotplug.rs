//! End-to-end hotplug test for a private PipeWire/Pulse server with WirePlumber.
//! The server must have a null sink named `flamewm_internal` before running.
#![cfg(feature = "pulse-audio")]

use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use flamewm_api::system::AudioSnapshot;
use flamewm_integrations_linux::pulse::PulseAdapter;

#[test]
#[ignore = "requires the isolated /tmp/flamewm-test-pulse audio server"]
fn private_server_hotplug_selects_and_removes_external_output() {
    // Guard against accidentally changing the user's real audio server.
    assert_eq!(
        std::env::var("PULSE_SERVER").as_deref(),
        Ok("unix:/tmp/flamewm-test-pulse/pulse/native")
    );
    let pactl = |args: &[&str]| {
        let output = Command::new("pactl").args(args).output().expect("pactl");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .expect("UTF-8 output")
            .trim()
            .to_owned()
    };
    pactl(&["set-default-sink", "flamewm_internal"]);
    let (tx, rx) = mpsc::channel();
    let adapter = PulseAdapter::connect(move |snapshot| {
        let _ = tx.send(snapshot);
    })
    .expect("connect to private server");
    let wait_for = |matches: &dyn Fn(&AudioSnapshot) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let snapshot = rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("expected audio snapshot before deadline");
            if matches(&snapshot) {
                return snapshot;
            }
        }
    };
    wait_for(&|s| s.sink_name == "flamewm_internal");

    struct Module(String);
    impl Drop for Module {
        fn drop(&mut self) {
            let _ = Command::new("pactl")
                .args(["unload-module", &self.0])
                .status();
        }
    }
    let module = Module(pactl(&[
        "load-module",
        "module-null-sink",
        "sink_name=flamewm_hotplug_test",
        "sink_properties=device.bus=usb",
    ]));
    let selected = wait_for(&|s| s.sink_name == "flamewm_hotplug_test");
    assert!(
        selected
            .endpoints
            .iter()
            .any(|e| e.name == "flamewm_hotplug_test" && e.is_default)
    );
    drop(module);
    let removed = wait_for(&|s| {
        !s.endpoints.iter().any(|e| e.name == "flamewm_hotplug_test")
            && s.sink_name == "flamewm_internal"
    });
    assert!(
        removed
            .endpoints
            .iter()
            .any(|e| e.name == "flamewm_internal" && e.is_default)
    );
    drop(adapter);
}
