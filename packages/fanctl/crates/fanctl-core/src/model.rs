//! Core domain types shared between the daemon, clients, and the on-disk config.

use serde::{Deserialize, Serialize};

use crate::{
    AIO_PUMP_DEFAULT_MIN_SPEED, AIO_PUMP_MIN_SPEED_FLOOR, CPU_THERMAL_OVERRIDE_TEMP_C,
    DEFAULT_HYSTERESIS_C, DEFAULT_POLL_INTERVAL_MS, DEFAULT_RAMP_STEP_PCT, GPU_CHANNEL_ID,
    GPU_THERMAL_OVERRIDE_TEMP_C,
};

/// Smallest temperature allowed in a normalized curve.
const MIN_CURVE_TEMP_C: f32 = 0.0;
/// Largest temperature allowed in a normalized curve.
const MAX_CURVE_TEMP_C: f32 = 110.0;
/// Smallest hysteresis allowed in a normalized config.
const MIN_HYSTERESIS_C: f32 = 0.0;
/// Largest hysteresis allowed in a normalized config.
const MAX_HYSTERESIS_C: f32 = 15.0;
/// Smallest poll interval allowed in a normalized config.
const MIN_POLL_INTERVAL_MS: u64 = 200;
/// Largest poll interval allowed in a normalized config.
const MAX_POLL_INTERVAL_MS: u64 = 10_000;

/// One anchor point of a piecewise-linear fan curve.
///
/// `temp_c` is the relevant temperature in degrees Celsius and `speed_pct` is
/// the commanded fan speed in percent (`0..=100`).
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct CurvePoint {
    /// Temperature in degrees Celsius.
    pub temp_c: f32,
    /// Fan speed in percent (`0..=100`).
    pub speed_pct: u8,
}

/// Temperature sensor used by a channel's curve.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TempSource {
    /// Follow the GPU core temperature.
    #[default]
    Gpu,
    /// Follow the CPU package temperature (`Tctl`/`Tdie`/package sensor).
    Cpu,
    /// Follow whichever of GPU or CPU is hotter.
    MaxCpuGpu,
}

impl TempSource {
    /// All temperature sources, in presentation order.
    pub fn all() -> &'static [TempSource] {
        &[TempSource::Gpu, TempSource::Cpu, TempSource::MaxCpuGpu]
    }

    /// Human-readable label for UI display.
    pub fn label(&self) -> &'static str {
        match self {
            TempSource::Gpu => "GPU",
            TempSource::Cpu => "CPU",
            TempSource::MaxCpuGpu => "Max",
        }
    }

    /// Resolves the temperature to evaluate this source at.
    pub fn effective_temp(
        self,
        gpu_temp_c: Option<f32>,
        cpu_temp_c: Option<f32>,
    ) -> Option<f32> {
        match self {
            TempSource::Gpu => gpu_temp_c,
            TempSource::Cpu => cpu_temp_c,
            TempSource::MaxCpuGpu => match (cpu_temp_c, gpu_temp_c) {
                (Some(cpu), Some(gpu)) => Some(cpu.max(gpu)),
                (Some(cpu), None) => Some(cpu),
                (None, Some(gpu)) => Some(gpu),
                (None, None) => None,
            },
        }
    }

    /// Returns `true` if this source demands the hard thermal safety override.
    ///
    /// GPU-sourced channels trigger at or above
    /// [`GPU_THERMAL_OVERRIDE_TEMP_C`]; CPU-sourced channels trigger at or above
    /// [`CPU_THERMAL_OVERRIDE_TEMP_C`]. A `NaN` reading on a required sensor is
    /// treated as an override so a broken sensor fails safe to full speed.
    pub fn is_thermal_override(
        self,
        gpu_temp_c: Option<f32>,
        cpu_temp_c: Option<f32>,
    ) -> bool {
        fn hot(temp_c: Option<f32>, threshold_c: f32) -> bool {
            // Non-finite readings (NaN/infinities) fail safe to the override.
            temp_c.is_some_and(|temp| !temp.is_finite() || temp >= threshold_c)
        }
        match self {
            TempSource::Gpu => hot(gpu_temp_c, GPU_THERMAL_OVERRIDE_TEMP_C),
            TempSource::Cpu => hot(cpu_temp_c, CPU_THERMAL_OVERRIDE_TEMP_C),
            TempSource::MaxCpuGpu => {
                hot(gpu_temp_c, GPU_THERMAL_OVERRIDE_TEMP_C)
                    || hot(cpu_temp_c, CPU_THERMAL_OVERRIDE_TEMP_C)
            }
        }
    }

    /// Temperature threshold (in degrees Celsius) at which the hard thermal
    /// override fires for this source.
    pub fn safety_threshold_c(self) -> f32 {
        match self {
            TempSource::Gpu => GPU_THERMAL_OVERRIDE_TEMP_C,
            TempSource::Cpu => CPU_THERMAL_OVERRIDE_TEMP_C,
            TempSource::MaxCpuGpu => GPU_THERMAL_OVERRIDE_TEMP_C,
        }
    }
}

/// Built-in fan curve presets.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Preset {
    /// Zero-RPM idle: fans stay off until the GPU warms up, then ramp steeply.
    ZeroRpm,
    /// Prioritize low noise.
    Quiet,
    /// Balanced noise and cooling.
    Balanced,
    /// Prioritize cooling over noise.
    Aggressive,
    /// Constant 75% curve for AIO pumps.
    PumpQuiet,
}

impl Preset {
    /// All presets, in presentation order (quietest to most aggressive).
    pub fn all() -> &'static [Preset] {
        &[
            Preset::ZeroRpm,
            Preset::Quiet,
            Preset::Balanced,
            Preset::Aggressive,
            Preset::PumpQuiet,
        ]
    }

    /// Human-readable label for UI display.
    pub fn label(&self) -> &'static str {
        match self {
            Preset::ZeroRpm => "Zero-RPM",
            Preset::Quiet => "Quiet",
            Preset::Balanced => "Balanced",
            Preset::Aggressive => "Aggressive",
            Preset::PumpQuiet => "Pump Quiet",
        }
    }

    /// Curve anchor points for this preset, sorted by ascending temperature.
    pub fn points(&self) -> Vec<CurvePoint> {
        let raw: &[(f32, u8)] = match self {
            Preset::ZeroRpm => &[
                (30.0, 0),
                (48.0, 0),
                (55.0, 30),
                (65.0, 50),
                (75.0, 75),
                (82.0, 100),
            ],
            Preset::Quiet => &[(30.0, 20), (50.0, 30), (65.0, 45), (75.0, 65), (83.0, 100)],
            Preset::Balanced => &[(30.0, 25), (45.0, 35), (60.0, 55), (72.0, 75), (82.0, 100)],
            Preset::Aggressive => &[(30.0, 35), (45.0, 50), (58.0, 70), (70.0, 90), (80.0, 100)],
            Preset::PumpQuiet => &[(30.0, 75), (80.0, 75)],
        };
        raw.iter()
            .map(|&(temp_c, speed_pct)| CurvePoint { temp_c, speed_pct })
            .collect()
    }

    /// Curve anchor points with every point's speed raised to at least
    /// `min_speed_pct` (clamped to `0..=100`).
    pub fn points_with_floor(&self, min_speed_pct: u8) -> Vec<CurvePoint> {
        let floor = min_speed_pct.min(100);
        self.points()
            .into_iter()
            .map(|point| CurvePoint {
                speed_pct: point.speed_pct.clamp(floor, 100),
                ..point
            })
            .collect()
    }
}

/// How the daemon drives a channel's fans.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Mode {
    /// Leave fan control to the hardware's built-in automatic policy.
    #[default]
    Auto,
    /// Follow [`ChannelConfig::curve`] with hysteresis and ramp smoothing.
    Curve,
    /// Hold a fixed fan speed (subject to ramp smoothing and thermal override).
    Manual {
        /// Requested fan speed in percent (`0..=100`).
        speed_pct: u8,
    },
}

/// Fan control policy reported by the driver/hardware.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FanControlPolicy {
    /// Driver-managed automatic fan control.
    Auto,
    /// Software-managed manual fan control.
    Manual,
    /// Any other (or unavailable) driver-reported policy value.
    Unknown(u32),
}

/// Hardware kind of a fan channel.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Hash)]
pub enum ChannelKind {
    /// Fans controlled through NVIDIA Management Library (NVML).
    NvidiaGpu,
    /// A PWM channel exposed by a Linux `hwmon` chip.
    HwmonPwm {
        /// `hwmon` chip name (for example `"nct6686"`).
        chip: String,
        /// PWM index (`N` in `pwm{N}`).
        pwm_index: u8,
    },
}

/// Semantic role of a channel, used for safety floors and default curves.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ChannelRole {
    /// Fan(s) on the GPU.
    GpuFan,
    /// Fan(s) on a CPU cooler/radiator.
    CpuFan,
    /// General case fan.
    #[default]
    CaseFan,
    /// Liquid-cooling AIO pump.
    AioPump,
}

impl ChannelRole {
    /// Human-readable label for UI display.
    pub fn label(&self) -> &'static str {
        match self {
            ChannelRole::GpuFan => "GPU Fan",
            ChannelRole::CpuFan => "CPU Fan",
            ChannelRole::CaseFan => "Case Fan",
            ChannelRole::AioPump => "AIO Pump",
        }
    }

    /// Effective minimum speed floor (in percent) enforced for this role.
    ///
    /// AIO pumps are always kept at or above [`AIO_PUMP_MIN_SPEED_FLOOR`];
    /// every other role is clamped to `0..=100`.
    pub fn enforced_min_speed(self, min_speed_pct: u8) -> u8 {
        match self {
            ChannelRole::AioPump => min_speed_pct.clamp(AIO_PUMP_MIN_SPEED_FLOOR, 100),
            _ => min_speed_pct.min(100),
        }
    }

    /// Default minimum speed for a newly discovered channel of this role.
    pub fn default_min_speed(self) -> u8 {
        match self {
            ChannelRole::AioPump => AIO_PUMP_DEFAULT_MIN_SPEED,
            _ => 0,
        }
    }
}

/// Complete configuration for one fan channel.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct ChannelConfig {
    /// Stable channel identifier (for example `"gpu"` or
    /// `"hwmon:nct6686:pwm1"`).
    pub id: String,
    /// Human-readable label for UI display.
    pub label: String,
    /// Semantic role of the channel.
    pub role: ChannelRole,
    /// Temperature source used by the curve and thermal safety override.
    pub temp_source: TempSource,
    /// Active control mode.
    pub mode: Mode,
    /// Minimum fan speed floor in percent (subject to the role's safety floor).
    pub min_speed_pct: u8,
    /// Fan curve anchor points (sorted by ascending `temp_c` after
    /// normalization).
    pub curve: Vec<CurvePoint>,
    /// Temperature hysteresis in degrees Celsius for [`Mode::Curve`].
    pub hysteresis_c: f32,
    /// Maximum fan-speed change per tick in percentage points (`0` disables
    /// ramp smoothing).
    pub ramp_step_pct: u8,
}

impl Default for ChannelConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            label: String::new(),
            role: ChannelRole::default(),
            temp_source: TempSource::default(),
            mode: Mode::Auto,
            min_speed_pct: 0,
            curve: Preset::ZeroRpm.points(),
            hysteresis_c: DEFAULT_HYSTERESIS_C,
            ramp_step_pct: DEFAULT_RAMP_STEP_PCT,
        }
    }
}

impl ChannelConfig {
    /// Default configuration for the primary GPU fan channel.
    pub fn default_gpu() -> Self {
        Self {
            id: GPU_CHANNEL_ID.to_string(),
            label: "GPU".to_string(),
            role: ChannelRole::GpuFan,
            temp_source: TempSource::Gpu,
            mode: Mode::Auto,
            min_speed_pct: 0,
            curve: Preset::ZeroRpm.points(),
            hysteresis_c: DEFAULT_HYSTERESIS_C,
            ramp_step_pct: DEFAULT_RAMP_STEP_PCT,
        }
    }

    /// Default configuration for a newly discovered non-GPU hardware channel.
    ///
    /// Newly discovered channels always start in [`Mode::Auto`] so the daemon
    /// never takes over control of hardware the user has not configured.
    pub fn default_hwmon(
        id: impl Into<String>,
        label: impl Into<String>,
        role: ChannelRole,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            role,
            temp_source: TempSource::Cpu,
            mode: Mode::Auto,
            min_speed_pct: role.default_min_speed(),
            curve: if role == ChannelRole::AioPump {
                Preset::PumpQuiet.points()
            } else {
                Preset::Quiet.points()
            },
            hysteresis_c: DEFAULT_HYSTERESIS_C,
            ramp_step_pct: DEFAULT_RAMP_STEP_PCT,
        }
    }

    /// Returns a copy coerced into the valid domain.
    ///
    /// * `min_speed_pct` is clamped by the role's safety floor;
    /// * curve points with non-finite temperatures are dropped, temperatures
    ///   are clamped to `0.0..=110.0`, speeds are clamped to
    ///   `min_speed_pct..=100`, and the curve is sorted by ascending
    ///   temperature;
    /// * an empty curve falls back to a role-appropriate preset with the
    ///   minimum-speed floor applied;
    /// * `hysteresis_c` is clamped to `0.0..=15.0` (non-finite values fall back
    ///   to the default);
    /// * a manual speed is clamped to `min_speed_pct..=100`;
    /// * an empty label falls back to the channel's `id`.
    pub fn normalized(self) -> Self {
        let Self {
            id,
            label,
            role,
            temp_source,
            mode,
            min_speed_pct,
            curve,
            hysteresis_c,
            ramp_step_pct,
        } = self;

        let min_speed_pct = role.enforced_min_speed(min_speed_pct);

        let mut points: Vec<CurvePoint> = curve
            .into_iter()
            .filter(|point| point.temp_c.is_finite())
            .map(|point| CurvePoint {
                temp_c: point.temp_c.clamp(MIN_CURVE_TEMP_C, MAX_CURVE_TEMP_C),
                speed_pct: point.speed_pct.clamp(min_speed_pct, 100),
            })
            .collect();
        points.sort_by(|a, b| a.temp_c.total_cmp(&b.temp_c));
        if points.is_empty() {
            points = if role == ChannelRole::AioPump {
                Preset::PumpQuiet.points_with_floor(min_speed_pct)
            } else {
                Preset::ZeroRpm.points_with_floor(min_speed_pct)
            };
        }

        let hysteresis_c = if hysteresis_c.is_finite() {
            hysteresis_c.clamp(MIN_HYSTERESIS_C, MAX_HYSTERESIS_C)
        } else {
            DEFAULT_HYSTERESIS_C
        };

        let mode = match mode {
            Mode::Manual { speed_pct } => Mode::Manual {
                speed_pct: speed_pct.clamp(min_speed_pct, 100),
            },
            other => other,
        };

        let label = if label.trim().is_empty() {
            id.clone()
        } else {
            label
        };

        Self {
            id,
            label,
            role,
            temp_source,
            mode,
            min_speed_pct,
            curve: points,
            hysteresis_c,
            ramp_step_pct,
        }
    }

    /// Checks that this channel configuration is already within the valid
    /// domain (i.e. it would survive [`ChannelConfig::normalized`] unchanged).
    ///
    /// # Errors
    ///
    /// Returns a human-readable description of the first constraint violated.
    pub fn validate(&self) -> Result<(), String> {
        if self.id.trim().is_empty() {
            return Err("channel id must not be empty".to_string());
        }
        if self.min_speed_pct > 100 {
            return Err(format!(
                "channel {}: minimum speed {}% exceeds 100%",
                self.id, self.min_speed_pct
            ));
        }
        if self.role == ChannelRole::AioPump && self.min_speed_pct < AIO_PUMP_MIN_SPEED_FLOOR {
            return Err(format!(
                "channel {}: AIO pump minimum speed {}% is below the {}% safety floor",
                self.id, self.min_speed_pct, AIO_PUMP_MIN_SPEED_FLOOR
            ));
        }
        if self.curve.is_empty() {
            return Err(format!(
                "channel {}: fan curve must contain at least one point",
                self.id
            ));
        }
        let mut previous_temp: Option<f32> = None;
        for (index, point) in self.curve.iter().enumerate() {
            if !point.temp_c.is_finite() {
                return Err(format!(
                    "channel {}: curve point {index}: temperature must be finite",
                    self.id
                ));
            }
            if !(MIN_CURVE_TEMP_C..=MAX_CURVE_TEMP_C).contains(&point.temp_c) {
                return Err(format!(
                    "channel {}: curve point {index}: temperature {:.1}°C is outside {:.0}..={:.0}°C",
                    self.id, point.temp_c, MIN_CURVE_TEMP_C, MAX_CURVE_TEMP_C
                ));
            }
            if point.speed_pct < self.min_speed_pct {
                return Err(format!(
                    "channel {}: curve point {index}: speed {}% is below minimum {}%",
                    self.id, point.speed_pct, self.min_speed_pct
                ));
            }
            if point.speed_pct > 100 {
                return Err(format!(
                    "channel {}: curve point {index}: speed {}% exceeds 100%",
                    self.id, point.speed_pct
                ));
            }
            if let Some(previous) = previous_temp
                && point.temp_c < previous
            {
                return Err(format!(
                    "channel {}: curve point {index}: temperatures must be sorted in non-decreasing order",
                    self.id
                ));
            }
            previous_temp = Some(point.temp_c);
        }
        if !self.hysteresis_c.is_finite()
            || !(MIN_HYSTERESIS_C..=MAX_HYSTERESIS_C).contains(&self.hysteresis_c)
        {
            return Err(format!(
                "channel {}: hysteresis {:.2}°C is outside {:.0}..={:.0}°C",
                self.id, self.hysteresis_c, MIN_HYSTERESIS_C, MAX_HYSTERESIS_C
            ));
        }
        if let Mode::Manual { speed_pct } = self.mode {
            if speed_pct > 100 {
                return Err(format!(
                    "channel {}: manual fan speed {speed_pct}% exceeds 100%",
                    self.id
                ));
            }
            if speed_pct < self.min_speed_pct {
                return Err(format!(
                    "channel {}: manual fan speed {speed_pct}% is below minimum {}%",
                    self.id, self.min_speed_pct
                ));
            }
        }
        Ok(())
    }
}

/// Complete, serializable multi-channel fan control configuration.
///
/// `FanConfig::default()` has the default poll interval and a single GPU
/// channel in [`Mode::Auto`]. Use [`FanConfig::normalized`] to coerce
/// arbitrary/deserialized values into a valid configuration.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct FanConfig {
    /// Telemetry/control polling interval in milliseconds.
    pub poll_interval_ms: u64,
    /// Per-channel configurations.
    pub channels: Vec<ChannelConfig>,
}

impl Default for FanConfig {
    fn default() -> Self {
        Self {
            poll_interval_ms: DEFAULT_POLL_INTERVAL_MS,
            channels: vec![ChannelConfig::default_gpu()],
        }
    }
}

impl FanConfig {
    /// Returns a copy coerced into the valid domain:
    ///
    /// * `poll_interval_ms` is clamped to `200..=10_000`;
    /// * every channel is normalized;
    /// * duplicate channel IDs are removed, keeping the last occurrence and
    ///   preserving the surviving order;
    /// * an empty channel list falls back to the default GPU channel.
    pub fn normalized(self) -> Self {
        let poll_interval_ms = self
            .poll_interval_ms
            .clamp(MIN_POLL_INTERVAL_MS, MAX_POLL_INTERVAL_MS);

        let channels: Vec<ChannelConfig> = self
            .channels
            .into_iter()
            .map(ChannelConfig::normalized)
            .collect();

        let mut seen = std::collections::HashSet::new();
        let mut deduped_reversed = Vec::with_capacity(channels.len());
        for channel in channels.into_iter().rev() {
            if seen.insert(channel.id.clone()) {
                deduped_reversed.push(channel);
            }
        }
        deduped_reversed.reverse();
        let mut channels = deduped_reversed;

        if channels.is_empty() {
            channels.push(ChannelConfig::default_gpu());
        }

        Self {
            poll_interval_ms,
            channels,
        }
    }

    /// Checks that this configuration is already within the valid domain
    /// (i.e. it would survive [`FanConfig::normalized`] unchanged).
    ///
    /// # Errors
    ///
    /// Returns a human-readable description of the first constraint violated.
    pub fn validate(&self) -> Result<(), String> {
        if !(MIN_POLL_INTERVAL_MS..=MAX_POLL_INTERVAL_MS).contains(&self.poll_interval_ms) {
            return Err(format!(
                "poll interval {} ms is outside {}..={} ms",
                self.poll_interval_ms, MIN_POLL_INTERVAL_MS, MAX_POLL_INTERVAL_MS
            ));
        }
        if self.channels.is_empty() {
            return Err("configuration must contain at least one channel".to_string());
        }
        let mut seen = std::collections::HashSet::new();
        for channel in &self.channels {
            if !seen.insert(channel.id.as_str()) {
                return Err(format!("duplicate channel id: {}", channel.id));
            }
            channel.validate()?;
        }
        Ok(())
    }

    /// Returns the channel with `id`, if present.
    pub fn channel(&self, id: &str) -> Option<&ChannelConfig> {
        self.channels.iter().find(|channel| channel.id == id)
    }

    /// Returns a mutable reference to the channel with `id`, if present.
    pub fn channel_mut(&mut self, id: &str) -> Option<&mut ChannelConfig> {
        self.channels.iter_mut().find(|channel| channel.id == id)
    }

    /// Inserts `cfg` at the end of the channel list, replacing an existing
    /// channel with the same ID in place.
    pub fn upsert_channel(&mut self, cfg: ChannelConfig) {
        if let Some(existing) = self.channel_mut(&cfg.id) {
            *existing = cfg;
        } else {
            self.channels.push(cfg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AIO_PUMP_DEFAULT_MIN_SPEED, AIO_PUMP_MIN_SPEED_FLOOR, GPU_CHANNEL_ID,
        GPU_THERMAL_OVERRIDE_TEMP_C, CPU_THERMAL_OVERRIDE_TEMP_C, THERMAL_OVERRIDE_TEMP_C,
        interpolate_curve,
    };

    #[test]
    fn preset_all_returns_five_distinct_presets_in_order() {
        assert_eq!(
            Preset::all(),
            &[
                Preset::ZeroRpm,
                Preset::Quiet,
                Preset::Balanced,
                Preset::Aggressive,
                Preset::PumpQuiet,
            ]
        );
    }

    #[test]
    fn preset_labels_match_spec() {
        assert_eq!(Preset::ZeroRpm.label(), "Zero-RPM");
        assert_eq!(Preset::Quiet.label(), "Quiet");
        assert_eq!(Preset::Balanced.label(), "Balanced");
        assert_eq!(Preset::Aggressive.label(), "Aggressive");
        assert_eq!(Preset::PumpQuiet.label(), "Pump Quiet");
    }

    #[test]
    fn preset_points_are_exact() {
        let zero_rpm = Preset::ZeroRpm.points();
        assert_eq!(
            zero_rpm,
            vec![
                CurvePoint {
                    temp_c: 30.0,
                    speed_pct: 0
                },
                CurvePoint {
                    temp_c: 48.0,
                    speed_pct: 0
                },
                CurvePoint {
                    temp_c: 55.0,
                    speed_pct: 30
                },
                CurvePoint {
                    temp_c: 65.0,
                    speed_pct: 50
                },
                CurvePoint {
                    temp_c: 75.0,
                    speed_pct: 75
                },
                CurvePoint {
                    temp_c: 82.0,
                    speed_pct: 100
                },
            ]
        );
        assert_eq!(
            Preset::Quiet.points(),
            vec![
                CurvePoint {
                    temp_c: 30.0,
                    speed_pct: 20
                },
                CurvePoint {
                    temp_c: 50.0,
                    speed_pct: 30
                },
                CurvePoint {
                    temp_c: 65.0,
                    speed_pct: 45
                },
                CurvePoint {
                    temp_c: 75.0,
                    speed_pct: 65
                },
                CurvePoint {
                    temp_c: 83.0,
                    speed_pct: 100
                },
            ]
        );
        assert_eq!(
            Preset::Balanced.points(),
            vec![
                CurvePoint {
                    temp_c: 30.0,
                    speed_pct: 25
                },
                CurvePoint {
                    temp_c: 45.0,
                    speed_pct: 35
                },
                CurvePoint {
                    temp_c: 60.0,
                    speed_pct: 55
                },
                CurvePoint {
                    temp_c: 72.0,
                    speed_pct: 75
                },
                CurvePoint {
                    temp_c: 82.0,
                    speed_pct: 100
                },
            ]
        );
        assert_eq!(
            Preset::Aggressive.points(),
            vec![
                CurvePoint {
                    temp_c: 30.0,
                    speed_pct: 35
                },
                CurvePoint {
                    temp_c: 45.0,
                    speed_pct: 50
                },
                CurvePoint {
                    temp_c: 58.0,
                    speed_pct: 70
                },
                CurvePoint {
                    temp_c: 70.0,
                    speed_pct: 90
                },
                CurvePoint {
                    temp_c: 80.0,
                    speed_pct: 100
                },
            ]
        );
        assert_eq!(
            Preset::PumpQuiet.points(),
            vec![
                CurvePoint {
                    temp_c: 30.0,
                    speed_pct: 75
                },
                CurvePoint {
                    temp_c: 80.0,
                    speed_pct: 75
                },
            ]
        );
    }

    #[test]
    fn points_with_floor_clamps_every_speed() {
        let quiet = Preset::Quiet.points_with_floor(50);
        assert_eq!(
            quiet,
            vec![
                CurvePoint {
                    temp_c: 30.0,
                    speed_pct: 50
                },
                CurvePoint {
                    temp_c: 50.0,
                    speed_pct: 50
                },
                CurvePoint {
                    temp_c: 65.0,
                    speed_pct: 50
                },
                CurvePoint {
                    temp_c: 75.0,
                    speed_pct: 65
                },
                CurvePoint {
                    temp_c: 83.0,
                    speed_pct: 100
                },
            ]
        );
        assert_eq!(
            Preset::Quiet.points_with_floor(250),
            vec![
                CurvePoint {
                    temp_c: 30.0,
                    speed_pct: 100
                },
                CurvePoint {
                    temp_c: 50.0,
                    speed_pct: 100
                },
                CurvePoint {
                    temp_c: 65.0,
                    speed_pct: 100
                },
                CurvePoint {
                    temp_c: 75.0,
                    speed_pct: 100
                },
                CurvePoint {
                    temp_c: 83.0,
                    speed_pct: 100
                },
            ]
        );
    }

    #[test]
    fn all_presets_are_monotonic_and_valid() {
        for &preset in Preset::all() {
            let points = preset.points();
            assert!(!points.is_empty(), "{preset:?} must not be empty");
            for pair in points.windows(2) {
                assert!(
                    pair[0].temp_c <= pair[1].temp_c,
                    "{preset:?}: temperatures must be non-decreasing"
                );
                assert!(
                    pair[0].speed_pct <= pair[1].speed_pct,
                    "{preset:?}: speeds must be non-decreasing"
                );
            }
            for point in &points {
                assert!((0.0..=110.0).contains(&point.temp_c));
                assert!(point.speed_pct <= 100);
            }
            // The preset curve is fully below the thermal override threshold so
            // the curve itself can reach its top speed.
            assert!(points.last().unwrap().temp_c < THERMAL_OVERRIDE_TEMP_C);

            let channel = ChannelConfig {
                mode: Mode::Curve,
                curve: points.clone(),
                ..ChannelConfig::default_gpu()
            };
            let config = FanConfig {
                poll_interval_ms: 1000,
                channels: vec![channel.clone()],
            };
            assert_eq!(
                channel.clone().normalized(),
                channel,
                "{preset:?} must already be normalized"
            );
            assert_eq!(config.clone().normalized(), config);
            assert!(
                config.validate().is_ok(),
                "{preset:?} must validate: {:?}",
                config.validate()
            );
        }
    }

    #[test]
    fn zero_rpm_preset_is_off_when_cool_and_full_when_hot() {
        let points = Preset::ZeroRpm.points();
        for temp in [-20.0, 30.0, 40.0, 48.0] {
            assert_eq!(interpolate_curve(&points, temp), 0, "at {temp}°C");
        }
        for temp in [82.0, 90.0, 120.0] {
            assert_eq!(interpolate_curve(&points, temp), 100, "at {temp}°C");
        }
        let mut previous = 0;
        for temp in 49..=82 {
            let speed = interpolate_curve(&points, temp as f32);
            assert!(
                speed >= previous,
                "speed must be non-decreasing at {temp}°C"
            );
            previous = speed;
        }
    }

    #[test]
    fn temp_source_labels_effective_temps_and_overrides() {
        assert_eq!(
            TempSource::all(),
            &[TempSource::Gpu, TempSource::Cpu, TempSource::MaxCpuGpu]
        );
        assert_eq!(TempSource::Gpu.label(), "GPU");
        assert_eq!(TempSource::Cpu.label(), "CPU");
        assert_eq!(TempSource::MaxCpuGpu.label(), "Max");
        assert_eq!(TempSource::default(), TempSource::Gpu);

        assert_eq!(TempSource::Gpu.effective_temp(Some(50.0), Some(60.0)), Some(50.0));
        assert_eq!(TempSource::Cpu.effective_temp(Some(50.0), Some(60.0)), Some(60.0));
        assert_eq!(TempSource::MaxCpuGpu.effective_temp(Some(50.0), Some(60.0)), Some(60.0));
        assert_eq!(TempSource::MaxCpuGpu.effective_temp(Some(70.0), Some(60.0)), Some(70.0));
        assert_eq!(TempSource::MaxCpuGpu.effective_temp(Some(70.0), None), Some(70.0));
        assert_eq!(TempSource::MaxCpuGpu.effective_temp(None, Some(60.0)), Some(60.0));
        assert_eq!(TempSource::MaxCpuGpu.effective_temp(None, None), None);
        assert_eq!(TempSource::Cpu.effective_temp(Some(50.0), None), None);

        assert_eq!(TempSource::Gpu.safety_threshold_c(), GPU_THERMAL_OVERRIDE_TEMP_C);
        assert_eq!(TempSource::Cpu.safety_threshold_c(), CPU_THERMAL_OVERRIDE_TEMP_C);
        assert_eq!(
            TempSource::MaxCpuGpu.safety_threshold_c(),
            GPU_THERMAL_OVERRIDE_TEMP_C
        );

        // GPU source triggers at 85°C GPU only.
        assert!(!TempSource::Gpu.is_thermal_override(Some(84.9), Some(95.0)));
        assert!(TempSource::Gpu.is_thermal_override(Some(85.0), Some(60.0)));
        // CPU source triggers at 95°C CPU only.
        assert!(!TempSource::Cpu.is_thermal_override(Some(95.0), Some(94.9)));
        assert!(TempSource::Cpu.is_thermal_override(Some(60.0), Some(95.0)));
        // Max source triggers if either threshold is reached.
        assert!(TempSource::MaxCpuGpu.is_thermal_override(Some(85.0), Some(60.0)));
        assert!(!TempSource::MaxCpuGpu.is_thermal_override(Some(84.9), Some(94.9)));
        assert!(TempSource::MaxCpuGpu.is_thermal_override(Some(60.0), Some(95.0)));
        // NaN on a required sensor fails safe.
        assert!(TempSource::Gpu.is_thermal_override(Some(f32::NAN), None));
        assert!(TempSource::Cpu.is_thermal_override(None, Some(f32::NAN)));
        assert!(TempSource::MaxCpuGpu.is_thermal_override(None, Some(f32::NAN)));
        // Missing sensor does not trigger by itself.
        assert!(!TempSource::Gpu.is_thermal_override(None, Some(99.0)));
        assert!(!TempSource::Cpu.is_thermal_override(Some(99.0), None));
    }

    #[test]
    fn channel_role_labels_floor_and_defaults() {
        assert_eq!(ChannelRole::default(), ChannelRole::CaseFan);
        assert_eq!(ChannelRole::GpuFan.label(), "GPU Fan");
        assert_eq!(ChannelRole::CpuFan.label(), "CPU Fan");
        assert_eq!(ChannelRole::CaseFan.label(), "Case Fan");
        assert_eq!(ChannelRole::AioPump.label(), "AIO Pump");

        assert_eq!(ChannelRole::AioPump.enforced_min_speed(0), AIO_PUMP_MIN_SPEED_FLOOR);
        assert_eq!(ChannelRole::AioPump.enforced_min_speed(39), 40);
        assert_eq!(ChannelRole::AioPump.enforced_min_speed(50), 50);
        assert_eq!(ChannelRole::AioPump.enforced_min_speed(150), 100);
        assert_eq!(ChannelRole::GpuFan.enforced_min_speed(30), 30);
        assert_eq!(ChannelRole::CpuFan.enforced_min_speed(250), 100);

        assert_eq!(
            ChannelRole::AioPump.default_min_speed(),
            AIO_PUMP_DEFAULT_MIN_SPEED
        );
        assert_eq!(ChannelRole::CpuFan.default_min_speed(), 0);
        assert_eq!(ChannelRole::CaseFan.default_min_speed(), 0);
        assert_eq!(ChannelRole::GpuFan.default_min_speed(), 0);
    }

    #[test]
    fn default_config_and_channel_constructors_match_spec() {
        let gpu = ChannelConfig::default_gpu();
        assert_eq!(gpu.id, GPU_CHANNEL_ID);
        assert_eq!(gpu.label, "GPU");
        assert_eq!(gpu.role, ChannelRole::GpuFan);
        assert_eq!(gpu.temp_source, TempSource::Gpu);
        assert_eq!(gpu.mode, Mode::Auto);
        assert_eq!(gpu.min_speed_pct, 0);
        assert_eq!(gpu.curve, Preset::ZeroRpm.points());
        assert_eq!(gpu.hysteresis_c, 2.0);
        assert_eq!(gpu.ramp_step_pct, 5);
        assert_eq!(gpu.clone().normalized(), gpu);
        assert_eq!(gpu.validate(), Ok(()));

        let cpu = ChannelConfig::default_hwmon(
            "hwmon:nct6686:pwm1",
            "CPU Radiator (PWM 1)",
            ChannelRole::CpuFan,
        );
        assert_eq!(cpu.id, "hwmon:nct6686:pwm1");
        assert_eq!(cpu.label, "CPU Radiator (PWM 1)");
        assert_eq!(cpu.role, ChannelRole::CpuFan);
        assert_eq!(cpu.temp_source, TempSource::Cpu);
        assert_eq!(cpu.mode, Mode::Auto);
        assert_eq!(cpu.min_speed_pct, 0);
        assert_eq!(cpu.curve, Preset::Quiet.points());
        assert_eq!(cpu.hysteresis_c, 2.0);
        assert_eq!(cpu.ramp_step_pct, 5);
        assert_eq!(cpu.clone().normalized(), cpu);
        assert_eq!(cpu.validate(), Ok(()));

        let pump = ChannelConfig::default_hwmon(
            "hwmon:nct6686:pwm2",
            "AIO Pump (PWM 2)",
            ChannelRole::AioPump,
        );
        assert_eq!(pump.role, ChannelRole::AioPump);
        assert_eq!(pump.mode, Mode::Auto);
        assert_eq!(pump.min_speed_pct, AIO_PUMP_DEFAULT_MIN_SPEED);
        assert_eq!(pump.curve, Preset::PumpQuiet.points());
        assert_eq!(pump.clone().normalized(), pump);
        assert_eq!(pump.validate(), Ok(()));

        let config = FanConfig::default();
        assert_eq!(config.poll_interval_ms, 1000);
        assert_eq!(config.channels, vec![ChannelConfig::default_gpu()]);
        assert_eq!(config.clone().normalized(), config);
        assert_eq!(config.validate(), Ok(()));
    }

    #[test]
    fn channel_normalized_sorts_curve_drops_non_finite_and_enforces_floor() {
        let channel = ChannelConfig {
            id: "cpu".to_string(),
            label: "  ".to_string(),
            role: ChannelRole::CpuFan,
            temp_source: TempSource::Cpu,
            mode: Mode::Curve,
            min_speed_pct: 25,
            curve: vec![
                CurvePoint {
                    temp_c: 70.0,
                    speed_pct: 80,
                },
                CurvePoint {
                    temp_c: f32::NAN,
                    speed_pct: 50,
                },
                CurvePoint {
                    temp_c: 40.0,
                    speed_pct: 5,
                },
                CurvePoint {
                    temp_c: 55.0,
                    speed_pct: 40,
                },
            ],
            hysteresis_c: 99.0,
            ramp_step_pct: 7,
        };
        let normalized = channel.clone().normalized();
        assert_eq!(normalized.label, "cpu");
        assert_eq!(normalized.min_speed_pct, 25);
        assert_eq!(
            normalized.curve,
            vec![
                CurvePoint {
                    temp_c: 40.0,
                    speed_pct: 25
                },
                CurvePoint {
                    temp_c: 55.0,
                    speed_pct: 40
                },
                CurvePoint {
                    temp_c: 70.0,
                    speed_pct: 80
                },
            ]
        );
        assert_eq!(normalized.hysteresis_c, 15.0);
        assert_eq!(normalized.validate(), Ok(()));
        assert_eq!(normalized.clone().normalized(), normalized);

        // AIO pump floor is enforced even from 0%.
        let pump = ChannelConfig {
            id: "pump".to_string(),
            role: ChannelRole::AioPump,
            min_speed_pct: 0,
            mode: Mode::Manual { speed_pct: 5 },
            curve: vec![CurvePoint {
                temp_c: 40.0,
                speed_pct: 0,
            }],
            ..ChannelConfig::default()
        }
        .normalized();
        assert_eq!(pump.min_speed_pct, 40);
        assert_eq!(pump.mode, Mode::Manual { speed_pct: 40 });
        assert_eq!(
            pump.curve,
            vec![CurvePoint {
                temp_c: 40.0,
                speed_pct: 40
            }]
        );
        assert!(pump.validate().is_ok());
    }

    #[test]
    fn channel_normalized_clamps_and_falls_back_on_empty_curve() {
        let empty = ChannelConfig {
            id: "gpu".to_string(),
            label: "GPU".to_string(),
            curve: vec![
                CurvePoint {
                    temp_c: f32::NAN,
                    speed_pct: 50,
                },
                CurvePoint {
                    temp_c: f32::INFINITY,
                    speed_pct: 60,
                },
            ],
            hysteresis_c: -4.0,
            mode: Mode::Manual { speed_pct: 200 },
            ..ChannelConfig::default_gpu()
        }
        .normalized();
        assert_eq!(empty.curve, Preset::ZeroRpm.points());
        assert_eq!(empty.hysteresis_c, 0.0);
        assert_eq!(empty.mode, Mode::Manual { speed_pct: 100 });

        let nan_hysteresis = ChannelConfig {
            hysteresis_c: f32::NAN,
            ..ChannelConfig::default_gpu()
        }
        .normalized();
        assert_eq!(nan_hysteresis.hysteresis_c, DEFAULT_HYSTERESIS_C);

        let pump_empty = ChannelConfig {
            id: "pump".to_string(),
            role: ChannelRole::AioPump,
            min_speed_pct: 50,
            curve: Vec::new(),
            ..ChannelConfig::default()
        }
        .normalized();
        assert_eq!(
            pump_empty.curve,
            Preset::PumpQuiet.points_with_floor(50)
        );

        let cpu_empty = ChannelConfig {
            id: "cpu".to_string(),
            role: ChannelRole::CpuFan,
            min_speed_pct: 30,
            curve: Vec::new(),
            ..ChannelConfig::default()
        }
        .normalized();
        assert_eq!(cpu_empty.curve, Preset::ZeroRpm.points_with_floor(30));
    }

    #[test]
    fn channel_validate_rejects_invalid_configs() {
        let cases: Vec<(&str, ChannelConfig)> = vec![
            (
                "empty id",
                ChannelConfig {
                    id: "   ".to_string(),
                    ..ChannelConfig::default_gpu()
                },
            ),
            (
                "min speed above 100",
                ChannelConfig {
                    min_speed_pct: 101,
                    ..ChannelConfig::default_gpu()
                },
            ),
            (
                "aio pump below floor",
                ChannelConfig {
                    role: ChannelRole::AioPump,
                    min_speed_pct: 39,
                    ..ChannelConfig::default_gpu()
                },
            ),
            (
                "empty curve",
                ChannelConfig {
                    curve: Vec::new(),
                    ..ChannelConfig::default_gpu()
                },
            ),
            (
                "unsorted curve",
                ChannelConfig {
                    curve: vec![
                        CurvePoint {
                            temp_c: 60.0,
                            speed_pct: 50,
                        },
                        CurvePoint {
                            temp_c: 40.0,
                            speed_pct: 20,
                        },
                    ],
                    ..ChannelConfig::default_gpu()
                },
            ),
            (
                "nan temperature",
                ChannelConfig {
                    curve: vec![CurvePoint {
                        temp_c: f32::NAN,
                        speed_pct: 50,
                    }],
                    ..ChannelConfig::default_gpu()
                },
            ),
            (
                "temperature too high",
                ChannelConfig {
                    curve: vec![CurvePoint {
                        temp_c: 120.0,
                        speed_pct: 50,
                    }],
                    ..ChannelConfig::default_gpu()
                },
            ),
            (
                "curve speed below floor",
                ChannelConfig {
                    min_speed_pct: 40,
                    curve: vec![CurvePoint {
                        temp_c: 50.0,
                        speed_pct: 39,
                    }],
                    ..ChannelConfig::default_gpu()
                },
            ),
            (
                "curve speed above 100",
                ChannelConfig {
                    curve: vec![CurvePoint {
                        temp_c: 50.0,
                        speed_pct: 101,
                    }],
                    ..ChannelConfig::default_gpu()
                },
            ),
            (
                "hysteresis too high",
                ChannelConfig {
                    hysteresis_c: 20.0,
                    ..ChannelConfig::default_gpu()
                },
            ),
            (
                "hysteresis negative",
                ChannelConfig {
                    hysteresis_c: -0.5,
                    ..ChannelConfig::default_gpu()
                },
            ),
            (
                "hysteresis nan",
                ChannelConfig {
                    hysteresis_c: f32::NAN,
                    ..ChannelConfig::default_gpu()
                },
            ),
            (
                "manual speed above 100",
                ChannelConfig {
                    mode: Mode::Manual { speed_pct: 101 },
                    ..ChannelConfig::default_gpu()
                },
            ),
            (
                "manual speed below floor",
                ChannelConfig {
                    min_speed_pct: 40,
                    mode: Mode::Manual { speed_pct: 30 },
                    ..ChannelConfig::default_gpu()
                },
            ),
        ];
        for (name, channel) in cases {
            assert!(
                channel.validate().is_err(),
                "expected {name} to be rejected"
            );
        }
    }

    #[test]
    fn fan_config_normalized_clamps_poll_dedups_keeping_last_and_ensures_nonempty() {
        let config = FanConfig {
            poll_interval_ms: 5,
            channels: vec![
                ChannelConfig {
                    id: "a".to_string(),
                    label: "first".to_string(),
                    ..ChannelConfig::default_gpu()
                },
                ChannelConfig {
                    id: "b".to_string(),
                    label: "b".to_string(),
                    ..ChannelConfig::default_gpu()
                },
                ChannelConfig {
                    id: "a".to_string(),
                    label: "last".to_string(),
                    ..ChannelConfig::default_gpu()
                },
            ],
        }
        .normalized();
        assert_eq!(config.poll_interval_ms, 200);
        let ids: Vec<&str> = config.channels.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, vec!["b", "a"]);
        assert_eq!(config.channel("a").unwrap().label, "last");
        assert!(config.validate().is_ok());

        let high = FanConfig {
            poll_interval_ms: u64::MAX,
            ..FanConfig::default()
        }
        .normalized();
        assert_eq!(high.poll_interval_ms, 10_000);

        let empty = FanConfig {
            channels: Vec::new(),
            ..FanConfig::default()
        }
        .normalized();
        assert_eq!(empty.channels, vec![ChannelConfig::default_gpu()]);

        let no_channels_key = FanConfig::normalized(FanConfig::default());
        assert_eq!(no_channels_key, FanConfig::default());
    }

    #[test]
    fn fan_config_helpers_find_mutate_and_upsert_channels() {
        let mut config = FanConfig::default();
        assert_eq!(config.channel("gpu"), Some(&ChannelConfig::default_gpu()));
        assert!(config.channel("missing").is_none());

        config.channel_mut("gpu").unwrap().label = "Main".to_string();
        assert_eq!(config.channel("gpu").unwrap().label, "Main");

        let cpu = ChannelConfig::default_hwmon("cpu", "CPU", ChannelRole::CpuFan);
        config.upsert_channel(cpu.clone());
        assert_eq!(config.channels.len(), 2);
        assert_eq!(config.channel("cpu"), Some(&cpu));

        let updated = ChannelConfig::default_hwmon("cpu", "CPU Renamed", ChannelRole::CpuFan);
        config.upsert_channel(updated.clone());
        assert_eq!(config.channels.len(), 2);
        assert_eq!(config.channels[1], updated);
    }

    #[test]
    fn fan_config_validate_rejects_invalid_configs() {
        let cases: Vec<(&str, FanConfig)> = vec![
            (
                "poll interval too low",
                FanConfig {
                    poll_interval_ms: 199,
                    ..FanConfig::default()
                },
            ),
            (
                "poll interval too high",
                FanConfig {
                    poll_interval_ms: 10_001,
                    ..FanConfig::default()
                },
            ),
            (
                "empty channels",
                FanConfig {
                    channels: Vec::new(),
                    ..FanConfig::default()
                },
            ),
            (
                "duplicate channel ids",
                FanConfig {
                    channels: vec![
                        ChannelConfig::default_gpu(),
                        ChannelConfig::default_gpu(),
                    ],
                    ..FanConfig::default()
                },
            ),
            (
                "invalid channel",
                FanConfig {
                    channels: vec![ChannelConfig {
                        id: "gpu".to_string(),
                        mode: Mode::Manual { speed_pct: 150 },
                        ..ChannelConfig::default_gpu()
                    }],
                    ..FanConfig::default()
                },
            ),
        ];
        for (name, config) in cases {
            assert!(config.validate().is_err(), "expected {name} to be rejected");
        }
    }
}
