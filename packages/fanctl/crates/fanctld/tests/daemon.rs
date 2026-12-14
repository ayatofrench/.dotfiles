//! End-to-end integration tests: a real daemon with the mock backend, a real
//! Unix-domain socket, real on-disk config persistence, and the real
//! [`fanctl_core::send_request`] client.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use fanctl_core::test_support::TempDir;
use fanctl_core::{
    ChannelConfig, ChannelKind, ChannelRole, ChannelStatus, CurvePoint, DaemonStatus, FanConfig,
    FanControlPolicy, MAX_HISTORY_SAMPLES, Mode, Preset, Request, Response, TempSource,
    load_config, load_config_or_default, send_request,
};
use fanctld::{
    Daemon, DaemonError, DaemonOptions, MOCK_CPU_CHANNEL_ID, MOCK_CPU_NAME, MOCK_GPU_NAME,
    MOCK_PUMP_CHANNEL_ID, MockBackend,
};

/// A daemon running on a background thread with test-friendly handles.
struct TestDaemon {
    /// Keeps the temporary state/config directory alive for the daemon's
    /// lifetime.
    _dir: Arc<TempDir>,
    socket: PathBuf,
    config: PathBuf,
    shutdown: Arc<AtomicBool>,
    handle: Option<JoinHandle<Result<(), DaemonError>>>,
    restore_count: Arc<AtomicUsize>,
    set_speed_count: Arc<AtomicUsize>,
}

impl TestDaemon {
    /// Starts a mock-backed daemon inside `dir`, using `dir/d.sock` (or the
    /// given socket name) and `dir/state/config.toml`, and waits until it
    /// answers `GetStatus`.
    fn start(dir: Arc<TempDir>, socket_name: &str, poll_interval_override: Option<u64>) -> Self {
        let socket = dir.join(socket_name);
        let config = dir.join("state/config.toml");
        let mock = MockBackend::new();
        let restore_count = Arc::clone(&mock.restore_count);
        let set_speed_count = Arc::clone(&mock.set_speed_count);
        let options = DaemonOptions {
            socket_path: socket.clone(),
            config_path: config.clone(),
            poll_interval_override,
        };
        let daemon = Daemon::new(mock, options);
        let shutdown = daemon.shutdown_handle();
        let handle = thread::spawn(move || daemon.run());

        let test_daemon = Self {
            _dir: dir,
            socket,
            config,
            shutdown,
            handle: Some(handle),
            restore_count,
            set_speed_count,
        };
        test_daemon.wait_until_ready();
        test_daemon
    }

    fn wait_until_ready(&self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(Response::Status(_)) = send_request(&self.socket, &Request::GetStatus) {
                return;
            }
            if let Some(handle) = &self.handle {
                assert!(
                    !handle.is_finished(),
                    "daemon exited before it became ready"
                );
            }
            assert!(
                Instant::now() < deadline,
                "daemon did not start answering on {} in time",
                self.socket.display()
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// Sends `GetStatus` and unwraps the [`DaemonStatus`].
    fn status(&self) -> DaemonStatus {
        match send_request(&self.socket, &Request::GetStatus).expect("GetStatus RPC") {
            Response::Status(status) => status,
            other => panic!("expected Response::Status, got {other:?}"),
        }
    }

    /// Polls `GetStatus` until `predicate` holds, panicking after 5 seconds.
    fn wait_for_status(
        &self,
        description: &str,
        predicate: impl Fn(&DaemonStatus) -> bool,
    ) -> DaemonStatus {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut last = None;
        loop {
            if let Ok(Response::Status(status)) = send_request(&self.socket, &Request::GetStatus) {
                if predicate(&status) {
                    return status;
                }
                last = Some(status);
            }
            if Instant::now() >= deadline {
                panic!("timed out waiting for {description}; last status: {last:?}");
            }
            thread::sleep(Duration::from_millis(15));
        }
    }

    /// Requests shutdown, joins the daemon thread (asserting it returned
    /// `Ok`), and returns `(restore_count_before, restore_count_after)`.
    fn stop(&mut self) -> (usize, usize) {
        let before = self.restore_count.load(Ordering::SeqCst);
        self.shutdown.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let result = handle.join().expect("daemon thread panicked");
            result.expect("daemon run() returned an error");
        }
        let after = self.restore_count.load(Ordering::SeqCst);
        (before, after)
    }
}

impl Drop for TestDaemon {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            self.shutdown.store(true, Ordering::SeqCst);
            let _ = handle.join();
        }
    }
}

fn assert_ok(socket: &std::path::Path, request: Request) {
    let response = send_request(socket, &request).expect("RPC failed");
    assert_eq!(response, Response::Ok, "request {request:?}");
}

fn channel<'a>(status: &'a DaemonStatus, id: &str) -> &'a ChannelStatus {
    status
        .channels
        .iter()
        .find(|channel| channel.id == id)
        .unwrap_or_else(|| panic!("missing channel {id} in {:?}", status.channels.iter().map(|c| &c.id).collect::<Vec<_>>()))
}

fn status_config(status: &DaemonStatus) -> FanConfig {
    FanConfig {
        poll_interval_ms: status.poll_interval_ms,
        channels: status
            .channels
            .iter()
            .map(|channel| channel.config.clone())
            .collect(),
    }
}

fn expected_initial_channels() -> Vec<ChannelConfig> {
    vec![
        ChannelConfig::default_gpu(),
        ChannelConfig::default_hwmon(
            MOCK_CPU_CHANNEL_ID,
            "CPU Radiator (PWM 1)",
            ChannelRole::CpuFan,
        ),
        ChannelConfig::default_hwmon(
            MOCK_PUMP_CHANNEL_ID,
            "AIO Pump (PWM 2)",
            ChannelRole::AioPump,
        ),
    ]
}

// ---------------------------------------------------------------------------
// Status & telemetry
// ---------------------------------------------------------------------------

#[test]
fn get_status_reports_multi_channel_mock_telemetry_default_config_and_socket_permissions() {
    let dir = Arc::new(TempDir::new("fctl"));
    let mut daemon = TestDaemon::start(Arc::clone(&dir), "d.sock", Some(100));

    let metadata = fs::metadata(&daemon.socket).expect("socket metadata");
    assert!(
        metadata.file_type().is_socket(),
        "socket path must be a Unix socket"
    );
    let mode = metadata.permissions().mode() & 0o777;
    assert_eq!(mode, 0o660, "socket mode was {mode:o}");

    let status = daemon.status();
    assert_eq!(status.gpu_name, "NVIDIA GeForce RTX 2070 SUPER");
    assert_eq!(status.gpu_name, MOCK_GPU_NAME);
    assert_eq!(status.cpu_name.as_deref(), Some(MOCK_CPU_NAME));
    assert_eq!(status.cpu_name.as_deref(), Some("AMD Ryzen 7 7800X3D"));
    assert!(
        (42.0..=74.0).contains(&status.gpu_temp_c),
        "gpu temp {}",
        status.gpu_temp_c
    );
    assert!(
        (25.0..=195.0).contains(&status.gpu_power_w),
        "gpu power {}",
        status.gpu_power_w
    );
    assert!(
        matches!(status.gpu_pstate, 0 | 2 | 8),
        "pstate {}",
        status.gpu_pstate
    );
    let cpu_temp = status.cpu_temp_c.expect("mock CPU temperature");
    assert!((44.0..=78.0).contains(&cpu_temp), "cpu temp {cpu_temp}");
    assert_eq!(status.poll_interval_ms, 1000);

    // Three channels in discovery order: GPU, CPU radiator, AIO pump.
    let ids: Vec<&str> = status.channels.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, vec!["gpu", MOCK_CPU_CHANNEL_ID, MOCK_PUMP_CHANNEL_ID]);
    let expected_channels = expected_initial_channels();
    let actual_configs: Vec<ChannelConfig> = status
        .channels
        .iter()
        .map(|channel| channel.config.clone())
        .collect();
    assert_eq!(actual_configs, expected_channels);

    // GPU channel.
    let gpu = channel(&status, "gpu");
    assert_eq!(gpu.label, "GPU");
    assert_eq!(gpu.kind, ChannelKind::NvidiaGpu);
    assert_eq!(gpu.role, ChannelRole::GpuFan);
    assert_eq!(gpu.temp_source, TempSource::Gpu);
    assert_eq!(gpu.mode, Mode::Auto);
    assert_eq!(gpu.target_pct, None);
    assert_eq!(gpu.rpm, None);
    assert_eq!(gpu.policy, FanControlPolicy::Auto);
    assert!(!gpu.thermal_override);
    assert!(!gpu.identifying);
    assert!(gpu.fan_pct <= 100);
    assert!(!gpu.history.is_empty());
    assert!(gpu.history.len() <= MAX_HISTORY_SAMPLES);
    let gpu_last = gpu.history.last().unwrap();
    assert!(gpu_last.timestamp_s > 1_600_000_000);
    assert_eq!(gpu_last.target_pct, None);
    assert_eq!(gpu_last.temp_c, gpu.effective_temp_c);
    assert_eq!(gpu_last.fan_pct, gpu.fan_pct);
    assert!((42.0..=74.0).contains(&gpu_last.temp_c));

    // CPU radiator channel.
    let cpu = channel(&status, MOCK_CPU_CHANNEL_ID);
    assert_eq!(cpu.label, "CPU Radiator (PWM 1)");
    assert_eq!(
        cpu.kind,
        ChannelKind::HwmonPwm {
            chip: "nct6686".to_string(),
            pwm_index: 1
        }
    );
    assert_eq!(cpu.role, ChannelRole::CpuFan);
    assert_eq!(cpu.temp_source, TempSource::Cpu);
    assert_eq!(cpu.mode, Mode::Auto);
    assert_eq!(cpu.target_pct, None);
    assert_eq!(cpu.policy, FanControlPolicy::Auto);
    assert!(!cpu.thermal_override);
    assert!(!cpu.identifying);
    assert!((1200..=1300).contains(&cpu.rpm.unwrap()), "cpu rpm {:?}", cpu.rpm);
    assert!((44.0..=78.0).contains(&cpu.effective_temp_c));
    assert_eq!(cpu.effective_temp_c, cpu_temp);
    assert_eq!(cpu.history.last().unwrap().rpm, cpu.rpm);
    assert_eq!(cpu.history.last().unwrap().temp_c, cpu.effective_temp_c);
    assert_eq!(cpu.config.min_speed_pct, 0);
    assert_eq!(cpu.config.curve, Preset::Quiet.points());

    // AIO pump channel.
    let pump = channel(&status, MOCK_PUMP_CHANNEL_ID);
    assert_eq!(pump.label, "AIO Pump (PWM 2)");
    assert_eq!(
        pump.kind,
        ChannelKind::HwmonPwm {
            chip: "nct6686".to_string(),
            pwm_index: 2
        }
    );
    assert_eq!(pump.role, ChannelRole::AioPump);
    assert_eq!(pump.temp_source, TempSource::Cpu);
    assert_eq!(pump.mode, Mode::Auto);
    assert_eq!(pump.target_pct, None);
    assert_eq!(pump.policy, FanControlPolicy::Auto);
    assert!((2550..=2650).contains(&pump.rpm.unwrap()), "pump rpm {:?}", pump.rpm);
    assert!((44.0..=78.0).contains(&pump.effective_temp_c));
    assert_eq!(pump.config.min_speed_pct, 50);
    assert_eq!(pump.config.curve, Preset::PumpQuiet.points());

    // Auto mode never commands manual speeds.
    assert_eq!(daemon.set_speed_count.load(Ordering::SeqCst), 0);
    assert_eq!(daemon.restore_count.load(Ordering::SeqCst), 0);
    // Reconciliation never writes the config file during startup.
    assert!(
        !daemon.config.exists(),
        "startup reconciliation must not overwrite the disk config"
    );

    let (before, after) = daemon.stop();
    assert_eq!(before, 0);
    assert_eq!(after, 1);
    assert!(!daemon.socket.exists());
    assert_eq!(
        load_config_or_default(&daemon.config).expect("load config"),
        FanConfig::default()
    );
}

// ---------------------------------------------------------------------------
// Per-channel mode changes, presets, config replacement, resets
// ---------------------------------------------------------------------------

#[test]
fn per_channel_mode_preset_config_and_reset_work_independently_and_persist() {
    let dir = Arc::new(TempDir::new("fctl"));
    let mut daemon = TestDaemon::start(Arc::clone(&dir), "d.sock", Some(10_000));

    // GPU manual mode: applied immediately from Auto.
    assert_ok(
        &daemon.socket,
        Request::SetChannelMode {
            channel_id: "gpu".to_string(),
            mode: Mode::Manual { speed_pct: 60 },
        },
    );
    let status = daemon.status();
    let gpu = channel(&status, "gpu");
    assert_eq!(gpu.mode, Mode::Manual { speed_pct: 60 });
    assert_eq!(gpu.target_pct, Some(60));
    assert_eq!(gpu.policy, FanControlPolicy::Manual);
    assert!(!gpu.thermal_override);
    assert_eq!(daemon.set_speed_count.load(Ordering::SeqCst), 1);
    // Other channels were untouched.
    for id in [MOCK_CPU_CHANNEL_ID, MOCK_PUMP_CHANNEL_ID] {
        let other = channel(&status, id);
        assert_eq!(other.mode, Mode::Auto);
        assert_eq!(other.target_pct, None);
        assert_eq!(other.policy, FanControlPolicy::Auto);
    }
    // Persisted config on disk contains all reconciled channels.
    let on_disk = load_config(&daemon.config).expect("load persisted config");
    assert_eq!(on_disk, status_config(&status));
    assert_eq!(
        on_disk.channel("gpu").unwrap().mode,
        Mode::Manual { speed_pct: 60 }
    );
    assert_eq!(on_disk.channel(MOCK_CPU_CHANNEL_ID).unwrap().mode, Mode::Auto);
    assert_eq!(
        on_disk.channel(MOCK_PUMP_CHANNEL_ID).unwrap().mode,
        Mode::Auto
    );
    let entries: Vec<_> = fs::read_dir(daemon.config.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(entries.len(), 1, "unexpected files: {entries:?}");

    // Ramp limiting: 60 -> 65 on the synchronous evaluation tick.
    assert_ok(
        &daemon.socket,
        Request::SetChannelMode {
            channel_id: "gpu".to_string(),
            mode: Mode::Manual { speed_pct: 100 },
        },
    );
    let ramp = daemon.status();
    assert_eq!(channel(&ramp, "gpu").target_pct, Some(65));
    assert_eq!(
        channel(&ramp, "gpu").config.mode,
        Mode::Manual { speed_pct: 100 }
    );
    assert_eq!(
        load_config(&daemon.config).unwrap().channel("gpu").unwrap().mode,
        Mode::Manual { speed_pct: 100 }
    );

    // Applying a preset replaces only that channel's curve and switches it to
    // Curve mode.
    assert_ok(
        &daemon.socket,
        Request::ApplyChannelPreset {
            channel_id: "gpu".to_string(),
            preset: Preset::Balanced,
        },
    );
    let status = daemon.status();
    let gpu = channel(&status, "gpu");
    assert_eq!(gpu.mode, Mode::Curve);
    assert_eq!(gpu.config.mode, Mode::Curve);
    assert_eq!(gpu.config.curve, Preset::Balanced.points());
    assert!(gpu.target_pct.is_some());
    assert_eq!(gpu.policy, FanControlPolicy::Manual);
    assert_eq!(
        load_config(&daemon.config)
            .unwrap()
            .channel("gpu")
            .unwrap()
            .curve,
        Preset::Balanced.points()
    );

    // CPU radiator: preset with custom floor and custom config.
    assert_ok(
        &daemon.socket,
        Request::SetChannelConfig {
            channel_id: MOCK_CPU_CHANNEL_ID.to_string(),
            config: ChannelConfig {
                id: "bogus-id".to_string(),
                label: "Custom CPU".to_string(),
                role: ChannelRole::CpuFan,
                temp_source: TempSource::MaxCpuGpu,
                mode: Mode::Manual { speed_pct: 45 },
                min_speed_pct: 20,
                curve: vec![
                    CurvePoint {
                        temp_c: 75.0,
                        speed_pct: 80,
                    },
                    CurvePoint {
                        temp_c: 40.0,
                        speed_pct: 10,
                    },
                ],
                hysteresis_c: 4.0,
                ramp_step_pct: 3,
            },
        },
    );
    let status = daemon.status();
    let cpu = channel(&status, MOCK_CPU_CHANNEL_ID);
    assert_eq!(cpu.id, MOCK_CPU_CHANNEL_ID);
    assert_eq!(cpu.label, "Custom CPU");
    assert_eq!(cpu.role, ChannelRole::CpuFan);
    assert_eq!(cpu.temp_source, TempSource::MaxCpuGpu);
    assert_eq!(cpu.mode, Mode::Manual { speed_pct: 45 });
    assert_eq!(cpu.target_pct, Some(45));
    assert_eq!(cpu.config.id, MOCK_CPU_CHANNEL_ID);
    assert_eq!(cpu.config.min_speed_pct, 20);
    assert_eq!(cpu.config.hysteresis_c, 4.0);
    assert_eq!(cpu.config.ramp_step_pct, 3);
    assert_eq!(
        cpu.config.curve,
        vec![
            CurvePoint {
                temp_c: 40.0,
                speed_pct: 20
            },
            CurvePoint {
                temp_c: 75.0,
                speed_pct: 80
            },
        ]
    );
    assert_eq!(cpu.policy, FanControlPolicy::Manual);
    assert_eq!(
        load_config(&daemon.config).unwrap(),
        status_config(&status),
        "normalized channel config must be persisted"
    );
    // GPU channel is still in its Curve preset state.
    assert_eq!(channel(&status, "gpu").mode, Mode::Curve);
    assert_eq!(
        channel(&status, "gpu").config.curve,
        Preset::Balanced.points()
    );

    // Applying a preset to the CPU channel keeps its 20% floor.
    assert_ok(
        &daemon.socket,
        Request::ApplyChannelPreset {
            channel_id: MOCK_CPU_CHANNEL_ID.to_string(),
            preset: Preset::Quiet,
        },
    );
    let status = daemon.status();
    let cpu = channel(&status, MOCK_CPU_CHANNEL_ID);
    assert_eq!(cpu.mode, Mode::Curve);
    assert_eq!(cpu.config.curve, Preset::Quiet.points_with_floor(20));
    assert_eq!(cpu.config.temp_source, TempSource::MaxCpuGpu);
    assert_eq!(cpu.config.hysteresis_c, 4.0);

    // Reset only the CPU channel to Auto; GPU stays in Curve.
    assert_ok(
        &daemon.socket,
        Request::ResetChannelAuto {
            channel_id: MOCK_CPU_CHANNEL_ID.to_string(),
        },
    );
    let status = daemon.status();
    let cpu = channel(&status, MOCK_CPU_CHANNEL_ID);
    assert_eq!(cpu.mode, Mode::Auto);
    assert_eq!(cpu.target_pct, None);
    assert_eq!(cpu.policy, FanControlPolicy::Auto);
    assert_eq!(channel(&status, "gpu").mode, Mode::Curve);
    assert!(channel(&status, "gpu").target_pct.is_some());

    // Unknown channel IDs return an error and leave state unchanged.
    match send_request(
        &daemon.socket,
        &Request::SetChannelMode {
            channel_id: "does-not-exist".to_string(),
            mode: Mode::Curve,
        },
    )
    .expect("RPC")
    {
        Response::Error(message) => assert!(message.contains("unknown channel"), "{message}"),
        other => panic!("expected Error, got {other:?}"),
    }
    match send_request(
        &daemon.socket,
        &Request::ApplyChannelPreset {
            channel_id: "does-not-exist".to_string(),
            preset: Preset::Quiet,
        },
    )
    .expect("RPC")
    {
        Response::Error(message) => assert!(message.contains("unknown channel"), "{message}"),
        other => panic!("expected Error, got {other:?}"),
    }
    match send_request(
        &daemon.socket,
        &Request::IdentifyChannel {
            channel_id: "does-not-exist".to_string(),
            duration_s: 1,
        },
    )
    .expect("RPC")
    {
        Response::Error(message) => assert!(message.contains("unknown channel"), "{message}"),
        other => panic!("expected Error, got {other:?}"),
    }

    let (before, after) = daemon.stop();
    // The CPU channel's ResetChannelAuto already performed one per-channel
    // restore; shutdown performs one final full-system restore.
    assert_eq!(before, 1);
    assert_eq!(after, 2);
}

#[test]
fn reset_all_auto_resets_every_channel_persists_and_restores_control() {
    let dir = Arc::new(TempDir::new("fctl"));
    let mut daemon = TestDaemon::start(Arc::clone(&dir), "d.sock", Some(10_000));

    assert_ok(
        &daemon.socket,
        Request::SetChannelMode {
            channel_id: "gpu".to_string(),
            mode: Mode::Manual { speed_pct: 55 },
        },
    );
    assert_ok(
        &daemon.socket,
        Request::ApplyChannelPreset {
            channel_id: MOCK_CPU_CHANNEL_ID.to_string(),
            preset: Preset::Balanced,
        },
    );
    assert_ok(
        &daemon.socket,
        Request::SetChannelMode {
            channel_id: MOCK_PUMP_CHANNEL_ID.to_string(),
            mode: Mode::Manual { speed_pct: 65 },
        },
    );
    let before_reset = daemon.status();
    for channel_status in &before_reset.channels {
        assert_ne!(channel_status.mode, Mode::Auto);
        assert_eq!(channel_status.policy, FanControlPolicy::Manual);
    }

    assert_ok(&daemon.socket, Request::ResetAllAuto);
    let auto = daemon.status();
    for channel_status in &auto.channels {
        assert_eq!(channel_status.mode, Mode::Auto);
        assert_eq!(channel_status.config.mode, Mode::Auto);
        assert_eq!(channel_status.target_pct, None);
        assert!(!channel_status.identifying);
        assert!(!channel_status.thermal_override);
        assert_eq!(channel_status.policy, FanControlPolicy::Auto);
    }
    // Preserved curves/settings outside mode stay intact.
    assert_eq!(
        channel(&auto, MOCK_CPU_CHANNEL_ID).config.curve,
        Preset::Balanced.points()
    );
    let on_disk = load_config(&daemon.config).expect("load");
    assert_eq!(on_disk, status_config(&auto));
    assert!(on_disk.channels.iter().all(|c| c.mode == Mode::Auto));

    // Repeated ResetAllAuto is a no-op that does not keep restoring.
    let restores = daemon.restore_count.load(Ordering::SeqCst);
    assert_eq!(restores, 3);
    assert_ok(&daemon.socket, Request::ResetAllAuto);
    assert_eq!(daemon.restore_count.load(Ordering::SeqCst), restores);

    let (before, after) = daemon.stop();
    assert_eq!(before, restores);
    assert_eq!(after, restores + 1);
}

// ---------------------------------------------------------------------------
// Identify pulse
// ---------------------------------------------------------------------------

#[test]
fn identify_channel_pulses_then_auto_reverts_without_overwriting_persisted_mode() {
    let dir = Arc::new(TempDir::new("fctl"));
    // Short poll interval so expiry is observed promptly by the poll loop.
    let mut daemon = TestDaemon::start(Arc::clone(&dir), "d.sock", Some(50));

    // Identify on a channel left in Auto: pulses 80%, does not write disk, and
    // returns to Auto afterwards.
    assert_ok(
        &daemon.socket,
        Request::IdentifyChannel {
            channel_id: MOCK_PUMP_CHANNEL_ID.to_string(),
            duration_s: 1,
        },
    );
    let pulsing = daemon.status();
    let pump = channel(&pulsing, MOCK_PUMP_CHANNEL_ID);
    assert!(pump.identifying);
    assert_eq!(pump.target_pct, Some(80));
    assert_eq!(pump.policy, FanControlPolicy::Manual);
    assert_eq!(pump.mode, Mode::Auto);
    assert_eq!(pump.config.mode, Mode::Auto);
    assert!(
        !daemon.config.exists(),
        "IdentifyChannel must not persist configuration to disk"
    );

    let reverted = daemon.wait_for_status("pump identify pulse to expire", |status| {
        let pump = channel(status, MOCK_PUMP_CHANNEL_ID);
        !pump.identifying && pump.target_pct.is_none() && pump.policy == FanControlPolicy::Auto
    });
    assert_eq!(channel(&reverted, MOCK_PUMP_CHANNEL_ID).mode, Mode::Auto);
    assert!(!daemon.config.exists());

    // Identify in Manual mode: temporary pulse overrides the manual speed, and
    // the persisted Manual mode is restored after expiry.
    assert_ok(
        &daemon.socket,
        Request::SetChannelMode {
            channel_id: MOCK_PUMP_CHANNEL_ID.to_string(),
            mode: Mode::Manual { speed_pct: 55 },
        },
    );
    assert_ok(
        &daemon.socket,
        Request::IdentifyChannel {
            channel_id: MOCK_PUMP_CHANNEL_ID.to_string(),
            duration_s: 1,
        },
    );
    let pulsing = daemon.status();
    let pump = channel(&pulsing, MOCK_PUMP_CHANNEL_ID);
    assert!(pump.identifying);
    assert_eq!(pump.target_pct, Some(80));
    assert_eq!(pump.mode, Mode::Manual { speed_pct: 55 });
    assert_eq!(
        load_config(&daemon.config)
            .unwrap()
            .channel(MOCK_PUMP_CHANNEL_ID)
            .unwrap()
            .mode,
        Mode::Manual { speed_pct: 55 },
        "identify must not overwrite the persisted mode"
    );

    let reverted = daemon.wait_for_status("pump identify pulse to revert to manual", |status| {
        let pump = channel(status, MOCK_PUMP_CHANNEL_ID);
        !pump.identifying && pump.target_pct == Some(55) && pump.policy == FanControlPolicy::Manual
    });
    assert_eq!(
        channel(&reverted, MOCK_PUMP_CHANNEL_ID).mode,
        Mode::Manual { speed_pct: 55 }
    );

    // Identify is cancelled by an explicit mode change.
    assert_ok(
        &daemon.socket,
        Request::IdentifyChannel {
            channel_id: MOCK_PUMP_CHANNEL_ID.to_string(),
            duration_s: 5,
        },
    );
    assert!(channel(&daemon.status(), MOCK_PUMP_CHANNEL_ID).identifying);
    assert_ok(
        &daemon.socket,
        Request::ResetChannelAuto {
            channel_id: MOCK_PUMP_CHANNEL_ID.to_string(),
        },
    );
    let reset = daemon.status();
    let pump = channel(&reset, MOCK_PUMP_CHANNEL_ID);
    assert!(!pump.identifying);
    assert_eq!(pump.mode, Mode::Auto);
    assert_eq!(pump.target_pct, None);
    assert_eq!(pump.policy, FanControlPolicy::Auto);

    // Oversized durations are clamped (accepted rather than rejected).
    assert_ok(
        &daemon.socket,
        Request::IdentifyChannel {
            channel_id: MOCK_CPU_CHANNEL_ID.to_string(),
            duration_s: 250,
        },
    );
    assert!(channel(&daemon.status(), MOCK_CPU_CHANNEL_ID).identifying);

    let (before, after) = daemon.stop();
    let _ = before;
    assert!(after >= 1);
}

// ---------------------------------------------------------------------------
// AIO pump safety floor
// ---------------------------------------------------------------------------

#[test]
fn aio_pump_minimum_floor_is_enforced_through_every_rpc() {
    let dir = Arc::new(TempDir::new("fctl"));
    let mut daemon = TestDaemon::start(Arc::clone(&dir), "d.sock", Some(10_000));
    let pump_id = MOCK_PUMP_CHANNEL_ID;

    // Default pump config already carries the 50% default minimum.
    let initial = daemon.status();
    let pump = channel(&initial, pump_id);
    assert_eq!(pump.role, ChannelRole::AioPump);
    assert_eq!(pump.config.min_speed_pct, 50);
    assert_eq!(pump.config.curve, Preset::PumpQuiet.points());

    // Manual speed below the floor is normalized up to the floor.
    assert_ok(
        &daemon.socket,
        Request::SetChannelMode {
            channel_id: pump_id.to_string(),
            mode: Mode::Manual { speed_pct: 5 },
        },
    );
    let status = daemon.status();
    let pump = channel(&status, pump_id);
    assert_eq!(pump.mode, Mode::Manual { speed_pct: 50 });
    assert_eq!(pump.target_pct, Some(50));
    assert_eq!(pump.policy, FanControlPolicy::Manual);

    // A full config with min_speed_pct below 40 and low curve speeds is
    // normalized to the 40% hardware floor (and both curve floors).
    assert_ok(
        &daemon.socket,
        Request::SetChannelConfig {
            channel_id: pump_id.to_string(),
            config: ChannelConfig {
                id: pump_id.to_string(),
                label: "Pump".to_string(),
                role: ChannelRole::AioPump,
                temp_source: TempSource::Cpu,
                mode: Mode::Curve,
                min_speed_pct: 10,
                curve: vec![
                    CurvePoint {
                        temp_c: 30.0,
                        speed_pct: 0,
                    },
                    CurvePoint {
                        temp_c: 80.0,
                        speed_pct: 20,
                    },
                ],
                hysteresis_c: 2.0,
                ramp_step_pct: 5,
            },
        },
    );
    let status = daemon.status();
    let pump = channel(&status, pump_id);
    assert_eq!(pump.config.min_speed_pct, 40);
    assert!(pump.config.curve.iter().all(|p| p.speed_pct >= 40));
    assert_eq!(pump.mode, Mode::Curve);
    assert!(pump.target_pct.unwrap() >= 40);
    assert_eq!(
        load_config(&daemon.config)
            .unwrap()
            .channel(pump_id)
            .unwrap()
            .min_speed_pct,
        40
    );

    // Manual speed below an explicit 40% minimum is clamped up to it.
    assert_ok(
        &daemon.socket,
        Request::SetChannelMode {
            channel_id: pump_id.to_string(),
            mode: Mode::Manual { speed_pct: 1 },
        },
    );
    let status = daemon.status();
    let pump = channel(&status, pump_id);
    assert_eq!(pump.mode, Mode::Manual { speed_pct: 40 });
    assert_eq!(pump.target_pct, Some(40));

    // Presets applied to the pump are floored by min_speed_pct.
    assert_ok(
        &daemon.socket,
        Request::ApplyChannelPreset {
            channel_id: pump_id.to_string(),
            preset: Preset::Quiet,
        },
    );
    let status = daemon.status();
    let pump = channel(&status, pump_id);
    assert_eq!(pump.mode, Mode::Curve);
    assert_eq!(pump.config.curve, Preset::Quiet.points_with_floor(40));
    assert!(pump.config.curve.iter().all(|p| p.speed_pct >= 40));
    assert!(pump.target_pct.unwrap() >= 40);

    // Pump Quiet preset with a 50% minimum clamps its 75% curve to 75.
    assert_ok(
        &daemon.socket,
        Request::ApplyChannelPreset {
            channel_id: pump_id.to_string(),
            preset: Preset::PumpQuiet,
        },
    );
    let status = daemon.status();
    let pump = channel(&status, pump_id);
    assert_eq!(pump.config.curve, Preset::PumpQuiet.points_with_floor(40));

    let (before, after) = daemon.stop();
    assert_eq!(before, 0);
    assert_eq!(after, 1);

    // Keep the compiler honest about the helper used above.
    assert_eq!(MOCK_PUMP_CHANNEL_ID, pump_id);
}

// ---------------------------------------------------------------------------
// v1 -> v2 migration on daemon startup
// ---------------------------------------------------------------------------

#[test]
fn legacy_v1_config_is_migrated_on_daemon_startup_and_disk_is_not_rewritten_until_mutation() {
    let dir = Arc::new(TempDir::new("fctl"));
    fs::create_dir_all(dir.join("state")).expect("create state dir");
    let legacy_text = r#"
mode = "Curve"
hysteresis_c = 3.0
ramp_step_pct = 10
poll_interval_ms = 600

[[curve]]
temp_c = 30.0
speed_pct = 30

[[curve]]
temp_c = 70.0
speed_pct = 100
"#;
    fs::write(dir.join("state/config.toml"), legacy_text).expect("write legacy config");

    let mut daemon = TestDaemon::start(Arc::clone(&dir), "d.sock", Some(10_000));
    let status = daemon.status();
    assert_eq!(status.poll_interval_ms, 600);
    assert_eq!(status.channels.len(), 3);

    // The migrated GPU channel preserves the saved v1 settings verbatim.
    let gpu = channel(&status, "gpu");
    assert_eq!(gpu.id, "gpu");
    assert_eq!(gpu.label, "GPU");
    assert_eq!(gpu.role, ChannelRole::GpuFan);
    assert_eq!(gpu.temp_source, TempSource::Gpu);
    assert_eq!(gpu.mode, Mode::Curve);
    assert_eq!(gpu.config.mode, Mode::Curve);
    assert_eq!(gpu.config.min_speed_pct, 0);
    assert_eq!(
        gpu.config.curve,
        vec![
            CurvePoint {
                temp_c: 30.0,
                speed_pct: 30
            },
            CurvePoint {
                temp_c: 70.0,
                speed_pct: 100
            },
        ]
    );
    assert_eq!(gpu.config.hysteresis_c, 3.0);
    assert_eq!(gpu.config.ramp_step_pct, 10);
    assert!(gpu.target_pct.is_some());
    assert!(gpu.target_pct.unwrap() >= 30);
    assert_eq!(gpu.policy, FanControlPolicy::Manual);
    assert!(!gpu.thermal_override);

    // Newly discovered hwmon channels default to Auto (never take over
    // hardware automatically), with role-appropriate defaults.
    let cpu = channel(&status, MOCK_CPU_CHANNEL_ID);
    assert_eq!(cpu.mode, Mode::Auto);
    assert_eq!(cpu.config.mode, Mode::Auto);
    assert_eq!(cpu.config.temp_source, TempSource::Cpu);
    assert_eq!(cpu.target_pct, None);
    assert_eq!(cpu.policy, FanControlPolicy::Auto);
    let pump = channel(&status, MOCK_PUMP_CHANNEL_ID);
    assert_eq!(pump.mode, Mode::Auto);
    assert_eq!(pump.role, ChannelRole::AioPump);
    assert_eq!(pump.config.min_speed_pct, 50);
    assert_eq!(pump.target_pct, None);
    assert_eq!(pump.policy, FanControlPolicy::Auto);

    // Only the GPU curve was commanded; startup reconciliation leaves the
    // v1 file on disk untouched.
    assert_eq!(daemon.set_speed_count.load(Ordering::SeqCst), 1);
    assert_eq!(daemon.restore_count.load(Ordering::SeqCst), 0);
    assert_eq!(
        fs::read_to_string(dir.join("state/config.toml")).unwrap(),
        legacy_text
    );

    // The first mutation persists the full v2 config with the migrated GPU
    // settings intact.
    assert_ok(
        &daemon.socket,
        Request::SetChannelMode {
            channel_id: MOCK_CPU_CHANNEL_ID.to_string(),
            mode: Mode::Manual { speed_pct: 40 },
        },
    );
    let after = daemon.status();
    let persisted = load_config(&daemon.config).expect("load persisted v2 config");
    assert_eq!(persisted, status_config(&after));
    assert_eq!(persisted.channels.len(), 3);
    assert_eq!(
        persisted.channel("gpu").unwrap().curve,
        vec![
            CurvePoint {
                temp_c: 30.0,
                speed_pct: 30
            },
            CurvePoint {
                temp_c: 70.0,
                speed_pct: 100
            },
        ]
    );
    assert_eq!(persisted.channel("gpu").unwrap().mode, Mode::Curve);
    assert_eq!(
        persisted.channel(MOCK_CPU_CHANNEL_ID).unwrap().mode,
        Mode::Manual { speed_pct: 40 }
    );
    assert_eq!(
        persisted.channel(MOCK_PUMP_CHANNEL_ID).unwrap().mode,
        Mode::Auto
    );

    let (before, after_stop) = daemon.stop();
    assert_eq!(before, 0);
    assert_eq!(after_stop, 1);
}

// ---------------------------------------------------------------------------
// Fail-safe shutdown, restart, corrupted config
// ---------------------------------------------------------------------------

#[test]
fn shutdown_restores_all_channels_removes_socket_and_keeps_persisted_config() {
    let dir = Arc::new(TempDir::new("fctl"));
    let mut daemon = TestDaemon::start(Arc::clone(&dir), "d.sock", Some(10_000));

    assert_ok(
        &daemon.socket,
        Request::SetChannelMode {
            channel_id: "gpu".to_string(),
            mode: Mode::Manual { speed_pct: 70 },
        },
    );
    assert_ok(
        &daemon.socket,
        Request::ApplyChannelPreset {
            channel_id: MOCK_CPU_CHANNEL_ID.to_string(),
            preset: Preset::Balanced,
        },
    );
    assert_ok(
        &daemon.socket,
        Request::SetChannelMode {
            channel_id: MOCK_PUMP_CHANNEL_ID.to_string(),
            mode: Mode::Manual { speed_pct: 65 },
        },
    );
    let before_stop = daemon.status();
    for channel_status in &before_stop.channels {
        assert_eq!(channel_status.policy, FanControlPolicy::Manual);
    }
    let persisted_before = load_config(&daemon.config).expect("load before shutdown");
    assert_eq!(persisted_before, status_config(&before_stop));
    let socket_path = daemon.socket.clone();
    assert!(socket_path.exists());

    let (restores_before_stop, restores_after_stop) = daemon.stop();
    assert_eq!(restores_before_stop, 0);
    assert_eq!(
        restores_after_stop, 1,
        "clean shutdown must trigger restore_all_auto exactly once"
    );
    assert!(!socket_path.exists());
    let persisted_after = load_config(&daemon.config).expect("load after shutdown");
    assert_eq!(persisted_after, persisted_before);
    assert!(send_request(&socket_path, &Request::GetStatus).is_err());
}

#[test]
fn restart_reloads_persisted_config_and_applies_it_at_startup_without_any_rpc() {
    let dir = Arc::new(TempDir::new("fctl"));
    let mut first = TestDaemon::start(Arc::clone(&dir), "d1.sock", Some(10_000));

    let custom_gpu = ChannelConfig {
        id: "gpu".to_string(),
        label: "GPU".to_string(),
        role: ChannelRole::GpuFan,
        temp_source: TempSource::Gpu,
        mode: Mode::Manual { speed_pct: 55 },
        min_speed_pct: 0,
        curve: Preset::Balanced.points(),
        hysteresis_c: 2.5,
        ramp_step_pct: 7,
    };
    assert_ok(
        &first.socket,
        Request::SetChannelConfig {
            channel_id: "gpu".to_string(),
            config: custom_gpu.clone(),
        },
    );
    assert_ok(
        &first.socket,
        Request::SetChannelMode {
            channel_id: MOCK_CPU_CHANNEL_ID.to_string(),
            mode: Mode::Manual { speed_pct: 45 },
        },
    );
    let expected = status_config(&first.status());
    let (_, restored) = first.stop();
    assert_eq!(restored, 1);
    assert!(!first.socket.exists());
    assert!(first.config.exists());

    let mut second = TestDaemon::start(Arc::clone(&dir), "d2.sock", Some(10_000));
    let status = second.status();
    assert_eq!(status_config(&status), expected);
    let gpu = channel(&status, "gpu");
    assert_eq!(gpu.mode, Mode::Manual { speed_pct: 55 });
    assert_eq!(gpu.config, custom_gpu);
    assert_eq!(gpu.target_pct, Some(55));
    assert_eq!(gpu.policy, FanControlPolicy::Manual);
    let cpu = channel(&status, MOCK_CPU_CHANNEL_ID);
    assert_eq!(cpu.mode, Mode::Manual { speed_pct: 45 });
    assert_eq!(cpu.target_pct, Some(45));
    assert_eq!(cpu.policy, FanControlPolicy::Manual);
    let pump = channel(&status, MOCK_PUMP_CHANNEL_ID);
    assert_eq!(pump.mode, Mode::Auto);
    assert_eq!(pump.target_pct, None);
    assert_eq!(pump.policy, FanControlPolicy::Auto);
    assert!(
        second.set_speed_count.load(Ordering::SeqCst) >= 2,
        "startup evaluation should command both persisted manual channels"
    );
    assert_eq!(second.restore_count.load(Ordering::SeqCst), 0);

    let (before_second_stop, after_second_stop) = second.stop();
    assert_eq!(before_second_stop, 0);
    assert_eq!(after_second_stop, 1);
    assert!(!second.socket.exists());
}

#[test]
fn corrupt_config_file_falls_back_to_default_config_and_daemon_still_starts() {
    let dir = Arc::new(TempDir::new("fctl"));
    fs::create_dir_all(dir.join("state")).expect("create state dir");
    fs::write(
        dir.join("state/config.toml"),
        "mode = [this is not valid toml",
    )
    .expect("write corrupt config");

    let mut daemon = TestDaemon::start(Arc::clone(&dir), "d.sock", Some(10_000));
    let status = daemon.status();
    assert_eq!(status.gpu_name, MOCK_GPU_NAME);
    assert_eq!(status.channels.len(), 3);
    assert_eq!(status.channels[0].config, ChannelConfig::default_gpu());
    assert_eq!(status.channels[0].mode, Mode::Auto);
    for channel_status in status.channels.iter().skip(1) {
        assert_eq!(channel_status.mode, Mode::Auto);
    }
    assert_eq!(status.poll_interval_ms, 1000);

    // A subsequent mutation atomically replaces the corrupt file.
    assert_ok(
        &daemon.socket,
        Request::ApplyChannelPreset {
            channel_id: "gpu".to_string(),
            preset: Preset::Quiet,
        },
    );
    let status = daemon.status();
    assert_eq!(
        load_config(&daemon.config).expect("repaired config"),
        status_config(&status)
    );
    assert_eq!(channel(&status, "gpu").mode, Mode::Curve);
    assert_eq!(
        channel(&status, "gpu").config.curve,
        Preset::Quiet.points()
    );
    daemon.stop();
}

// ---------------------------------------------------------------------------
// Socket handling: framing, stale sockets, competing daemons
// ---------------------------------------------------------------------------

#[test]
fn malformed_request_line_returns_error_and_connection_remains_usable() {
    let dir = Arc::new(TempDir::new("fctl"));
    let mut daemon = TestDaemon::start(Arc::clone(&dir), "d.sock", Some(10_000));

    let stream = UnixStream::connect(&daemon.socket).expect("connect raw");
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .expect("set timeout");
    let mut writer = stream.try_clone().expect("clone stream");
    let mut reader = BufReader::new(stream);

    // 1. Garbage line -> Error response, connection stays open.
    writer.write_all(b"this is not json\n").unwrap();
    writer.flush().unwrap();
    let mut line = String::new();
    reader.read_line(&mut line).expect("read error response");
    match serde_json::from_str::<Response>(line.trim()).expect("decode error response") {
        Response::Error(message) => assert!(message.contains("invalid request"), "{message}"),
        other => panic!("expected Error, got {other:?}"),
    }

    // 2. Valid request on the same connection.
    line.clear();
    writer.write_all(b"\"GetStatus\"\n").unwrap();
    writer.flush().unwrap();
    reader.read_line(&mut line).expect("read status response");
    match serde_json::from_str::<Response>(line.trim()).expect("decode status response") {
        Response::Status(status) => assert_eq!(status.gpu_name, MOCK_GPU_NAME),
        other => panic!("expected Status, got {other:?}"),
    }

    // 3. Two pipelined requests in one write get two line-delimited replies.
    line.clear();
    writer
        .write_all(
            b"{\"SetChannelMode\":{\"channel_id\":\"gpu\",\"mode\":{\"Manual\":{\"speed_pct\":35}}}}\n\"GetStatus\"\n",
        )
        .unwrap();
    writer.flush().unwrap();
    reader.read_line(&mut line).expect("read Ok response");
    assert_eq!(
        serde_json::from_str::<Response>(line.trim()).expect("decode Ok"),
        Response::Ok
    );
    line.clear();
    reader.read_line(&mut line).expect("read pipelined status");
    match serde_json::from_str::<Response>(line.trim()).expect("decode status") {
        Response::Status(status) => {
            let gpu = channel(&status, "gpu");
            assert_eq!(gpu.mode, Mode::Manual { speed_pct: 35 });
            assert_eq!(gpu.target_pct, Some(35));
        }
        other => panic!("expected Status, got {other:?}"),
    }

    drop(writer);
    drop(reader);
    assert_eq!(
        channel(&daemon.status(), "gpu").mode,
        Mode::Manual { speed_pct: 35 }
    );
    let (before, after) = daemon.stop();
    assert_eq!(before, 0);
    assert_eq!(after, 1);
}

#[test]
fn stale_socket_from_a_dead_daemon_is_replaced_on_start() {
    let dir = Arc::new(TempDir::new("fctl"));
    let socket = dir.join("d.sock");

    {
        let listener = UnixListener::bind(&socket).expect("bind stale socket");
        drop(listener);
    }
    assert!(socket.exists(), "stale socket file should exist");

    let mut daemon = TestDaemon::start(Arc::clone(&dir), "d.sock", Some(10_000));
    assert_eq!(daemon.status().gpu_name, MOCK_GPU_NAME);
    let (_, after) = daemon.stop();
    assert_eq!(after, 1);
    assert!(!socket.exists());
}

#[test]
fn daemon_refuses_to_bind_over_a_live_daemon_or_a_non_socket_file() {
    let dir = Arc::new(TempDir::new("fctl"));
    let mut live = TestDaemon::start(Arc::clone(&dir), "d.sock", Some(10_000));

    let competing = Daemon::new(
        MockBackend::new(),
        DaemonOptions {
            socket_path: live.socket.clone(),
            config_path: dir.join("state/config.toml"),
            poll_interval_override: Some(10_000),
        },
    );
    let error = competing.run().expect_err("must refuse a live socket");
    assert!(
        matches!(error, DaemonError::Io { .. }),
        "unexpected error: {error}"
    );
    assert!(
        error.to_string().contains("already listening"),
        "unexpected error: {error}"
    );
    assert!(live.socket.exists());
    assert_eq!(live.status().gpu_name, MOCK_GPU_NAME);
    live.stop();

    let plain_file = dir.join("plain.sock");
    fs::write(&plain_file, b"do not delete me").expect("write plain file");
    let on_plain_file = Daemon::new(
        MockBackend::new(),
        DaemonOptions {
            socket_path: plain_file.clone(),
            config_path: dir.join("state/config.toml"),
            poll_interval_override: Some(10_000),
        },
    );
    let error = on_plain_file
        .run()
        .expect_err("must refuse a non-socket path");
    assert!(
        matches!(error, DaemonError::Io { .. }),
        "unexpected error: {error}"
    );
    assert!(
        error.to_string().contains("not a Unix socket"),
        "unexpected error: {error}"
    );
    assert!(plain_file.exists());
    assert_eq!(fs::read(&plain_file).unwrap(), b"do not delete me");
}

#[test]
fn missing_socket_parent_directories_are_created() {
    let dir = Arc::new(TempDir::new("fctl"));
    let socket = dir.join("run/fanctl/d.sock");
    let config = dir.join("state/config.toml");
    let mock = MockBackend::new();
    let restore_count = Arc::clone(&mock.restore_count);
    let daemon = Daemon::new(
        mock,
        DaemonOptions {
            socket_path: socket.clone(),
            config_path: config,
            poll_interval_override: Some(10_000),
        },
    );
    let shutdown = daemon.shutdown_handle();
    let handle = thread::spawn(move || daemon.run());

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if socket.exists() {
            break;
        }
        assert!(Instant::now() < deadline, "socket was never created");
        thread::sleep(Duration::from_millis(10));
    }
    let response = send_request(&socket, &Request::GetStatus).expect("status");
    match response {
        Response::Status(status) => assert_eq!(status.gpu_name, MOCK_GPU_NAME),
        other => panic!("expected Status, got {other:?}"),
    }

    shutdown.store(true, Ordering::SeqCst);
    handle.join().expect("join").expect("run ok");
    assert!(!socket.exists());
    assert_eq!(restore_count.load(Ordering::SeqCst), 1);
}

// ---------------------------------------------------------------------------
// Background polling and rolling history
// ---------------------------------------------------------------------------

#[test]
fn background_polling_records_history_bounded_to_max_samples_per_channel() {
    let dir = Arc::new(TempDir::new("fctl"));
    let mut daemon = TestDaemon::start(Arc::clone(&dir), "d.sock", Some(10));

    let full = daemon.wait_for_status("history to reach capacity", |status| {
        !status.channels.is_empty()
            && status
                .channels
                .iter()
                .all(|channel| channel.history.len() == MAX_HISTORY_SAMPLES)
    });
    assert_eq!(full.channels.len(), 3);
    for channel_status in &full.channels {
        assert_eq!(channel_status.history.len(), MAX_HISTORY_SAMPLES);
        assert!(
            channel_status
                .history
                .windows(2)
                .all(|pair| pair[0].timestamp_s <= pair[1].timestamp_s),
            "history timestamps must be non-decreasing for {}",
            channel_status.id
        );
        for sample in &channel_status.history {
            if channel_status.id == "gpu" {
                assert!(
                    (42.0..=74.0).contains(&sample.temp_c),
                    "sample temp {}",
                    sample.temp_c
                );
                assert!(sample.rpm.is_none());
            } else {
                assert!(
                    (44.0..=78.0).contains(&sample.temp_c),
                    "sample temp {}",
                    sample.temp_c
                );
                assert!(sample.rpm.is_some());
            }
            assert!(sample.fan_pct <= 100);
            assert_eq!(sample.target_pct, None);
        }
    }

    thread::sleep(Duration::from_millis(150));
    let later = daemon.status();
    for channel_status in &later.channels {
        assert_eq!(channel_status.history.len(), MAX_HISTORY_SAMPLES);
    }

    let (_, after) = daemon.stop();
    assert_eq!(after, 1);
}
