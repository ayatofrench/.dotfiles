//! The `fanctld` daemon: polling/control loop, Unix-socket RPC server, and
//! fail-safe shutdown handling.

use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::fs;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use fanctl_core::{
    ChannelConfig, ChannelKind, ChannelSample, ChannelStatus, DaemonStatus, FanConfig,
    FanControlPolicy, FanController, GPU_CHANNEL_ID, IDENTIFY_MAX_DURATION_S,
    IDENTIFY_MIN_DURATION_S, IDENTIFY_SPEED_PCT, MAX_HISTORY_SAMPLES, Mode, Preset, Request,
    Response, load_config_or_default, save_config_atomic,
};

use crate::backend::{BackendError, SystemBackend, SystemTelemetry};
use crate::signal;

/// Smallest poll interval accepted from [`DaemonOptions::poll_interval_override`].
const MIN_OVERRIDE_POLL_MS: u64 = 10;
/// Largest poll interval accepted from [`DaemonOptions::poll_interval_override`].
const MAX_OVERRIDE_POLL_MS: u64 = 60_000;
/// How often the poll loop wakes while sleeping to check for shutdown.
const SLEEP_SLICE: Duration = Duration::from_millis(20);
/// How often the accept loop polls the non-blocking listener.
const ACCEPT_POLL_INTERVAL: Duration = Duration::from_millis(10);
/// Socket permissions applied after bind: owner and group read/write.
const SOCKET_MODE: u32 = 0o660;
/// Per-connection read/write timeout applied to RPC clients.
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(5);

/// Errors returned while starting or running the daemon.
#[derive(Debug)]
pub enum DaemonError {
    /// A filesystem or Unix-socket operation failed.
    Io {
        /// What the daemon was trying to do.
        context: String,
        /// Underlying OS error.
        source: io::Error,
    },
    /// A hardware backend operation failed.
    Backend(BackendError),
}

impl fmt::Display for DaemonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DaemonError::Io { context, source } => write!(f, "{context}: {source}"),
            DaemonError::Backend(error) => write!(f, "system backend error: {error}"),
        }
    }
}

impl std::error::Error for DaemonError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            DaemonError::Io { source, .. } => Some(source),
            DaemonError::Backend(error) => Some(error),
        }
    }
}

impl From<BackendError> for DaemonError {
    fn from(error: BackendError) -> Self {
        DaemonError::Backend(error)
    }
}

/// Paths and loop tuning for a [`Daemon`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonOptions {
    /// Unix-domain socket path for the RPC server.
    pub socket_path: PathBuf,
    /// TOML configuration file that is loaded at startup and written on every
    /// mutation.
    pub config_path: PathBuf,
    /// Optional poll-interval override (clamped to `10..=60_000` ms); when
    /// `None`, [`FanConfig::poll_interval_ms`] is used.
    pub poll_interval_override: Option<u64>,
}

/// Per-channel runtime state tracked by the daemon alongside its configuration.
struct ChannelRuntime {
    kind: ChannelKind,
    controller: FanController,
    manual_control_active: bool,
    identify_until: Option<Instant>,
    effective_temp_c: f32,
    fan_pct: u8,
    rpm: Option<u32>,
    target_pct: Option<u8>,
    policy: FanControlPolicy,
    thermal_override: bool,
    identifying: bool,
    history: VecDeque<ChannelSample>,
}

impl ChannelRuntime {
    fn new(kind: ChannelKind) -> Self {
        Self {
            kind,
            controller: FanController::new(),
            manual_control_active: false,
            identify_until: None,
            effective_temp_c: 0.0,
            fan_pct: 0,
            rpm: None,
            target_pct: None,
            policy: FanControlPolicy::Auto,
            thermal_override: false,
            identifying: false,
            history: VecDeque::with_capacity(MAX_HISTORY_SAMPLES),
        }
    }
}

/// All mutable daemon state, guarded by a single mutex.
///
/// Holding one lock for backend access, configuration, controller state, and
/// telemetry snapshot keeps RPC mutations and poll ticks strictly serialized:
/// an RPC mutation can therefore re-evaluate and apply fan speeds immediately
/// without racing the poll loop.
struct Inner {
    /// `None` only after [`Inner::restore_on_shutdown`] has taken ownership to
    /// drop (and thus run the fail-safe cleanup of) the backend promptly.
    backend: Option<Box<dyn SystemBackend>>,
    config_path: PathBuf,
    poll_interval_override: Option<u64>,
    gpu_name: String,
    cpu_name: Option<String>,
    gpu_temp_c: f32,
    gpu_power_w: f32,
    gpu_pstate: u32,
    cpu_temp_c: Option<f32>,
    config: FanConfig,
    /// Runtime state per channel, aligned index-for-index with
    /// `config.channels` (which is kept in discovery order).
    channels: Vec<ChannelRuntime>,
}

impl Inner {
    fn new(backend: Box<dyn SystemBackend>, options: &DaemonOptions) -> Self {
        let gpu_name = backend.gpu_name();
        let cpu_name = backend.cpu_name();
        let discovered = backend.discovered_channels();

        let loaded = match load_config_or_default(&options.config_path) {
            Ok(config) => config.normalized(),
            Err(error) => {
                eprintln!(
                    "fanctld: failed to load config {}: {error}; falling back to default configuration",
                    options.config_path.display()
                );
                FanConfig::default().normalized()
            }
        };

        // Reconcile the persisted config with the hardware actually present:
        // existing channels keep their saved settings, newly discovered
        // channels get safe Auto-mode defaults. The disk file is intentionally
        // left untouched until an RPC mutation persists the reconciled config.
        let mut channel_configs = Vec::with_capacity(discovered.len());
        let mut channels = Vec::with_capacity(discovered.len());
        let mut seen_ids = HashSet::new();
        for discovered_channel in discovered {
            if !seen_ids.insert(discovered_channel.id.clone()) {
                continue;
            }
            let channel_config = match loaded.channel(&discovered_channel.id) {
                Some(existing) => existing.clone(),
                None if discovered_channel.id == GPU_CHANNEL_ID => ChannelConfig::default_gpu(),
                None => ChannelConfig::default_hwmon(
                    &discovered_channel.id,
                    &discovered_channel.default_label,
                    discovered_channel.default_role,
                ),
            }
            .normalized();
            channel_configs.push(channel_config);
            channels.push(ChannelRuntime::new(discovered_channel.kind));
        }
        if channel_configs.is_empty() {
            channel_configs.push(ChannelConfig::default_gpu());
            channels.push(ChannelRuntime::new(ChannelKind::NvidiaGpu));
        }
        let config = FanConfig {
            poll_interval_ms: loaded.poll_interval_ms,
            channels: channel_configs,
        }
        .normalized();

        let mut inner = Self {
            backend: Some(backend),
            config_path: options.config_path.clone(),
            poll_interval_override: options.poll_interval_override,
            gpu_name,
            cpu_name,
            gpu_temp_c: 0.0,
            gpu_power_w: 0.0,
            gpu_pstate: 0,
            cpu_temp_c: None,
            config,
            channels,
        };
        // Take an initial sample and (if any persisted channel is not in Auto
        // mode) apply fan control right away rather than waiting for the first
        // poll tick.
        inner.poll_once();
        inner
    }

    /// Reads telemetry, evaluates every channel controller, applies the
    /// results to the backend, and records a history sample per channel.
    /// Backend telemetry errors are logged and leave the previous snapshot
    /// intact so the next tick can retry.
    fn poll_once(&mut self) {
        let Inner {
            backend,
            config,
            channels,
            gpu_temp_c,
            gpu_power_w,
            gpu_pstate,
            cpu_temp_c,
            ..
        } = self;
        let Some(backend) = backend.as_mut() else {
            return;
        };

        let telemetry = match backend.read_telemetry() {
            Ok(telemetry) => telemetry,
            Err(error) => {
                eprintln!("fanctld: failed to read system telemetry: {error}");
                return;
            }
        };
        let SystemTelemetry {
            gpu_temp_c: new_gpu_temp_c,
            gpu_power_w: new_gpu_power_w,
            gpu_pstate: new_gpu_pstate,
            cpu_temp_c: new_cpu_temp_c,
            channels: channel_telemetry,
        } = telemetry;
        *gpu_temp_c = new_gpu_temp_c;
        *gpu_power_w = new_gpu_power_w;
        *gpu_pstate = new_gpu_pstate;
        *cpu_temp_c = new_cpu_temp_c;

        for (index, runtime) in channels.iter_mut().enumerate() {
            let Some(channel_config) = config.channels.get(index) else {
                continue;
            };
            let channel_telemetry = channel_telemetry
                .iter()
                .find(|entry| entry.id == channel_config.id);

            let now = Instant::now();
            let identifying = match runtime.identify_until {
                Some(until) if now < until => true,
                Some(_) => {
                    runtime.identify_until = None;
                    false
                }
                None => false,
            };
            runtime.identifying = identifying;

            let output = runtime.controller.evaluate_channel(
                channel_config,
                Some(new_gpu_temp_c),
                new_cpu_temp_c,
            );
            let floor = channel_config
                .role
                .enforced_min_speed(channel_config.min_speed_pct);

            // Priority: hard thermal safety override > identify pulse >
            // configured mode evaluation.
            let desired = if output.thermal_override {
                Some(100)
            } else if identifying {
                Some(IDENTIFY_SPEED_PCT.max(floor))
            } else {
                output.target_pct
            };

            let mut policy = channel_telemetry.map(|entry| entry.policy);
            match desired {
                Some(target_pct) => match backend.set_channel_speed(&channel_config.id, target_pct)
                {
                    Ok(()) => {
                        runtime.manual_control_active = true;
                        policy = Some(FanControlPolicy::Manual);
                    }
                    Err(error) => {
                        eprintln!(
                            "fanctld: failed to set channel {} to {target_pct}%: {error}",
                            channel_config.id
                        );
                    }
                },
                None => {
                    if runtime.manual_control_active {
                        match backend.restore_channel_auto(&channel_config.id) {
                            Ok(()) => {
                                runtime.manual_control_active = false;
                                policy = Some(FanControlPolicy::Auto);
                            }
                            Err(error) => {
                                eprintln!(
                                    "fanctld: failed to restore automatic control for channel {}: {error}",
                                    channel_config.id
                                );
                            }
                        }
                    }
                }
            }

            runtime.target_pct = desired;
            runtime.thermal_override = output.thermal_override;
            if let Some(entry) = channel_telemetry {
                runtime.fan_pct = entry.fan_pct;
                runtime.rpm = entry.rpm;
            }
            if let Some(policy) = policy {
                runtime.policy = policy;
            }
            let fallback_temp = channel_config
                .temp_source
                .effective_temp(Some(new_gpu_temp_c), new_cpu_temp_c);
            let effective_temp_c = runtime
                .controller
                .effective_temp_c()
                .filter(|temp| temp.is_finite())
                .or_else(|| fallback_temp.filter(|temp| temp.is_finite()))
                .unwrap_or(0.0);
            runtime.effective_temp_c = effective_temp_c;

            runtime.history.push_back(ChannelSample {
                timestamp_s: unix_timestamp_s(),
                temp_c: effective_temp_c,
                fan_pct: runtime.fan_pct,
                rpm: runtime.rpm,
                target_pct: desired,
            });
            while runtime.history.len() > MAX_HISTORY_SAMPLES {
                runtime.history.pop_front();
            }
        }
    }

    fn channel_index(&self, channel_id: &str) -> Result<usize, String> {
        self.config
            .channels
            .iter()
            .position(|channel| channel.id == channel_id)
            .ok_or_else(|| format!("unknown channel: {channel_id}"))
    }

    /// Validates, atomically persists, and applies a replacement configuration
    /// for the channel at `index`, cancels any active identify pulse on it, and
    /// immediately re-evaluates fan control.
    fn replace_channel_config(
        &mut self,
        index: usize,
        channel: ChannelConfig,
    ) -> Result<(), String> {
        let channel = channel.normalized();
        channel
            .validate()
            .map_err(|error| format!("invalid configuration: {error}"))?;
        let mut next = self.config.clone();
        let Some(slot) = next.channels.get_mut(index) else {
            return Err("channel index out of range".to_string());
        };
        *slot = channel;
        let normalized = next.normalized();
        normalized
            .validate()
            .map_err(|error| format!("invalid configuration: {error}"))?;
        save_config_atomic(&self.config_path, &normalized)
            .map_err(|error| format!("failed to persist configuration: {error}"))?;
        self.config = normalized;
        if let Some(runtime) = self.channels.get_mut(index) {
            runtime.identify_until = None;
        }
        self.poll_once();
        Ok(())
    }

    fn set_channel_config(
        &mut self,
        channel_id: String,
        mut config: ChannelConfig,
    ) -> Result<(), String> {
        let index = self.channel_index(&channel_id)?;
        config.id = channel_id;
        self.replace_channel_config(index, config)
    }

    fn set_channel_mode(&mut self, channel_id: &str, mode: Mode) -> Result<(), String> {
        let index = self.channel_index(channel_id)?;
        let mut config = self.config.channels[index].clone();
        config.mode = mode;
        self.replace_channel_config(index, config)
    }

    fn apply_channel_preset(&mut self, channel_id: &str, preset: Preset) -> Result<(), String> {
        let index = self.channel_index(channel_id)?;
        let mut config = self.config.channels[index].clone();
        let floor = config.role.enforced_min_speed(config.min_speed_pct);
        config.curve = preset.points_with_floor(floor);
        config.mode = Mode::Curve;
        self.replace_channel_config(index, config)
    }

    fn identify_channel(&mut self, channel_id: &str, duration_s: u8) -> Result<(), String> {
        let index = self.channel_index(channel_id)?;
        let duration_s = duration_s.clamp(IDENTIFY_MIN_DURATION_S, IDENTIFY_MAX_DURATION_S);
        self.channels[index].identify_until =
            Some(Instant::now() + Duration::from_secs(u64::from(duration_s)));
        self.poll_once();
        Ok(())
    }

    fn reset_channel_auto(&mut self, channel_id: &str) -> Result<(), String> {
        self.set_channel_mode(channel_id, Mode::Auto)
    }

    fn reset_all_auto(&mut self) -> Result<(), String> {
        let mut next = self.config.clone();
        for channel in &mut next.channels {
            channel.mode = Mode::Auto;
        }
        let normalized = next.normalized();
        normalized
            .validate()
            .map_err(|error| format!("invalid configuration: {error}"))?;
        save_config_atomic(&self.config_path, &normalized)
            .map_err(|error| format!("failed to persist configuration: {error}"))?;
        self.config = normalized;
        for runtime in &mut self.channels {
            runtime.identify_until = None;
        }
        self.poll_once();
        Ok(())
    }

    /// Fail-safe shutdown: restores automatic control on every channel and
    /// drops the backend (running its own cleanup, e.g. `NvmlBackend::drop` and
    /// `HwmonBackend::drop`).
    fn restore_on_shutdown(&mut self) {
        if let Some(backend) = self.backend.as_mut()
            && let Err(error) = backend.restore_all_auto()
        {
            eprintln!("fanctld: failed to restore automatic control on shutdown: {error}");
        }
        for runtime in &mut self.channels {
            runtime.manual_control_active = false;
            runtime.identify_until = None;
        }
        drop(self.backend.take());
    }

    fn effective_poll_interval_ms(&self) -> u64 {
        match self.poll_interval_override {
            Some(ms) => ms.clamp(MIN_OVERRIDE_POLL_MS, MAX_OVERRIDE_POLL_MS),
            None => self.config.poll_interval_ms.max(1),
        }
    }

    fn status(&self) -> DaemonStatus {
        let channels = self
            .config
            .channels
            .iter()
            .zip(self.channels.iter())
            .map(|(config, runtime)| ChannelStatus {
                id: config.id.clone(),
                label: config.label.clone(),
                kind: runtime.kind.clone(),
                role: config.role,
                temp_source: config.temp_source,
                effective_temp_c: runtime.effective_temp_c,
                fan_pct: runtime.fan_pct,
                rpm: runtime.rpm,
                target_pct: runtime.target_pct,
                policy: runtime.policy,
                mode: config.mode,
                thermal_override: runtime.thermal_override,
                identifying: runtime.identifying,
                config: config.clone(),
                history: runtime.history.iter().cloned().collect(),
            })
            .collect();

        DaemonStatus {
            gpu_name: self.gpu_name.clone(),
            gpu_temp_c: self.gpu_temp_c,
            gpu_power_w: self.gpu_power_w,
            gpu_pstate: self.gpu_pstate,
            cpu_temp_c: self.cpu_temp_c,
            cpu_name: self.cpu_name.clone(),
            channels,
            poll_interval_ms: self.config.poll_interval_ms,
        }
    }
}

/// A ready-to-run fan control daemon.
///
/// Construct it with [`Daemon::new`], optionally clone its shutdown handle, then
/// call [`Daemon::run`] to serve RPC requests and poll the system until shutdown
/// is requested via the handle or via `SIGINT`/`SIGTERM`.
pub struct Daemon {
    socket_path: PathBuf,
    config_path: PathBuf,
    inner: Arc<Mutex<Inner>>,
    shutdown: Arc<AtomicBool>,
}

impl Daemon {
    /// Creates a daemon around `backend`.
    ///
    /// Loads the configuration from `options.config_path` (falling back to the
    /// default configuration if it is missing or unreadable/malformed, with a
    /// warning on stderr), reconciles it with the backend's discovered channels
    /// without writing to disk, takes an initial telemetry sample, and applies
    /// any persisted non-Auto channel mode immediately. No socket is bound yet;
    /// that happens in [`Daemon::run`].
    pub fn new<B>(backend: B, options: DaemonOptions) -> Self
    where
        B: SystemBackend + 'static,
    {
        let inner = Inner::new(Box::new(backend), &options);
        Self {
            socket_path: options.socket_path,
            config_path: options.config_path,
            inner: Arc::new(Mutex::new(inner)),
            shutdown: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Returns a handle whose `store(true, Ordering::SeqCst)` requests a clean
    /// shutdown (useful for tests and embedding).
    pub fn shutdown_handle(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.shutdown)
    }

    /// Path of the Unix-domain socket this daemon will bind.
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Path of the configuration file this daemon reads and writes.
    pub fn config_path(&self) -> &Path {
        &self.config_path
    }

    fn stop_requested(&self) -> bool {
        self.shutdown.load(Ordering::SeqCst) || signal::shutdown_requested()
    }

    /// Binds the RPC socket, serves requests, and polls hardware until shutdown
    /// is requested.
    ///
    /// On clean shutdown the daemon stops accepting connections, removes the
    /// socket file, restores automatic fan control on every channel, and drops
    /// the backend before returning.
    ///
    /// # Errors
    ///
    /// Returns [`DaemonError`] if the socket cannot be prepared or bound.
    pub fn run(self) -> Result<(), DaemonError> {
        let listener = bind_socket(&self.socket_path)?;
        let accept_handle = spawn_accept_loop(
            listener,
            Arc::clone(&self.inner),
            Arc::clone(&self.shutdown),
        );

        // Main poll/control loop. `Inner::new` already took the initial sample,
        // so the first periodic poll happens one interval after startup.
        while !self.stop_requested() {
            let interval_ms = lock_inner(&self.inner).effective_poll_interval_ms();
            sleep_interruptibly(Duration::from_millis(interval_ms), || self.stop_requested());
            if self.stop_requested() {
                break;
            }
            let mut inner = lock_inner(&self.inner);
            inner.poll_once();
        }

        // Stop the accept loop (setting the local flag also unblocks it when
        // shutdown came from a signal).
        self.shutdown.store(true, Ordering::SeqCst);
        let _ = accept_handle.join();

        match fs::remove_file(&self.socket_path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                eprintln!(
                    "fanctld: failed to remove socket {}: {error}",
                    self.socket_path.display()
                );
            }
        }

        {
            let mut inner = lock_inner(&self.inner);
            inner.restore_on_shutdown();
        }

        Ok(())
    }
}

/// Locks the daemon state, recovering the guard if a previous holder panicked
/// (telemetry/control should keep working even after a panic in a helper).
fn lock_inner(inner: &Mutex<Inner>) -> MutexGuard<'_, Inner> {
    inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn unix_timestamp_s() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

/// Sleeps for `duration`, waking in short slices so shutdown is noticed within
/// [`SLEEP_SLICE`].
fn sleep_interruptibly(duration: Duration, stop_requested: impl Fn() -> bool) {
    let deadline = Instant::now() + duration;
    loop {
        if stop_requested() {
            return;
        }
        let now = Instant::now();
        if now >= deadline {
            return;
        }
        thread::sleep((deadline - now).min(SLEEP_SLICE));
    }
}

/// Prepares the socket path and binds a non-blocking [`UnixListener`]:
///
/// * creates missing parent directories;
/// * refuses a path that exists and is not a socket;
/// * refuses to steal the path from a live daemon (probed by connecting);
/// * removes a stale socket file left behind by a crashed daemon;
/// * binds and sets permissions to `0o660`.
fn bind_socket(socket_path: &Path) -> Result<UnixListener, DaemonError> {
    let io_error = |context: &str, source: io::Error| DaemonError::Io {
        context: format!("{context} ({})", socket_path.display()),
        source,
    };

    if let Some(parent) = socket_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|source| io_error("failed to create socket directory", source))?;
    }

    match fs::symlink_metadata(socket_path) {
        Ok(metadata) => {
            if !metadata.file_type().is_socket() {
                return Err(io_error(
                    "socket path exists and is not a Unix socket",
                    io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        "refusing to remove a non-socket file",
                    ),
                ));
            }
            // If a daemon is still listening, connecting succeeds; never
            // unlink a live daemon's socket.
            if UnixStream::connect(socket_path).is_ok() {
                return Err(io_error(
                    "another daemon is already listening",
                    io::Error::new(
                        io::ErrorKind::AddrInUse,
                        "socket is in use by a live process",
                    ),
                ));
            }
            fs::remove_file(socket_path)
                .map_err(|source| io_error("failed to remove stale socket", source))?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(source) => return Err(io_error("failed to inspect socket path", source)),
    }

    let listener = UnixListener::bind(socket_path)
        .map_err(|source| io_error("failed to bind Unix socket", source))?;
    fs::set_permissions(socket_path, fs::Permissions::from_mode(SOCKET_MODE))
        .map_err(|source| io_error("failed to set socket permissions", source))?;
    listener
        .set_nonblocking(true)
        .map_err(|source| io_error("failed to configure Unix socket", source))?;
    Ok(listener)
}

/// Spawns the accept loop. Accepted connections are handled on their own
/// threads so a slow client never blocks polling or other clients.
fn spawn_accept_loop(
    listener: UnixListener,
    inner: Arc<Mutex<Inner>>,
    shutdown: Arc<AtomicBool>,
) -> JoinHandle<()> {
    thread::spawn(move || {
        loop {
            if shutdown.load(Ordering::SeqCst) || signal::shutdown_requested() {
                break;
            }
            match listener.accept() {
                Ok((stream, _peer)) => {
                    let inner = Arc::clone(&inner);
                    thread::spawn(move || handle_connection(stream, inner));
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(ACCEPT_POLL_INTERVAL);
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => {
                    eprintln!("fanctld: accept failed: {error}");
                    thread::sleep(Duration::from_millis(50));
                }
            }
        }
    })
}

/// Serves newline-delimited JSON requests on one connection until the client
/// disconnects, sends malformed framing, or the operation times out.
///
/// Multiple sequential requests on a single connection are supported even
/// though [`fanctl_core::send_request`] opens a fresh connection per request.
fn handle_connection(stream: UnixStream, inner: Arc<Mutex<Inner>>) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(CONNECTION_TIMEOUT));
    let _ = stream.set_write_timeout(Some(CONNECTION_TIMEOUT));
    let Ok(writer_stream) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(stream);
    let mut writer = BufWriter::new(writer_stream);
    let mut line = String::new();

    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                continue;
            }
            Err(_) => break,
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let response = match serde_json::from_str::<Request>(trimmed) {
            Ok(request) => process_request(&inner, request),
            Err(error) => Response::Error(format!("invalid request: {error}")),
        };
        let Ok(mut encoded) = serde_json::to_string(&response) else {
            break;
        };
        encoded.push('\n');
        if writer.write_all(encoded.as_bytes()).is_err() || writer.flush().is_err() {
            break;
        }
    }
}

/// Executes one RPC request under the daemon state lock.
fn process_request(inner: &Mutex<Inner>, request: Request) -> Response {
    let mut state = lock_inner(inner);
    match request {
        Request::GetStatus => Response::Status(state.status()),
        Request::SetChannelConfig { channel_id, config } => {
            mutation_response(state.set_channel_config(channel_id, config))
        }
        Request::SetChannelMode { channel_id, mode } => {
            mutation_response(state.set_channel_mode(&channel_id, mode))
        }
        Request::ApplyChannelPreset {
            channel_id,
            preset,
        } => mutation_response(state.apply_channel_preset(&channel_id, preset)),
        Request::IdentifyChannel {
            channel_id,
            duration_s,
        } => mutation_response(state.identify_channel(&channel_id, duration_s)),
        Request::ResetChannelAuto { channel_id } => {
            mutation_response(state.reset_channel_auto(&channel_id))
        }
        Request::ResetAllAuto => mutation_response(state.reset_all_auto()),
    }
}

fn mutation_response(result: Result<(), String>) -> Response {
    match result {
        Ok(()) => Response::Ok,
        Err(error) => Response::Error(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::MockBackend;
    use fanctl_core::test_support::TempDir;
    use fanctl_core::{CurvePoint, Preset};

    fn response_status(response: Response) -> DaemonStatus {
        match response {
            Response::Status(status) => status,
            other => panic!("expected Response::Status, got {other:?}"),
        }
    }

    fn options(dir: &TempDir) -> DaemonOptions {
        DaemonOptions {
            socket_path: dir.join("d.sock"),
            config_path: dir.join("c.toml"),
            poll_interval_override: Some(20),
        }
    }

    fn gpu_channel(status: &DaemonStatus) -> &ChannelStatus {
        status
            .channels
            .iter()
            .find(|channel| channel.id == "gpu")
            .expect("gpu channel")
    }

    fn pump_channel(status: &DaemonStatus) -> &ChannelStatus {
        status
            .channels
            .iter()
            .find(|channel| channel.id == "hwmon:nct6686:pwm2")
            .expect("pump channel")
    }

    #[test]
    fn apply_channel_preset_replaces_curve_switches_to_curve_mode_and_persists() {
        let dir = TempDir::new("fctl");
        let opts = options(&dir);
        let daemon = Daemon::new(MockBackend::new(), opts.clone());
        let response = process_request(
            &daemon.inner,
            Request::ApplyChannelPreset {
                channel_id: "gpu".to_string(),
                preset: Preset::Aggressive,
            },
        );
        assert_eq!(response, Response::Ok);

        match process_request(&daemon.inner, Request::GetStatus) {
            Response::Status(status) => {
                let gpu = gpu_channel(&status);
                assert_eq!(gpu.mode, Mode::Curve);
                assert_eq!(gpu.config.mode, Mode::Curve);
                assert_eq!(gpu.config.curve, Preset::Aggressive.points());
                assert!(gpu.target_pct.is_some());
                assert_eq!(gpu.policy, FanControlPolicy::Manual);
                assert!(!gpu.thermal_override);
                // Untouched hwmon channels stay in Auto mode.
                for channel in status.channels.iter().filter(|c| c.id != "gpu") {
                    assert_eq!(channel.mode, Mode::Auto);
                    assert_eq!(channel.policy, FanControlPolicy::Auto);
                    assert_eq!(channel.target_pct, None);
                }
            }
            other => panic!("unexpected response: {other:?}"),
        }
        let on_disk = fanctl_core::load_config(&opts.config_path).expect("config persisted");
        let gpu = on_disk.channel("gpu").expect("gpu on disk");
        assert_eq!(gpu.curve, Preset::Aggressive.points());
        assert_eq!(gpu.mode, Mode::Curve);
    }

    #[test]
    fn set_channel_mode_manual_re_evaluates_immediately_and_ramp_limits_follow_up_changes() {
        let dir = TempDir::new("fctl");
        let opts = options(&dir);
        let daemon = Daemon::new(MockBackend::new(), opts.clone());

        let response = process_request(
            &daemon.inner,
            Request::SetChannelMode {
                channel_id: "gpu".to_string(),
                mode: Mode::Manual { speed_pct: 60 },
            },
        );
        assert_eq!(response, Response::Ok);
        match process_request(&daemon.inner, Request::GetStatus) {
            Response::Status(status) => {
                let gpu = gpu_channel(&status);
                assert_eq!(gpu.mode, Mode::Manual { speed_pct: 60 });
                assert_eq!(gpu.target_pct, Some(60));
                assert_eq!(gpu.policy, FanControlPolicy::Manual);
                assert!(!gpu.thermal_override);
            }
            other => panic!("unexpected response: {other:?}"),
        }

        let response = process_request(
            &daemon.inner,
            Request::SetChannelMode {
                channel_id: "gpu".to_string(),
                mode: Mode::Manual { speed_pct: 100 },
            },
        );
        assert_eq!(response, Response::Ok);
        assert_eq!(
            gpu_channel(&response_status(process_request(
                &daemon.inner,
                Request::GetStatus
            )))
            .target_pct,
            Some(65)
        );
        {
            let mut inner = lock_inner(&daemon.inner);
            inner.poll_once();
            assert_eq!(inner.status().channels[0].target_pct, Some(70));
            inner.poll_once();
            assert_eq!(inner.status().channels[0].target_pct, Some(75));
        }
    }

    #[test]
    fn reset_channel_auto_restores_driver_control_and_persists() {
        let dir = TempDir::new("fctl");
        let opts = options(&dir);
        let mock = MockBackend::new();
        let restore_count = mock.restore_count.clone();
        let daemon = Daemon::new(mock, opts.clone());

        assert_eq!(
            process_request(
                &daemon.inner,
                Request::SetChannelMode {
                    channel_id: "gpu".to_string(),
                    mode: Mode::Manual { speed_pct: 70 },
                }
            ),
            Response::Ok
        );
        assert_eq!(restore_count.load(Ordering::SeqCst), 0);

        assert_eq!(
            process_request(
                &daemon.inner,
                Request::ResetChannelAuto {
                    channel_id: "gpu".to_string(),
                }
            ),
            Response::Ok
        );
        assert_eq!(restore_count.load(Ordering::SeqCst), 1);
        match process_request(&daemon.inner, Request::GetStatus) {
            Response::Status(status) => {
                let gpu = gpu_channel(&status);
                assert_eq!(gpu.mode, Mode::Auto);
                assert_eq!(gpu.target_pct, None);
                assert_eq!(gpu.policy, FanControlPolicy::Auto);
                assert!(!gpu.thermal_override);
            }
            other => panic!("unexpected response: {other:?}"),
        }
        assert_eq!(
            fanctl_core::load_config(&opts.config_path)
                .unwrap()
                .channel("gpu")
                .unwrap()
                .mode,
            Mode::Auto
        );

        {
            let mut inner = lock_inner(&daemon.inner);
            inner.poll_once();
            inner.poll_once();
        }
        assert_eq!(restore_count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn set_channel_config_normalizes_persists_and_rejects_bad_save_path() {
        let dir = TempDir::new("fctl");
        let mut opts = options(&dir);
        let daemon = Daemon::new(MockBackend::new(), opts.clone());

        let messy = ChannelConfig {
            id: "ignored-id".to_string(),
            mode: Mode::Manual { speed_pct: 200 },
            curve: vec![
                CurvePoint {
                    temp_c: 90.0,
                    speed_pct: 90,
                },
                CurvePoint {
                    temp_c: 30.0,
                    speed_pct: 10,
                },
                CurvePoint {
                    temp_c: f32::NAN,
                    speed_pct: 20,
                },
            ],
            hysteresis_c: 40.0,
            ramp_step_pct: 5,
            ..ChannelConfig::default_gpu()
        };
        assert_eq!(
            process_request(
                &daemon.inner,
                Request::SetChannelConfig {
                    channel_id: "gpu".to_string(),
                    config: messy.clone(),
                }
            ),
            Response::Ok
        );
        let mut expected = messy.normalized();
        expected.id = "gpu".to_string();
        let status = response_status(process_request(&daemon.inner, Request::GetStatus));
        let gpu = gpu_channel(&status);
        assert_eq!(gpu.config, expected);
        assert_eq!(gpu.mode, Mode::Manual { speed_pct: 100 });
        let assembled = FanConfig {
            poll_interval_ms: status.poll_interval_ms,
            channels: status
                .channels
                .iter()
                .map(|channel| channel.config.clone())
                .collect(),
        };
        assert_eq!(
            fanctl_core::load_config(&opts.config_path).expect("persisted"),
            assembled
        );

        // Unknown channels are rejected without changing state.
        match process_request(
            &daemon.inner,
            Request::SetChannelMode {
                channel_id: "missing".to_string(),
                mode: Mode::Curve,
            },
        ) {
            Response::Error(message) => assert!(message.contains("unknown channel"), "{message}"),
            other => panic!("expected error, got {other:?}"),
        }

        // Point the config path at a directory: saving must fail, the RPC
        // must report an error, and in-memory state must remain unchanged.
        opts.config_path = dir.path().to_path_buf();
        let second = Daemon::new(MockBackend::new(), opts);
        match process_request(
            &second.inner,
            Request::SetChannelMode {
                channel_id: "gpu".to_string(),
                mode: Mode::Manual { speed_pct: 30 },
            },
        ) {
            Response::Error(message) => assert!(
                message.contains("failed to persist configuration"),
                "{message}"
            ),
            other => panic!("expected error, got {other:?}"),
        }
        match process_request(&second.inner, Request::GetStatus) {
            Response::Status(status) => assert_eq!(gpu_channel(&status).mode, Mode::Auto),
            other => panic!("unexpected response: {other:?}"),
        }
    }

    #[test]
    fn pump_floor_is_enforced_through_rpc_and_preset_applies_floor() {
        let dir = TempDir::new("fctl");
        let opts = options(&dir);
        let daemon = Daemon::new(MockBackend::new(), opts.clone());
        let pump_id = "hwmon:nct6686:pwm2";

        assert_eq!(
            process_request(
                &daemon.inner,
                Request::SetChannelMode {
                    channel_id: pump_id.to_string(),
                    mode: Mode::Manual { speed_pct: 10 },
                }
            ),
            Response::Ok
        );
        let status = response_status(process_request(&daemon.inner, Request::GetStatus));
        let pump = pump_channel(&status);
        assert_eq!(pump.mode, Mode::Manual { speed_pct: 50 });
        assert_eq!(pump.target_pct, Some(50));
        assert_eq!(pump.config.min_speed_pct, 50);

        assert_eq!(
            process_request(
                &daemon.inner,
                Request::ApplyChannelPreset {
                    channel_id: pump_id.to_string(),
                    preset: Preset::Quiet,
                }
            ),
            Response::Ok
        );
        let status = response_status(process_request(&daemon.inner, Request::GetStatus));
        let pump = pump_channel(&status);
        assert_eq!(pump.mode, Mode::Curve);
        assert_eq!(pump.config.curve, Preset::Quiet.points_with_floor(50));
        assert!(pump.config.curve.iter().all(|point| point.speed_pct >= 50));
    }

    #[test]
    fn history_is_bounded_per_channel_and_timestamps_are_sane() {
        let dir = TempDir::new("fctl");
        let daemon = Daemon::new(MockBackend::new(), options(&dir));
        {
            let mut inner = lock_inner(&daemon.inner);
            for _ in 0..(MAX_HISTORY_SAMPLES + 25) {
                inner.poll_once();
            }
            for runtime in &inner.channels {
                assert_eq!(runtime.history.len(), MAX_HISTORY_SAMPLES);
                assert!(runtime.history.front().unwrap().timestamp_s > 1_600_000_000);
                assert!(runtime.history.back().unwrap().target_pct.is_none());
            }
        }
        match process_request(&daemon.inner, Request::GetStatus) {
            Response::Status(status) => {
                assert_eq!(status.channels.len(), 3);
                for channel in &status.channels {
                    assert_eq!(channel.history.len(), MAX_HISTORY_SAMPLES);
                }
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    #[test]
    fn identify_channel_pulses_and_expires_without_touching_disk() {
        let dir = TempDir::new("fctl");
        let opts = options(&dir);
        let daemon = Daemon::new(MockBackend::new(), opts.clone());
        let pump_id = "hwmon:nct6686:pwm2";

        assert_eq!(
            process_request(
                &daemon.inner,
                Request::IdentifyChannel {
                    channel_id: pump_id.to_string(),
                    duration_s: 1,
                }
            ),
            Response::Ok
        );
        let status = response_status(process_request(&daemon.inner, Request::GetStatus));
        let pump = pump_channel(&status);
        assert!(pump.identifying);
        assert_eq!(pump.target_pct, Some(80));
        assert_eq!(pump.mode, Mode::Auto);
        // Identify never writes the reconciled configuration to disk.
        assert!(!opts.config_path.exists());

        // Expire the identify deadline manually and poll: Auto resumes.
        {
            let mut inner = lock_inner(&daemon.inner);
            let index = inner.channel_index(pump_id).unwrap();
            inner.channels[index].identify_until = Some(Instant::now() - Duration::from_secs(1));
            inner.poll_once();
        }
        let status = response_status(process_request(&daemon.inner, Request::GetStatus));
        let pump = pump_channel(&status);
        assert!(!pump.identifying);
        assert_eq!(pump.target_pct, None);
        assert_eq!(pump.policy, FanControlPolicy::Auto);
    }

    #[test]
    fn reset_all_auto_sets_every_channel_to_auto_and_cancels_identify() {
        let dir = TempDir::new("fctl");
        let opts = options(&dir);
        let daemon = Daemon::new(MockBackend::new(), opts.clone());

        for (channel_id, mode) in [
            ("gpu", Mode::Manual { speed_pct: 55 }),
            ("hwmon:nct6686:pwm1", Mode::Curve),
            ("hwmon:nct6686:pwm2", Mode::Curve),
        ] {
            assert_eq!(
                process_request(
                    &daemon.inner,
                    Request::SetChannelMode {
                        channel_id: channel_id.to_string(),
                        mode,
                    }
                ),
                Response::Ok
            );
        }
        assert_eq!(
            process_request(
                &daemon.inner,
                Request::IdentifyChannel {
                    channel_id: "hwmon:nct6686:pwm1".to_string(),
                    duration_s: 5,
                }
            ),
            Response::Ok
        );

        assert_eq!(
            process_request(&daemon.inner, Request::ResetAllAuto),
            Response::Ok
        );
        let status = response_status(process_request(&daemon.inner, Request::GetStatus));
        for channel in &status.channels {
            assert_eq!(channel.mode, Mode::Auto);
            assert_eq!(channel.target_pct, None);
            assert!(!channel.identifying);
            assert_eq!(channel.policy, FanControlPolicy::Auto);
        }
        let on_disk = fanctl_core::load_config(&opts.config_path).expect("persisted");
        assert!(on_disk.channels.iter().all(|c| c.mode == Mode::Auto));
    }

    #[test]
    fn invalid_request_json_yields_error_response() {
        let error = serde_json::from_str::<Request>("nonsense").expect_err("must fail");
        let response = Response::Error(format!("invalid request: {error}"));
        match response {
            Response::Error(message) => assert!(message.contains("invalid request")),
            other => panic!("unexpected response: {other:?}"),
        }
    }

    #[test]
    fn effective_poll_interval_clamps_override_and_falls_back_to_config() {
        let dir = TempDir::new("fctl");
        let opts = DaemonOptions {
            socket_path: dir.join("d.sock"),
            config_path: dir.join("c.toml"),
            poll_interval_override: Some(1),
        };
        let daemon = Daemon::new(MockBackend::new(), opts);
        {
            let mut inner = lock_inner(&daemon.inner);
            assert_eq!(inner.effective_poll_interval_ms(), MIN_OVERRIDE_POLL_MS);
            inner.poll_interval_override = Some(u64::MAX);
            assert_eq!(inner.effective_poll_interval_ms(), MAX_OVERRIDE_POLL_MS);
            inner.poll_interval_override = None;
            inner.config.poll_interval_ms = 750;
            assert_eq!(inner.effective_poll_interval_ms(), 750);
        }

        let opts = DaemonOptions {
            socket_path: dir.join("d.sock"),
            config_path: dir.join("c.toml"),
            poll_interval_override: Some(250),
        };
        let daemon = Daemon::new(MockBackend::new(), opts);
        assert_eq!(lock_inner(&daemon.inner).effective_poll_interval_ms(), 250);
    }
}
