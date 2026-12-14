//! Shared library for `fanctl`: configuration types, fan-curve evaluation, TOML
//! config persistence, and the line-delimited JSON RPC protocol used between
//! the daemon (`fanctld`) and its clients.
//!
//! The crate is pure Rust (no `unsafe`) and has no platform dependencies other
//! than the Unix-domain socket client in [`send_request`].

#![forbid(unsafe_code)]

mod client;
mod config;
mod curve;
mod model;
mod protocol;
pub mod test_support;

pub use client::{RpcError, send_request};
pub use config::{ConfigError, load_config, load_config_or_default, save_config_atomic};
pub use curve::{ControlOutput, FanController, interpolate_curve};
pub use model::{
    ChannelConfig, ChannelKind, ChannelRole, CurvePoint, FanConfig, FanControlPolicy, Mode, Preset,
    TempSource,
};
pub use protocol::{
    ChannelSample, ChannelStatus, DaemonStatus, Request, Response,
};

/// Temperature (in degrees Celsius) at or above which the controller always
/// commands 100% fan speed for GPU-sourced channels, bypassing mode, hysteresis,
/// and ramp smoothing.
pub const THERMAL_OVERRIDE_TEMP_C: f32 = 85.0;

/// GPU hard thermal override threshold in degrees Celsius.
pub const GPU_THERMAL_OVERRIDE_TEMP_C: f32 = 85.0;

/// CPU hard thermal override threshold in degrees Celsius (Zen 4 TjMax = 95°C).
pub const CPU_THERMAL_OVERRIDE_TEMP_C: f32 = 95.0;

/// Minimum allowed `min_speed_pct` for [`ChannelRole::AioPump`].
pub const AIO_PUMP_MIN_SPEED_FLOOR: u8 = 40;

/// Default `min_speed_pct` for newly discovered [`ChannelRole::AioPump`]
/// channels.
pub const AIO_PUMP_DEFAULT_MIN_SPEED: u8 = 50;

/// Channel ID of the primary GPU fan channel.
pub const GPU_CHANNEL_ID: &str = "gpu";

/// Fan speed (in percent) used while identifying a channel.
pub const IDENTIFY_SPEED_PCT: u8 = 80;

/// Minimum identify pulse duration in seconds.
pub const IDENTIFY_MIN_DURATION_S: u8 = 1;

/// Maximum identify pulse duration in seconds.
pub const IDENTIFY_MAX_DURATION_S: u8 = 5;

/// Default path of the daemon's Unix-domain RPC socket.
pub const DEFAULT_SOCKET_PATH: &str = "/run/fanctl/daemon.sock";

/// Default path of the persisted TOML configuration file.
pub const DEFAULT_CONFIG_PATH: &str = "/var/lib/fanctl/config.toml";

/// Default temperature hysteresis (in degrees Celsius) for [`Mode::Curve`].
pub const DEFAULT_HYSTERESIS_C: f32 = 2.0;

/// Default maximum fan-speed change (in percentage points) per evaluation tick.
pub const DEFAULT_RAMP_STEP_PCT: u8 = 5;

/// Default telemetry/control polling interval in milliseconds.
pub const DEFAULT_POLL_INTERVAL_MS: u64 = 1000;

/// Maximum number of telemetry samples retained per channel history.
pub const MAX_HISTORY_SAMPLES: usize = 120;
