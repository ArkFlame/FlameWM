//! Fault-injection coverage for the hardware -> software -> CPU fallback chain. No helper binary is
//! spawned and no GL driver is loaded: the injected seams drive the real tier selection, failure
//! recording and CPU hand-off instead.

use super::helper;
use super::*;

/// Serializes status assertions. Shares one lock with the accel unit tests in `mod.rs`, which use the same
/// global status.
use super::tests::TEST_SERIAL as STATUS_LOCK;

/// Helper stand-in: reports `device` on start and fails every op when `op_error` is set, as a child
/// that died or whose reply timed out would.
struct FakeHelper {
    device: &'static str,
    op_error: Option<&'static str>,
}

impl FakeHelper {
    fn result(&self) -> Result<(), String> {
        match self.op_error {
            Some(error) => Err(error.to_owned()),
            None => Ok(()),
        }
    }
}

impl PixelBackend for FakeHelper {
    fn blur_rgba(&mut self, _: &mut [u8], _: u32, _: u32, _: f32) -> Result<(), String> {
        self.result()
    }

    fn fill_rounded_rect(
        &mut self,
        _: &mut [u8],
        _: u32,
        _: u32,
        _: RoundedRect,
        _: Option<RoundedRect>,
        _: [u8; 4],
    ) -> Result<(), String> {
        self.result()
    }

    fn paint_batch(
        &mut self,
        _: &mut [u8],
        _: u32,
        _: u32,
        _: &[PixelOp<'_>],
    ) -> Result<(), String> {
        self.result()
    }
}

impl GpuPixels for FakeHelper {
    fn kind(&self) -> RenderBackend {
        RenderBackend::OpenGl
    }

    fn device(&self) -> &str {
        self.device
    }
}

fn reset_slot() {
    GPU.with(|cell| cell.borrow_mut().slot = GpuSlot::Untried);
}

/// Installs `slot` under the current generation, so `release_if_stale` keeps it for this test.
fn install_slot(slot: GpuSlot) {
    GPU.with(|cell| {
        let mut thread = cell.borrow_mut();
        thread.generation = GENERATION.load(Ordering::Relaxed);
        thread.slot = slot;
    });
}

#[test]
fn an_opening_device_never_blocks_a_pixel_op() {
    let _guard = STATUS_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    reset_slot();
    let (sender, receiver) = std::sync::mpsc::channel::<Option<Box<dyn GpuPixels + Send>>>();
    install_slot(GpuSlot::Opening(receiver));
    // The open is already running: a second open must never start while the first is pending.
    let open = || -> GpuSlot { panic!("an opening slot must not be opened again") };
    let ran = Cell::new(0);
    let mut op = |_: &mut dyn PixelBackend| -> Result<(), String> {
        ran.set(ran.get() + 1);
        Ok(())
    };
    assert!(
        !try_gpu_with(&mut op, RenderAcceleration::Gpu, &open),
        "a pending open paints this op on the CPU"
    );
    assert_eq!(ran.get(), 0);
    sender
        .send(Some(Box::new(FakeHelper {
            device: "NVIDIA test device",
            op_error: None,
        }) as Box<dyn GpuPixels + Send>))
        .expect("the slot still listens");
    assert!(
        try_gpu_with(&mut op, RenderAcceleration::Gpu, &open),
        "the arrived device runs the op"
    );
    assert_eq!(ran.get(), 1);
    GPU.with(|cell| assert!(matches!(cell.borrow().slot, GpuSlot::Ready(_))));
    reset_slot();
}

#[test]
fn an_open_that_reports_no_device_fails_once_and_is_not_retried() {
    let _guard = STATUS_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    reset_slot();
    let (sender, receiver) = std::sync::mpsc::channel::<Option<Box<dyn GpuPixels + Send>>>();
    install_slot(GpuSlot::Opening(receiver));
    sender.send(None).expect("the slot still listens");
    let open = || -> GpuSlot { panic!("a failed slot is not opened again") };
    let mut op = |_: &mut dyn PixelBackend| -> Result<(), String> {
        panic!("a failed slot runs no GPU op")
    };
    assert!(!try_gpu_with(&mut op, RenderAcceleration::Gpu, &open));
    GPU.with(|cell| assert!(matches!(cell.borrow().slot, GpuSlot::Failed)));
    assert!(!try_gpu_with(&mut op, RenderAcceleration::Gpu, &open));
    reset_slot();
}

#[test]
fn an_open_whose_worker_died_fails_the_slot_without_blocking() {
    let _guard = STATUS_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    reset_slot();
    let (sender, receiver) = std::sync::mpsc::channel::<Option<Box<dyn GpuPixels + Send>>>();
    drop(sender);
    install_slot(GpuSlot::Opening(receiver));
    let open = || -> GpuSlot { panic!("a dead open is not retried on the paint path") };
    let mut op = |_: &mut dyn PixelBackend| -> Result<(), String> {
        panic!("a dead open runs no GPU op")
    };
    assert!(!try_gpu_with(&mut op, RenderAcceleration::Gpu, &open));
    GPU.with(|cell| assert!(matches!(cell.borrow().slot, GpuSlot::Failed)));
    reset_slot();
}

#[test]
fn gpu_failure_line_names_stage_cause_and_blast_radius() {
    let line = gpu_failure_line(
        "hardware",
        "helper exited with status 1",
        "works:software-gl,cpu-raster",
    );
    assert_eq!(
        line,
        "FLAMEWM-GPU-FALLBACK stage=hardware status=fail cause=helper exited with status 1 \
         blast_radius=works:software-gl,cpu-raster"
    );
    assert!(line.contains("status=fail"), "{line}");
}

#[test]
fn cpu_default_mode_skips_gl_probe_and_records_once() {
    let _guard = STATUS_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    reset_slot();
    CPU_SKIP_RECORDED.store(0, Ordering::Relaxed);
    CPU_SKIP_RECORDS.with(|records| records.set(0));
    INIT_CALLS.with(|calls| calls.set(0));

    // Fault injection: any GL probe or GPU op in CPU mode is an immediate test failure.
    let open = || -> GpuSlot { panic!("CPU mode must not open the GL chain") };
    let mut op = |_: &mut dyn PixelBackend| -> Result<(), String> {
        panic!("CPU mode must not run a GPU pixel op")
    };
    assert!(!try_gpu_with(&mut op, RenderAcceleration::Cpu, &open));
    assert!(!try_gpu_with(&mut op, RenderAcceleration::Cpu, &open));
    assert_eq!(INIT_CALLS.with(|calls| calls.get()), 0);
    assert_eq!(CPU_SKIP_RECORDS.with(|records| records.get()), 1);

    // The once-guard must not suppress a later real GPU-mode probe.
    let opened = Cell::new(0);
    let open = || {
        opened.set(opened.get() + 1);
        GpuSlot::Failed
    };
    let mut op = |_: &mut dyn PixelBackend| -> Result<(), String> { Ok(()) };
    assert!(!try_gpu_with(&mut op, RenderAcceleration::Gpu, &open));
    assert_eq!(opened.get(), 1);
}

#[test]
fn missing_helper_binary_falls_through_both_tiers_to_cpu() {
    let _guard = STATUS_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    reset_slot();
    let attempted = RefCell::new(Vec::new());
    let spawn = |mode: helper::GpuMode| -> Result<Box<dyn GpuPixels + Send>, String> {
        attempted.borrow_mut().push(mode);
        Err("flamewm-gpu-helper not found next to this binary".to_owned())
    };

    // A missing program is an Err at both stages; selection must reach the software tier and then
    // fail the slot rather than unwind.
    let slot = open_gpu_with(&spawn);
    assert_eq!(
        *attempted.borrow(),
        vec![helper::GpuMode::Hardware, helper::GpuMode::Software]
    );
    assert!(
        matches!(slot, GpuSlot::Failed),
        "a missing helper must leave no usable slot"
    );
    let status = render_backend_status();
    assert_eq!(status.active, RenderBackend::Cpu);
    assert_eq!(status.device, None);
    assert_eq!(
        status.fallback,
        Some(FallbackReason::InitFailed(
            "flamewm-gpu-helper not found next to this binary".to_owned()
        ))
    );
}

#[test]
fn helper_exiting_nonzero_at_start_fails_hardware_then_keeps_software_device() {
    let _guard = STATUS_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    reset_slot();
    let attempted = RefCell::new(Vec::new());
    let spawn = |mode: helper::GpuMode| -> Result<Box<dyn GpuPixels + Send>, String> {
        attempted.borrow_mut().push(mode);
        match mode {
            helper::GpuMode::Hardware => Err("helper exited with status 1 at start".to_owned()),
            helper::GpuMode::Software => Ok(Box::new(FakeHelper {
                device: "llvmpipe (LLVM 17.0.6, 256 bits)",
                op_error: None,
            })),
        }
    };

    let slot = open_gpu_with(&spawn);
    assert_eq!(
        *attempted.borrow(),
        vec![helper::GpuMode::Hardware, helper::GpuMode::Software]
    );
    let GpuSlot::Ready(gpu) = slot else {
        panic!("the software tier must be kept when it starts");
    };
    let device = "llvmpipe (LLVM 17.0.6, 256 bits)";
    assert_eq!(gpu.device(), device);
    let status = render_backend_status();
    assert_eq!(status.active, RenderBackend::OpenGl);
    assert_eq!(status.device.as_deref(), Some(device));
    assert_eq!(
        status.fallback,
        Some(FallbackReason::SoftwareDevice(device.to_owned()))
    );
}

#[test]
fn slow_hardware_start_is_retried_once_before_software() {
    let _guard = STATUS_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    reset_slot();
    let attempted = RefCell::new(Vec::new());
    let spawn = |mode: helper::GpuMode| -> Result<Box<dyn GpuPixels + Send>, String> {
        let mut attempts = attempted.borrow_mut();
        attempts.push(mode);
        match (mode, attempts.len()) {
            // The first hardware start misses the startup deadline; the retry comes up.
            (helper::GpuMode::Hardware, 1) => Err(helper::REPLY_TIMEOUT.to_owned()),
            (helper::GpuMode::Hardware, _) => Ok(Box::new(FakeHelper {
                device: "fake hardware GPU",
                op_error: None,
            })),
            (helper::GpuMode::Software, _) => Err("software start must not run".to_owned()),
        }
    };

    let slot = open_gpu_with(&spawn);
    assert_eq!(
        *attempted.borrow(),
        vec![helper::GpuMode::Hardware, helper::GpuMode::Hardware]
    );
    assert!(
        matches!(slot, GpuSlot::Ready(_)),
        "a hardware start that succeeds on the retry must be kept"
    );
}

#[test]
fn hardware_start_that_times_out_twice_then_falls_to_software() {
    let _guard = STATUS_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    reset_slot();
    let attempted = RefCell::new(Vec::new());
    let spawn = |mode: helper::GpuMode| -> Result<Box<dyn GpuPixels + Send>, String> {
        attempted.borrow_mut().push(mode);
        match mode {
            helper::GpuMode::Hardware => Err(helper::REPLY_TIMEOUT.to_owned()),
            helper::GpuMode::Software => Ok(Box::new(FakeHelper {
                device: "llvmpipe (LLVM 17.0.6, 256 bits)",
                op_error: None,
            })),
        }
    };

    let slot = open_gpu_with(&spawn);
    assert_eq!(
        *attempted.borrow(),
        vec![
            helper::GpuMode::Hardware,
            helper::GpuMode::Hardware,
            helper::GpuMode::Software
        ]
    );
    assert!(matches!(slot, GpuSlot::Ready(_)));
}

#[test]
fn helper_timeout_or_death_mid_session_falls_back_to_cpu() {
    let _guard = STATUS_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    for error in ["helper reply timed out", "helper exited mid-session"] {
        reset_slot();
        let attempted = RefCell::new(Vec::new());
        let spawn = |mode: helper::GpuMode| -> Result<Box<dyn GpuPixels + Send>, String> {
            attempted.borrow_mut().push(mode);
            Ok(Box::new(FakeHelper {
                device: "fake hardware GPU",
                op_error: Some(error),
            }))
        };
        let (width, height) = (64_u32, 64_u32);
        let source = vec![11_u8; (width * height * 4) as usize];
        let mut pixels = source.clone();
        let ops = [PixelOp::FillRoundedRect {
            outer: RoundedRect {
                x: 4,
                y: 4,
                width: 40,
                height: 40,
                radius: 4,
            },
            hole: None,
            color: [200, 10, 10, 255],
        }];

        // The child starts, then dies (or stops replying) on the first op. No software retry is
        // meaningful here: the failing op must hand the untouched frame back to the CPU tier.
        let gpu_ran = {
            let mut op = |backend: &mut dyn PixelBackend| {
                backend.paint_batch(&mut pixels, width, height, &ops)
            };
            try_gpu_with(&mut op, RenderAcceleration::Gpu, &|| open_gpu_with(&spawn))
        };
        assert!(!gpu_ran, "{error}");
        assert_eq!(
            *attempted.borrow(),
            vec![helper::GpuMode::Hardware],
            "{error}"
        );
        assert_eq!(
            pixels, source,
            "a failed GPU op must leave the frame untouched"
        );
        GPU.with(|cell| assert!(matches!(cell.borrow().slot, GpuSlot::Failed), "{error}"));
        let status = render_backend_status();
        assert_eq!(status.active, RenderBackend::Cpu, "{error}");
        assert_eq!(status.device, None, "{error}");
        assert_eq!(
            status.fallback,
            Some(FallbackReason::DeviceLost(error.to_owned())),
            "{error}"
        );

        let cpu_result = {
            let mut op = |backend: &mut dyn PixelBackend| {
                backend.paint_batch(&mut pixels, width, height, &ops)
            };
            CPU.with(|cpu| op(&mut *cpu.borrow_mut()))
        };
        cpu_result.expect("cpu fallback");
        assert_ne!(
            pixels, source,
            "the CPU tier must paint after the GPU failure"
        );
    }
}
