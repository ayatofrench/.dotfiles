//! Deterministic mock backend that simulates an NVIDIA GeForce RTX 2070 SUPER
//! with two fans plus an `nct6686` Super-I/O chip exposing a CPU radiator fan
//! (`pwm1`) and an AIO pump (`pwm2`), so the daemon and its RPC surface can be
//! exercised without real hardware.

use std::f32::consts::TAU;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use fanctl_core::{ChannelKind, ChannelRole, FanControlPolicy, GPU_CHANNEL_ID};

use super::{BackendError, ChannelTelemetry, DiscoveredChannel, SystemBackend, SystemTelemetry};

/// GPU name reported by the mock backend.
pub const MOCK_GPU_NAME: &str = "NVIDIA GeForce RTX 2070 SUPER";

/// CPU model name reported by the mock backend.
pub const MOCK_CPU_NAME: &str = "AMD Ryzen 7 7800X3D";

/// Number of simulated GPU fans.
pub const MOCK_NUM_FANS: u32 = 2;

/// Channel ID of the simulated CPU radiator PWM fan.
pub const MOCK_CPU_CHANNEL_ID: &str = "hwmon:nct6686:pwm1";

/// Channel ID of the simulated AIO pump PWM channel.
pub const MOCK_PUMP_CHANNEL_ID: &str = "hwmon:nct6686:pwm2";

/// Phase advance per simulated second (radians): the workload cycle takes about
/// 57 ticks, so even short test runs observe idle, mid-load, and full-load.
const PHASE_STEP_RAD: f32 = 0.11;

/// Auto-mode target percentage for the simulated CPU radiator fan.
const MOCK_CPU_AUTO_TARGET_PCT: f32 = 50.0;

/// Auto-mode target percentage for the simulated AIO pump.
const MOCK_PUMP_AUTO_TARGET_PCT: f32 = 55.0;

/// Index of the simulated CPU radiator channel in the hwmon state arrays.
const CPU_CHANNEL_INDEX: usize = 0;
/// Index of the simulated AIO pump channel in the hwmon state arrays.
const PUMP_CHANNEL_INDEX: usize = 1;

/// Simulated backend with realistic thermal dynamics across GPU, CPU, and
/// motherboard PWM channels.
///
/// Every call to [`SystemBackend::read_telemetry`] advances the simulation by
/// one tick (one simulated second):
///
/// * a sinusoidal workload (`0..=1`) drives power draw (`25..=195 W`) and the
///   P-state (`P8` below 25% load, `P2` below 65%, otherwise `P0`);
/// * GPU fan speeds move toward their target (the manual speed while
///   [`set_channel_speed`](SystemBackend::set_channel_speed) is active,
///   otherwise a temperature-driven automatic curve) with a first-order lag;
/// * GPU temperature relaxes smoothly toward a workload- and airflow-dependent
///   equilibrium and stays within roughly `42..=74 °C`;
/// * CPU `Tctl` oscillates smoothly within `44..=78 °C` (idling near 54 °C);
/// * `pwm1` idles near 1250 RPM and scales up toward 1850 RPM at 100%;
/// * `pwm2` (AIO pump) idles near 2600 RPM and scales up toward 3100 RPM at
///   100%.
///
/// The backend also exposes shared counters so tests can assert that the
/// daemon applied speeds and restored automatic control on shutdown.
#[derive(Debug)]
pub struct MockBackend {
    phase: f32,
    temp_c: f32,
    gpu_fan_speeds_pct: [f32; MOCK_NUM_FANS as usize],
    gpu_applied_speed_pct: Option<u8>,
    gpu_policy: FanControlPolicy,
    power_w: f32,
    pstate: u32,
    cpu_temp_c: f32,
    hwmon_speeds_pct: [f32; 2],
    hwmon_applied_pct: [Option<u8>; 2],
    hwmon_policy: [FanControlPolicy; 2],
    /// Number of restore operations performed (per-channel or full-system).
    pub restore_count: Arc<AtomicUsize>,
    /// Number of times [`SystemBackend::set_channel_speed`] has been called.
    pub set_speed_count: Arc<AtomicUsize>,
}

impl MockBackend {
    /// Creates a mock backend in an Auto-policy state at a moderate idle
    /// temperature.
    pub fn new() -> Self {
        Self {
            phase: 0.0,
            temp_c: 48.0,
            gpu_fan_speeds_pct: [35.0; MOCK_NUM_FANS as usize],
            gpu_applied_speed_pct: None,
            gpu_policy: FanControlPolicy::Auto,
            power_w: 90.0,
            pstate: 2,
            cpu_temp_c: cpu_temp_for_phase(0.0),
            hwmon_speeds_pct: [MOCK_CPU_AUTO_TARGET_PCT, MOCK_PUMP_AUTO_TARGET_PCT],
            hwmon_applied_pct: [None, None],
            hwmon_policy: [FanControlPolicy::Auto, FanControlPolicy::Auto],
            restore_count: Arc::new(AtomicUsize::new(0)),
            set_speed_count: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// Current simulated workload in `0.0..=1.0` for the stored phase.
    fn workload(&self) -> f32 {
        0.5 + 0.5 * self.phase.sin()
    }

    /// GPU fan speed the simulated automatic controller would pick at the
    /// current temperature (off when cool, ~96% at 74 °C).
    fn auto_gpu_fan_target(&self) -> f32 {
        ((self.temp_c - 42.0) * 3.0).clamp(0.0, 100.0)
    }

    /// GPU fan speed the fans are currently trying to reach.
    fn gpu_fan_target(&self) -> f32 {
        match self.gpu_applied_speed_pct {
            Some(speed) => f32::from(speed.min(100)),
            None => self.auto_gpu_fan_target(),
        }
    }

    /// RPM reported for the CPU radiator fan at `speed_pct`.
    fn cpu_rpm(speed_pct: f32) -> u32 {
        (650.0 + 12.0 * speed_pct).round().max(0.0) as u32
    }

    /// RPM reported for the AIO pump at `speed_pct`.
    fn pump_rpm(speed_pct: f32) -> u32 {
        (2000.0 + 11.0 * speed_pct).round().max(0.0) as u32
    }

    /// Advances the simulation by one tick.
    fn advance(&mut self) {
        self.phase += PHASE_STEP_RAD;
        if self.phase > TAU {
            self.phase -= TAU;
        }

        let workload = self.workload();
        self.power_w = 25.0 + workload * 170.0;
        self.pstate = if workload < 0.25 {
            8
        } else if workload < 0.65 {
            2
        } else {
            0
        };

        // GPU fans spool toward their target with a first-order lag. In
        // automatic mode the two fans differ slightly, as real dual-fan cards
        // do.
        let target = self.gpu_fan_target();
        let imbalance = if self.gpu_applied_speed_pct.is_some() {
            0.0
        } else {
            1.5
        };
        let targets = [
            (target - imbalance * 0.5).clamp(0.0, 100.0),
            (target + imbalance * 0.5).clamp(0.0, 100.0),
        ];
        for (speed, target) in self.gpu_fan_speeds_pct.iter_mut().zip(targets) {
            *speed += (target - *speed) * 0.35;
        }

        // Hwmon channels likewise spool toward their manual or automatic target.
        let auto_targets = [MOCK_CPU_AUTO_TARGET_PCT, MOCK_PUMP_AUTO_TARGET_PCT];
        for index in 0..2 {
            let target = match self.hwmon_applied_pct[index] {
                Some(speed) => f32::from(speed.min(100)),
                None => auto_targets[index],
            };
            self.hwmon_speeds_pct[index] += (target - self.hwmon_speeds_pct[index]) * 0.35;
        }

        // Temperature: workload heats the die, airflow cools it. The
        // equilibrium is clamped to the advertised ~42..=74 °C envelope.
        let mean_fan = (self.gpu_fan_speeds_pct[0] + self.gpu_fan_speeds_pct[1]) * 0.5;
        let airflow_cooling = (mean_fan - 40.0) * 0.12;
        let equilibrium = (40.0 + workload * 38.0 - airflow_cooling).clamp(42.0, 74.0);
        self.temp_c += (equilibrium - self.temp_c) * 0.08;
        self.temp_c = self.temp_c.clamp(42.0, 74.0);

        self.cpu_temp_c = cpu_temp_for_phase(self.phase);
    }
}

/// Smooth CPU `Tctl` curve in `44..=78 °C`, starting near 54 °C at phase 0.
///
/// The offset keeps the sinusoid continuous across the `2π` phase wrap.
fn cpu_temp_for_phase(phase: f32) -> f32 {
    (61.0 + 17.0 * (phase - 0.45).sin()).clamp(44.0, 78.0)
}

impl Default for MockBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemBackend for MockBackend {
    fn gpu_name(&self) -> String {
        MOCK_GPU_NAME.to_string()
    }

    fn cpu_name(&self) -> Option<String> {
        Some(MOCK_CPU_NAME.to_string())
    }

    fn discovered_channels(&self) -> Vec<DiscoveredChannel> {
        vec![
            DiscoveredChannel {
                id: GPU_CHANNEL_ID.to_string(),
                default_label: MOCK_GPU_NAME.to_string(),
                kind: ChannelKind::NvidiaGpu,
                default_role: ChannelRole::GpuFan,
            },
            DiscoveredChannel {
                id: MOCK_CPU_CHANNEL_ID.to_string(),
                default_label: "CPU Radiator (PWM 1)".to_string(),
                kind: ChannelKind::HwmonPwm {
                    chip: "nct6686".to_string(),
                    pwm_index: 1,
                },
                default_role: ChannelRole::CpuFan,
            },
            DiscoveredChannel {
                id: MOCK_PUMP_CHANNEL_ID.to_string(),
                default_label: "AIO Pump (PWM 2)".to_string(),
                kind: ChannelKind::HwmonPwm {
                    chip: "nct6686".to_string(),
                    pwm_index: 2,
                },
                default_role: ChannelRole::AioPump,
            },
        ]
    }

    fn read_telemetry(&mut self) -> Result<SystemTelemetry, BackendError> {
        self.advance();
        let gpu_fan_pct = self
            .gpu_fan_speeds_pct
            .iter()
            .map(|speed| speed.round().clamp(0.0, 100.0) as u8)
            .sum::<u8>()
            / (MOCK_NUM_FANS as u8).max(1);

        let cpu_speed = self.hwmon_speeds_pct[CPU_CHANNEL_INDEX];
        let pump_speed = self.hwmon_speeds_pct[PUMP_CHANNEL_INDEX];

        Ok(SystemTelemetry {
            gpu_temp_c: self.temp_c,
            gpu_power_w: self.power_w,
            gpu_pstate: self.pstate,
            cpu_temp_c: Some(self.cpu_temp_c),
            channels: vec![
                ChannelTelemetry {
                    id: GPU_CHANNEL_ID.to_string(),
                    fan_pct: gpu_fan_pct,
                    rpm: None,
                    policy: self.gpu_policy,
                },
                ChannelTelemetry {
                    id: MOCK_CPU_CHANNEL_ID.to_string(),
                    fan_pct: cpu_speed.round().clamp(0.0, 100.0) as u8,
                    rpm: Some(Self::cpu_rpm(cpu_speed)),
                    policy: self.hwmon_policy[CPU_CHANNEL_INDEX],
                },
                ChannelTelemetry {
                    id: MOCK_PUMP_CHANNEL_ID.to_string(),
                    fan_pct: pump_speed.round().clamp(0.0, 100.0) as u8,
                    rpm: Some(Self::pump_rpm(pump_speed)),
                    policy: self.hwmon_policy[PUMP_CHANNEL_INDEX],
                },
            ],
        })
    }

    fn set_channel_speed(&mut self, channel_id: &str, speed_pct: u8) -> Result<(), BackendError> {
        let clamped = speed_pct.min(100);
        match channel_id {
            GPU_CHANNEL_ID => {
                self.gpu_applied_speed_pct = Some(clamped);
                self.gpu_policy = FanControlPolicy::Manual;
            }
            MOCK_CPU_CHANNEL_ID => {
                self.hwmon_applied_pct[CPU_CHANNEL_INDEX] = Some(clamped);
                self.hwmon_policy[CPU_CHANNEL_INDEX] = FanControlPolicy::Manual;
            }
            MOCK_PUMP_CHANNEL_ID => {
                self.hwmon_applied_pct[PUMP_CHANNEL_INDEX] = Some(clamped);
                self.hwmon_policy[PUMP_CHANNEL_INDEX] = FanControlPolicy::Manual;
            }
            other => {
                return Err(BackendError::Driver(format!(
                    "unknown mock channel: {other}"
                )));
            }
        }
        self.set_speed_count.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn restore_channel_auto(&mut self, channel_id: &str) -> Result<(), BackendError> {
        match channel_id {
            GPU_CHANNEL_ID => {
                self.gpu_applied_speed_pct = None;
                self.gpu_policy = FanControlPolicy::Auto;
            }
            MOCK_CPU_CHANNEL_ID => {
                self.hwmon_applied_pct[CPU_CHANNEL_INDEX] = None;
                self.hwmon_policy[CPU_CHANNEL_INDEX] = FanControlPolicy::Auto;
            }
            MOCK_PUMP_CHANNEL_ID => {
                self.hwmon_applied_pct[PUMP_CHANNEL_INDEX] = None;
                self.hwmon_policy[PUMP_CHANNEL_INDEX] = FanControlPolicy::Auto;
            }
            other => {
                return Err(BackendError::Driver(format!(
                    "unknown mock channel: {other}"
                )));
            }
        }
        self.restore_count.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn restore_all_auto(&mut self) -> Result<(), BackendError> {
        self.gpu_applied_speed_pct = None;
        self.gpu_policy = FanControlPolicy::Auto;
        self.hwmon_applied_pct = [None, None];
        self.hwmon_policy = [FanControlPolicy::Auto, FanControlPolicy::Auto];
        self.restore_count.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_reports_expected_identity_and_channels() {
        let mock = MockBackend::new();
        assert_eq!(mock.gpu_name(), "NVIDIA GeForce RTX 2070 SUPER");
        assert_eq!(mock.gpu_name(), MOCK_GPU_NAME);
        assert_eq!(mock.cpu_name().as_deref(), Some(MOCK_CPU_NAME));
        assert_eq!(mock.cpu_name().as_deref(), Some("AMD Ryzen 7 7800X3D"));
        assert_eq!(MOCK_NUM_FANS, 2);

        let channels = mock.discovered_channels();
        assert_eq!(channels.len(), 3);
        assert_eq!(channels[0].id, "gpu");
        assert_eq!(channels[0].default_label, "NVIDIA GeForce RTX 2070 SUPER");
        assert_eq!(channels[0].kind, ChannelKind::NvidiaGpu);
        assert_eq!(channels[0].default_role, ChannelRole::GpuFan);
        assert_eq!(channels[1].id, "hwmon:nct6686:pwm1");
        assert_eq!(channels[1].default_label, "CPU Radiator (PWM 1)");
        assert_eq!(
            channels[1].kind,
            ChannelKind::HwmonPwm {
                chip: "nct6686".to_string(),
                pwm_index: 1
            }
        );
        assert_eq!(channels[1].default_role, ChannelRole::CpuFan);
        assert_eq!(channels[2].id, "hwmon:nct6686:pwm2");
        assert_eq!(channels[2].default_label, "AIO Pump (PWM 2)");
        assert_eq!(
            channels[2].kind,
            ChannelKind::HwmonPwm {
                chip: "nct6686".to_string(),
                pwm_index: 2
            }
        );
        assert_eq!(channels[2].default_role, ChannelRole::AioPump);
    }

    #[test]
    fn telemetry_stays_within_simulated_envelope_and_oscillates() {
        let mut mock = MockBackend::new();
        let mut min_temp = f32::INFINITY;
        let mut max_temp = f32::NEG_INFINITY;
        let mut min_power = f32::INFINITY;
        let mut max_power = f32::NEG_INFINITY;
        let mut min_cpu = f32::INFINITY;
        let mut max_cpu = f32::NEG_INFINITY;
        let mut pstates = std::collections::BTreeSet::new();
        let mut previous_temp = mock.read_telemetry().unwrap().gpu_temp_c;
        let mut previous_cpu = mock.read_telemetry().unwrap().cpu_temp_c.unwrap();

        for _ in 0..600 {
            let telemetry = mock.read_telemetry().unwrap();
            assert!(
                (42.0..=74.0).contains(&telemetry.gpu_temp_c),
                "temperature {} out of range",
                telemetry.gpu_temp_c
            );
            assert!(
                (25.0..=195.0).contains(&telemetry.gpu_power_w),
                "power {} out of range",
                telemetry.gpu_power_w
            );
            assert!(
                (telemetry.gpu_temp_c - previous_temp).abs() <= 2.6,
                "temperature jumped from {previous_temp} to {}",
                telemetry.gpu_temp_c
            );
            previous_temp = telemetry.gpu_temp_c;

            let cpu_temp = telemetry.cpu_temp_c.expect("mock CPU temperature");
            assert!(
                (44.0..=78.0).contains(&cpu_temp),
                "CPU temperature {cpu_temp} out of range"
            );
            assert!(
                (cpu_temp - previous_cpu).abs() <= 2.6,
                "CPU temperature jumped from {previous_cpu} to {cpu_temp}"
            );
            previous_cpu = cpu_temp;

            assert_eq!(telemetry.channels.len(), 3);
            assert_eq!(telemetry.channels[0].id, "gpu");
            assert_eq!(telemetry.channels[1].id, "hwmon:nct6686:pwm1");
            assert_eq!(telemetry.channels[2].id, "hwmon:nct6686:pwm2");
            for channel in &telemetry.channels {
                assert!(channel.fan_pct <= 100);
                assert!(channel.policy == FanControlPolicy::Auto);
            }
            assert!(telemetry.channels[0].rpm.is_none());
            let cpu_rpm = telemetry.channels[1].rpm.unwrap();
            let pump_rpm = telemetry.channels[2].rpm.unwrap();
            assert!((1200..=1300).contains(&cpu_rpm), "cpu rpm {cpu_rpm}");
            assert!((2550..=2650).contains(&pump_rpm), "pump rpm {pump_rpm}");

            min_temp = min_temp.min(telemetry.gpu_temp_c);
            max_temp = max_temp.max(telemetry.gpu_temp_c);
            min_power = min_power.min(telemetry.gpu_power_w);
            max_power = max_power.max(telemetry.gpu_power_w);
            min_cpu = min_cpu.min(cpu_temp);
            max_cpu = max_cpu.max(cpu_temp);
            pstates.insert(telemetry.gpu_pstate);
        }

        assert!(min_temp < 48.0, "min temp {min_temp} should dip below 48°C");
        assert!(max_temp > 68.0, "max temp {max_temp} should exceed 68°C");
        assert!(min_power < 40.0, "min power {min_power} should approach idle");
        assert!(max_power > 180.0, "max power {max_power} should approach full load");
        assert!(min_cpu < 50.0, "min CPU temp {min_cpu} should dip below 50°C");
        assert!(max_cpu > 72.0, "max CPU temp {max_cpu} should exceed 72°C");
        assert_eq!(
            pstates.into_iter().collect::<Vec<_>>(),
            vec![0, 2, 8],
            "simulation should visit P0, P2, and P8"
        );
    }

    #[test]
    fn manual_speed_drives_gpu_fans_and_policy() {
        let mut mock = MockBackend::new();
        mock.set_channel_speed("gpu", 90).unwrap();
        assert_eq!(mock.gpu_policy, FanControlPolicy::Manual);
        assert_eq!(mock.set_speed_count.load(Ordering::SeqCst), 1);

        let mut last = None;
        for _ in 0..30 {
            let telemetry = mock.read_telemetry().unwrap();
            assert_eq!(telemetry.channels[0].policy, FanControlPolicy::Manual);
            assert!(telemetry.channels[0].fan_pct <= 100);
            last = Some(telemetry.channels[0].fan_pct);
        }
        let fan_pct = last.unwrap();
        assert!(
            (86..=90).contains(&fan_pct),
            "GPU fans should converge near 90%, got {fan_pct}"
        );

        // Speed above 100 is clamped, not rejected.
        mock.set_channel_speed("gpu", 250).unwrap();
        let telemetry = mock.read_telemetry().unwrap();
        assert!(telemetry.channels[0].fan_pct <= 100);
        assert_eq!(mock.gpu_applied_speed_pct, Some(100));
        assert_eq!(mock.set_speed_count.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn hwmon_channels_drive_policy_and_scale_rpm() {
        let mut mock = MockBackend::new();
        mock.set_channel_speed("hwmon:nct6686:pwm1", 100).unwrap();
        mock.set_channel_speed("hwmon:nct6686:pwm2", 100).unwrap();
        assert_eq!(mock.set_speed_count.load(Ordering::SeqCst), 2);

        for _ in 0..30 {
            mock.read_telemetry().unwrap();
        }
        let telemetry = mock.read_telemetry().unwrap();
        let cpu = &telemetry.channels[1];
        let pump = &telemetry.channels[2];
        assert_eq!(cpu.policy, FanControlPolicy::Manual);
        assert_eq!(pump.policy, FanControlPolicy::Manual);
        assert_eq!(cpu.fan_pct, 100);
        assert_eq!(pump.fan_pct, 100);
        assert_eq!(cpu.rpm, Some(1850));
        assert_eq!(pump.rpm, Some(3100));

        // Lowering the speed lowers both percentage and RPM.
        mock.set_channel_speed("hwmon:nct6686:pwm1", 20).unwrap();
        mock.set_channel_speed("hwmon:nct6686:pwm2", 20).unwrap();
        for _ in 0..40 {
            mock.read_telemetry().unwrap();
        }
        let telemetry = mock.read_telemetry().unwrap();
        let cpu = &telemetry.channels[1];
        let pump = &telemetry.channels[2];
        assert_eq!(cpu.fan_pct, 20);
        assert_eq!(pump.fan_pct, 20);
        assert_eq!(cpu.rpm, Some(890));
        assert_eq!(pump.rpm, Some(2220));

        // Unknown channels are rejected.
        assert!(mock.set_channel_speed("hwmon:nope:pwm9", 50).is_err());
        assert!(mock.restore_channel_auto("hwmon:nope:pwm9").is_err());
    }

    #[test]
    fn restore_auto_returns_to_driver_policy_and_counts_calls() {
        let mut mock = MockBackend::new();
        let restore_count = mock.restore_count.clone();
        assert_eq!(restore_count.load(Ordering::SeqCst), 0);

        mock.set_channel_speed("gpu", 95).unwrap();
        assert_eq!(mock.gpu_policy, FanControlPolicy::Manual);
        mock.restore_channel_auto("gpu").unwrap();
        assert_eq!(mock.gpu_policy, FanControlPolicy::Auto);
        assert_eq!(restore_count.load(Ordering::SeqCst), 1);
        assert_eq!(mock.gpu_applied_speed_pct, None);

        let telemetry = mock.read_telemetry().unwrap();
        assert_eq!(telemetry.channels[0].policy, FanControlPolicy::Auto);

        // Full restore resets every channel and counts as one restore
        // operation.
        mock.set_channel_speed("hwmon:nct6686:pwm1", 90).unwrap();
        mock.set_channel_speed("hwmon:nct6686:pwm2", 90).unwrap();
        mock.restore_all_auto().unwrap();
        assert_eq!(restore_count.load(Ordering::SeqCst), 2);
        assert_eq!(mock.hwmon_applied_pct, [None, None]);
        let telemetry = mock.read_telemetry().unwrap();
        assert!(telemetry
            .channels
            .iter()
            .all(|channel| channel.policy == FanControlPolicy::Auto));
    }

    #[test]
    fn high_fan_speed_runs_cooler_than_low_fan_speed() {
        let average_temp = |speed: u8| -> f32 {
            let mut mock = MockBackend::new();
            mock.set_channel_speed("gpu", speed).unwrap();
            for _ in 0..40 {
                mock.read_telemetry().unwrap();
            }
            let mut total = 0.0;
            for _ in 0..120 {
                total += mock.read_telemetry().unwrap().gpu_temp_c;
            }
            total / 120.0
        };

        let low = average_temp(10);
        let high = average_temp(100);
        assert!(
            high + 2.0 < low,
            "100% fan ({high:.2}°C) should be noticeably cooler than 10% fan ({low:.2}°C)"
        );
    }

    #[test]
    fn default_mock_matches_new() {
        let from_new = MockBackend::new();
        let from_default = MockBackend::default();
        assert_eq!(from_new.temp_c, from_default.temp_c);
        assert_eq!(from_new.gpu_fan_speeds_pct, from_default.gpu_fan_speeds_pct);
        assert_eq!(from_new.hwmon_speeds_pct, from_default.hwmon_speeds_pct);
        assert_eq!(from_new.gpu_policy, from_default.gpu_policy);
        assert_eq!(from_new.cpu_temp_c, from_default.cpu_temp_c);
    }
}
