//! Hardware backend abstraction and its live (NVML + hwmon) and mock
//! implementations.

mod hwmon;
mod mock;
mod nvml;

pub use hwmon::{HWMON_SYSFS_ROOT, HwmonBackend, HwmonChannel, HwmonReading};
pub use mock::{
    MOCK_CPU_CHANNEL_ID, MOCK_CPU_NAME, MOCK_GPU_NAME, MOCK_NUM_FANS, MOCK_PUMP_CHANNEL_ID,
    MockBackend,
};
pub use nvml::{NVIDIA_ML_NIX_PATH, NVIDIA_ML_SONAME, NvmlBackend};

use std::collections::HashSet;
use std::fmt;

use fanctl_core::{ChannelKind, ChannelRole, FanControlPolicy, GPU_CHANNEL_ID};

/// One telemetry snapshot read from a GPU backend.
#[derive(Debug, Clone, PartialEq)]
pub struct GpuTelemetry {
    /// GPU temperature in degrees Celsius.
    pub temp_c: f32,
    /// Current speed of each fan in percent (index = fan index).
    pub fan_speeds_pct: Vec<u8>,
    /// GPU power draw in watts.
    pub power_w: f32,
    /// GPU performance state (P-state number, e.g. `0` for P0, `8` for P8).
    pub pstate: u32,
    /// Fan control policy currently reported by the driver.
    pub policy: FanControlPolicy,
}

/// One hardware channel discovered by a [`SystemBackend`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredChannel {
    /// Stable channel identifier.
    pub id: String,
    /// Suggested label for a newly discovered channel.
    pub default_label: String,
    /// Hardware kind of the channel.
    pub kind: ChannelKind,
    /// Default semantic role for a newly discovered channel.
    pub default_role: ChannelRole,
}

/// Telemetry reported for one channel during a system poll.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelTelemetry {
    /// Channel identifier matching [`DiscoveredChannel::id`].
    pub id: String,
    /// Current fan/pump speed in percent.
    pub fan_pct: u8,
    /// Current fan/pump speed in RPM, when reported by hardware.
    pub rpm: Option<u32>,
    /// Fan control policy currently reported by the hardware.
    pub policy: FanControlPolicy,
}

/// One system-wide telemetry snapshot across GPU, CPU, and all channels.
#[derive(Debug, Clone, PartialEq)]
pub struct SystemTelemetry {
    /// GPU temperature in degrees Celsius.
    pub gpu_temp_c: f32,
    /// GPU power draw in watts.
    pub gpu_power_w: f32,
    /// GPU performance state (P-state number).
    pub gpu_pstate: u32,
    /// CPU package temperature in degrees Celsius, when available.
    pub cpu_temp_c: Option<f32>,
    /// Per-channel telemetry in discovery order.
    pub channels: Vec<ChannelTelemetry>,
}

/// Errors returned by a backend operation.
#[derive(Debug)]
pub enum BackendError {
    /// Error reported by the GPU driver/library (e.g. a failed NVML call).
    Driver(String),
    /// OS-level failure.
    Io(std::io::Error),
}

impl fmt::Display for BackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BackendError::Driver(message) => write!(f, "{message}"),
            BackendError::Io(source) => write!(f, "I/O error: {source}"),
        }
    }
}

impl std::error::Error for BackendError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            BackendError::Io(source) => Some(source),
            BackendError::Driver(_) => None,
        }
    }
}

impl From<std::io::Error> for BackendError {
    fn from(source: std::io::Error) -> Self {
        BackendError::Io(source)
    }
}

/// Legacy single-GPU hardware abstraction used internally by [`NvmlBackend`].
///
/// Implementations must be safe to move between threads (`Send`).
pub trait GpuBackend: Send {
    /// Human-readable GPU name.
    fn gpu_name(&self) -> String;

    /// Number of controllable fans on the GPU.
    fn num_fans(&self) -> u32;

    /// Reads temperature, per-fan speeds, power draw, P-state, and policy.
    fn read_telemetry(&mut self) -> Result<GpuTelemetry, BackendError>;

    /// Commands `speed_pct` (clamped to `0..=100`) on every fan `0..num_fans`.
    fn set_fan_speed(&mut self, speed_pct: u8) -> Result<(), BackendError>;

    /// Restores the driver's default automatic fan control on every fan
    /// `0..num_fans`.
    fn restore_auto(&mut self) -> Result<(), BackendError>;
}

/// Hardware abstraction used by the daemon to observe and control every fan
/// and pump channel (the GPU plus any discovered `hwmon` PWM channels).
///
/// Implementations must be safe to move between threads (`Send`). The daemon
/// serializes all backend calls behind a mutex.
pub trait SystemBackend: Send {
    /// Human-readable GPU name.
    fn gpu_name(&self) -> String;

    /// CPU model name, when available.
    fn cpu_name(&self) -> Option<String>;

    /// Lists every controllable channel in display order.
    fn discovered_channels(&self) -> Vec<DiscoveredChannel>;

    /// Reads GPU/CPU telemetry and per-channel speeds, RPM, and policy.
    fn read_telemetry(&mut self) -> Result<SystemTelemetry, BackendError>;

    /// Commands `speed_pct` (clamped to `0..=100`) on one channel.
    fn set_channel_speed(&mut self, channel_id: &str, speed_pct: u8) -> Result<(), BackendError>;

    /// Restores automatic control on one channel.
    fn restore_channel_auto(&mut self, channel_id: &str) -> Result<(), BackendError>;

    /// Restores automatic control on every channel the backend has taken over.
    fn restore_all_auto(&mut self) -> Result<(), BackendError>;
}

/// Live system backend combining [`NvmlBackend`] for the `"gpu"` channel with
/// [`HwmonBackend`] for discovered motherboard PWM channels.
pub struct LiveSystemBackend {
    nvml: NvmlBackend,
    hwmon: HwmonBackend,
}

impl LiveSystemBackend {
    /// Opens NVML and discovers `hwmon` channels under `/sys/class/hwmon`.
    ///
    /// `saved_channel_ids` are persisted channel IDs that should remain
    /// visible even when their fan is currently stopped.
    ///
    /// # Errors
    ///
    /// Returns [`BackendError`] if NVML cannot be initialized.
    pub fn new(saved_channel_ids: &HashSet<String>) -> Result<Self, BackendError> {
        let nvml = NvmlBackend::new()?;
        let hwmon = HwmonBackend::new(saved_channel_ids);
        Ok(Self { nvml, hwmon })
    }

    /// Builds a live backend from preconstructed parts.
    pub fn from_parts(nvml: NvmlBackend, hwmon: HwmonBackend) -> Self {
        Self { nvml, hwmon }
    }

    /// Returns the underlying `hwmon` backend.
    pub fn hwmon(&self) -> &HwmonBackend {
        &self.hwmon
    }
}

impl SystemBackend for LiveSystemBackend {
    fn gpu_name(&self) -> String {
        GpuBackend::gpu_name(&self.nvml)
    }

    fn cpu_name(&self) -> Option<String> {
        self.hwmon.cpu_name()
    }

    fn discovered_channels(&self) -> Vec<DiscoveredChannel> {
        let mut channels = vec![DiscoveredChannel {
            id: GPU_CHANNEL_ID.to_string(),
            default_label: "GPU".to_string(),
            kind: ChannelKind::NvidiaGpu,
            default_role: ChannelRole::GpuFan,
        }];
        for channel in self.hwmon.channels() {
            channels.push(DiscoveredChannel {
                id: channel.id.clone(),
                default_label: format!("PWM {}", channel.pwm_index),
                kind: ChannelKind::HwmonPwm {
                    chip: channel.chip.clone(),
                    pwm_index: channel.pwm_index,
                },
                default_role: ChannelRole::CaseFan,
            });
        }
        channels
    }

    fn read_telemetry(&mut self) -> Result<SystemTelemetry, BackendError> {
        let gpu = GpuBackend::read_telemetry(&mut self.nvml)?;
        let gpu_fan_pct = if gpu.fan_speeds_pct.is_empty() {
            0
        } else {
            let sum: u32 = gpu
                .fan_speeds_pct
                .iter()
                .map(|&speed| u32::from(speed))
                .sum();
            let count = gpu.fan_speeds_pct.len() as u32;
            ((sum + count / 2) / count) as u8
        };

        let mut channels = vec![ChannelTelemetry {
            id: GPU_CHANNEL_ID.to_string(),
            fan_pct: gpu_fan_pct,
            rpm: None,
            policy: gpu.policy,
        }];

        let hwmon_ids: Vec<String> = self.hwmon.channels().iter().map(|c| c.id.clone()).collect();
        for id in hwmon_ids {
            match self.hwmon.read_channel(&id) {
                Ok(reading) => channels.push(ChannelTelemetry {
                    id,
                    fan_pct: reading.fan_pct,
                    rpm: reading.rpm,
                    policy: reading.policy,
                }),
                Err(error) => {
                    eprintln!("fanctld: failed to read hwmon channel {id}: {error}");
                }
            }
        }

        Ok(SystemTelemetry {
            gpu_temp_c: gpu.temp_c,
            gpu_power_w: gpu.power_w,
            gpu_pstate: gpu.pstate,
            cpu_temp_c: self.hwmon.read_cpu_temp(),
            channels,
        })
    }

    fn set_channel_speed(&mut self, channel_id: &str, speed_pct: u8) -> Result<(), BackendError> {
        if channel_id == GPU_CHANNEL_ID {
            GpuBackend::set_fan_speed(&mut self.nvml, speed_pct)
        } else {
            self.hwmon.set_speed(channel_id, speed_pct)
        }
    }

    fn restore_channel_auto(&mut self, channel_id: &str) -> Result<(), BackendError> {
        if channel_id == GPU_CHANNEL_ID {
            GpuBackend::restore_auto(&mut self.nvml)
        } else {
            self.hwmon.restore_auto(channel_id)
        }
    }

    fn restore_all_auto(&mut self) -> Result<(), BackendError> {
        let gpu_result = GpuBackend::restore_auto(&mut self.nvml);
        self.hwmon.restore_all_auto();
        gpu_result
    }
}

impl fmt::Debug for LiveSystemBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveSystemBackend")
            .field("nvml", &self.nvml)
            .field("hwmon", &self.hwmon)
            .finish()
    }
}
