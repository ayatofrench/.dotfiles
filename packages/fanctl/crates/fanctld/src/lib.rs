//! `fanctld` daemon library.
//!
//! The binary in `main.rs` is a thin wrapper around this library so that the
//! backend implementations, CLI parser, and daemon can be unit- and
//! integration-tested without root privileges or a physical GPU:
//!
//! * [`backend`]: [`SystemBackend`] abstraction with [`LiveSystemBackend`]
//!   (runtime `dlopen` of `libnvidia-ml.so.1` plus Linux `hwmon` sysfs) and
//!   [`MockBackend`] (simulated RTX 2070 SUPER, CPU, and `nct6686` fans/pump);
//! * [`daemon`]: polling/control loop, Unix-socket JSON-line RPC server, and
//!   fail-safe shutdown;
//! * [`signal`]: `SIGINT`/`SIGTERM` handling via `libc::sigaction`;
//! * [`cli`]: command-line parsing.

pub mod backend;
pub mod cli;
pub mod daemon;
pub mod signal;

pub use backend::{
    BackendError, ChannelTelemetry, DiscoveredChannel, GpuBackend, GpuTelemetry,
    HWMON_SYSFS_ROOT, HwmonBackend, HwmonChannel, HwmonReading, LiveSystemBackend,
    MOCK_CPU_CHANNEL_ID, MOCK_CPU_NAME, MOCK_GPU_NAME, MOCK_NUM_FANS, MOCK_PUMP_CHANNEL_ID,
    MockBackend, NvmlBackend, SystemBackend, SystemTelemetry,
};
pub use cli::{Cli, CliCommand, CliDefaults, HELP_TEXT, parse_cli};
pub use daemon::{Daemon, DaemonError, DaemonOptions};
pub use signal::{
    clear_shutdown_request, install_signal_handlers, request_shutdown, shutdown_requested,
};
