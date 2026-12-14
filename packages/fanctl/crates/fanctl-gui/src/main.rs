//! `fanctl-gui` — the Rune desktop front-end for `fanctl`.
//!
//! A dark, high-contrast hardware utility: a live telemetry bar, a channel tab
//! strip (GPU + motherboard hwmon PWM channels), an interactive piecewise-linear
//! fan-curve editor with draggable control points, a dynamic `85°C`/`90°C` safety
//! zone, an AIO-pump minimum-speed safety floor, a telemetry history sparkline,
//! and a compact control sidebar (mode, sensor & safety, presets, tuning,
//! apply/reset).
//!
//! Run the window:            `fanctl` (connects to `fanctld` via its Unix socket)
//! Offline deterministic UI:   `fanctl --mock`
//! Headless snapshot:          `fanctl --snap out.png --scene default|cpu|pump|manual|hot`
//! Custom socket:              `fanctl --socket /path/to/daemon.sock` (or `FANCTL_SOCKET`)

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fanctl_core::{
    AIO_PUMP_DEFAULT_MIN_SPEED, AIO_PUMP_MIN_SPEED_FLOOR, ChannelConfig, ChannelKind, ChannelRole,
    ChannelSample, ChannelStatus, CurvePoint, DaemonStatus, FanControlPolicy, IDENTIFY_SPEED_PCT,
    MAX_HISTORY_SAMPLES, Mode, Preset, Request, Response, TempSource, DEFAULT_SOCKET_PATH,
    interpolate_curve, send_request,
};
use rune::{
    AppSpec, Color, Cursor, Cx, Drag, El, LineCap, Phase, ScrollSpec, Shape, TextStyle, Tx, Waker,
    canvas, col, el, row, spacer, text,
};

// ---------------------------------------------------------------------------
// Geometry & limits
// ---------------------------------------------------------------------------

const WIN_W: f32 = 1040.0;
const WIN_H: f32 = 720.0;
const MIN_WIN_W: f32 = 920.0;
const MIN_WIN_H: f32 = 620.0;

const PAD: f32 = 16.0;
const TOP_H: f32 = 72.0;
const TAB_BAR_H: f32 = 42.0;
const MAIN_GAP: f32 = 10.0;
const SIDEBAR_W: f32 = 296.0;
const HISTORY_H: f32 = 102.0;
const CARD_PAD: f32 = 12.0;
const CURVE_HEADER_H: f32 = 28.0;
const CURVE_GAP: f32 = 8.0;
const YLABEL_W: f32 = 34.0;
const YLABEL_GAP: f32 = 8.0;
const PLOT_TICK_GAP: f32 = 6.0;
const TICK_ROW_H: f32 = 16.0;
const TILE_W: f32 = 78.0;

/// Inset of the drawn curve area from the plot box edges (points).
const PLOT_INSET: f32 = 6.0;

/// Horizontal temperature domain of the graph (`20°C` at the left edge, `105°C` at the right).
const TEMP_MIN: f32 = 20.0;
const TEMP_MAX: f32 = 105.0;
/// Evenly spaced X-axis grid lines / tick labels (4 exact 20°C intervals).
const TEMP_TICKS: [f32; 5] = [20.0, 40.0, 60.0, 80.0, 100.0];
/// Control points live within `20°C ..= safety_threshold`.
const POINT_TEMP_MIN: f32 = 20.0;
const MIN_POINTS: usize = 2;
const MAX_POINTS: usize = 10;

/// Fan minimum-speed floor limits shown by the sidebar stepper.
const FAN_MAX_FLOOR_PCT: u8 = 60;
const PUMP_MAX_FLOOR_PCT: u8 = 80;

const MOCK_GPU: &str = "NVIDIA GeForce RTX 2070 SUPER";
const MOCK_CPU: &str = "AMD Ryzen 7 7800X3D";
const WORKER_POLL_INTERVAL: Duration = Duration::from_millis(900);

// ---------------------------------------------------------------------------
// Palette: decoded sRGB hex (Rune's `Color::srgb` converts to linear light).
// ---------------------------------------------------------------------------

#[inline]
fn c(hex: u32) -> Color {
    Color::srgb(hex)
}

fn bg() -> Color {
    c(0x0b0e14)
}
fn card_bg() -> Color {
    c(0x131822)
}
fn inset_bg() -> Color {
    c(0x0d121b)
}
fn border() -> Color {
    c(0x232b3a)
}
fn text_hi() -> Color {
    c(0xedf2f7)
}
fn text_mid() -> Color {
    c(0xc3cedd)
}
fn text_muted() -> Color {
    c(0x8b97ab)
}
fn text_dim() -> Color {
    c(0x55617a)
}
fn cyan() -> Color {
    c(0x38bdf8)
}
fn cyan_soft() -> Color {
    c(0x7dd3fc)
}
fn amber() -> Color {
    c(0xf59e0b)
}
fn red() -> Color {
    c(0xef4444)
}
fn red_soft() -> Color {
    c(0xf87171)
}
fn emerald() -> Color {
    c(0x10b981)
}
fn slate() -> Color {
    c(0x64748b)
}
fn control_bg() -> Color {
    c(0x1b2434)
}
fn control_border() -> Color {
    c(0x2c3a52)
}
fn ink_on_cyan() -> Color {
    c(0x06121c)
}

fn temp_color(temp_c: f32) -> Color {
    if temp_c >= 80.0 {
        red()
    } else if temp_c >= 65.0 {
        amber()
    } else {
        emerald()
    }
}

// ---------------------------------------------------------------------------
// Curve plot geometry (exact pixel mapping shared by Shape, nodes, and drags)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct PlotGeom {
    w: f32,
    h: f32,
}

impl PlotGeom {
    fn inner_w(self) -> f32 {
        (self.w - 2.0 * PLOT_INSET).max(1.0)
    }

    fn inner_h(self) -> f32 {
        (self.h - 2.0 * PLOT_INSET).max(1.0)
    }

    /// Pixel x for a temperature (`20°C..=100°C` maps across the inset drawing width).
    fn x(self, temp_c: f32) -> f32 {
        let f = ((temp_c - TEMP_MIN) / (TEMP_MAX - TEMP_MIN)).clamp(0.0, 1.0);
        PLOT_INSET + f * self.inner_w()
    }

    /// Pixel y for a fan speed (`0%` at the bottom, `100%` at the top).
    fn y(self, speed_pct: f32) -> f32 {
        let f = (speed_pct / 100.0).clamp(0.0, 1.0);
        PLOT_INSET + (1.0 - f) * self.inner_h()
    }

    /// Fraction of the plot box width for a temperature; used by `absolute_frac` nodes.
    fn fx(self, temp_c: f32) -> f32 {
        self.x(temp_c) / self.w.max(1.0)
    }

    /// Fraction of the plot box height for a fan speed; used by `absolute_frac` nodes.
    fn fy(self, speed_pct: f32) -> f32 {
        self.y(speed_pct) / self.h.max(1.0)
    }

    /// Temperature change per point of horizontal pointer travel.
    fn temp_per_px(self) -> f32 {
        (TEMP_MAX - TEMP_MIN) / self.inner_w()
    }

    /// Fan-speed change (in percent) per point of vertical pointer travel.
    fn speed_per_px(self) -> f32 {
        100.0 / self.inner_h()
    }
}

// ---------------------------------------------------------------------------
// App state
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Mock,
    Live,
    Offline,
}

#[derive(Clone, Copy, Debug)]
enum ModeChoice {
    Curve,
    Manual,
    Auto,
}

#[derive(Clone, Copy, Debug)]
struct DragOrigin {
    idx: usize,
    temp_c: f32,
    speed_pct: u8,
}

/// Per-channel live telemetry plus the locally editable configuration.
struct ChannelUiState {
    // Live telemetry (from `fanctld`, or deterministic mock/scene data).
    id: String,
    label: String,
    kind: ChannelKind,
    effective_temp_c: f32,
    fan_pct: u8,
    rpm: Option<u32>,
    target_pct: Option<u8>,
    policy: FanControlPolicy,
    thermal_override: bool,
    identifying: bool,
    history: Vec<ChannelSample>,
    // Local editable configuration (synced unless `dirty` / `pending_apply`).
    config: ChannelConfig,
    selected_point: usize,
    dirty: bool,
    pending_apply: Option<ChannelConfig>,
}

impl ChannelUiState {
    fn from_status(status: &ChannelStatus) -> Self {
        let selected_point = status.config.curve.len().saturating_sub(1).min(2);
        Self {
            id: status.id.clone(),
            label: status.label.clone(),
            kind: status.kind.clone(),
            effective_temp_c: status.effective_temp_c,
            fan_pct: status.fan_pct,
            rpm: status.rpm,
            target_pct: status.target_pct,
            policy: status.policy,
            thermal_override: status.thermal_override,
            identifying: status.identifying,
            history: status.history.clone(),
            config: status.config.clone(),
            selected_point,
            dirty: false,
            pending_apply: None,
        }
    }

    /// Effective minimum speed floor for this channel's role and local config.
    fn floor(&self) -> u8 {
        self.config.role.enforced_min_speed(self.config.min_speed_pct)
    }

    fn is_aio_pump(&self) -> bool {
        self.config.role == ChannelRole::AioPump
    }

    fn is_hwmon(&self) -> bool {
        matches!(&self.kind, ChannelKind::HwmonPwm { .. })
    }

    /// Hard thermal-override temperature threshold for the channel's temperature source.
    fn safety_c(&self) -> f32 {
        self.config.temp_source.safety_threshold_c()
    }
}

fn empty_channel_state() -> ChannelUiState {
    let config = ChannelConfig::default_gpu();
    ChannelUiState {
        id: config.id.clone(),
        label: config.label.clone(),
        kind: ChannelKind::NvidiaGpu,
        effective_temp_c: 0.0,
        fan_pct: 0,
        rpm: None,
        target_pct: None,
        policy: FanControlPolicy::Unknown(0),
        thermal_override: false,
        identifying: false,
        history: Vec::new(),
        config,
        selected_point: 0,
        dirty: false,
        pending_apply: None,
    }
}

struct State {
    // Channels (GPU + hwmon), in discovery/status order.
    channels: Vec<ChannelUiState>,
    active_channel: usize,
    // Global system telemetry.
    gpu_name: String,
    gpu_temp_c: f32,
    gpu_power_w: f32,
    gpu_pstate: u32,
    cpu_temp_c: Option<f32>,
    cpu_name: Option<String>,
    poll_interval_ms: u64,
    // UI interaction / plumbing state.
    source: Source,
    daemon_error: Option<String>,
    drag: Option<DragOrigin>,
    // Daemon plumbing (None in mock/headless/snapshot runs).
    daemon: Option<DaemonHandle>,
    socket: PathBuf,
    want_daemon: bool,
    poll_seq: u64,
    // Interactive `--mock` animation (disabled for headless snapshots so scenes are deterministic).
    mock_animate: bool,
    mock_tick: i64,
}

impl State {
    /// Deterministic mock state matching the `default` scene (GPU + CPU radiator + AIO pump).
    fn mock() -> Self {
        Self {
            channels: vec![mock_gpu_channel(), mock_cpu_channel(), mock_pump_channel()],
            active_channel: 0,
            gpu_name: MOCK_GPU.to_string(),
            gpu_temp_c: 58.0,
            gpu_power_w: 124.5,
            gpu_pstate: 2,
            cpu_temp_c: Some(54.0),
            cpu_name: Some(MOCK_CPU.to_string()),
            poll_interval_ms: 1000,
            source: Source::Mock,
            daemon_error: None,
            drag: None,
            daemon: None,
            socket: PathBuf::new(),
            want_daemon: false,
            poll_seq: 0,
            mock_animate: false,
            mock_tick: i64::MIN,
        }
    }

    fn active_index(&self) -> usize {
        if self.channels.is_empty() {
            0
        } else {
            self.active_channel.min(self.channels.len() - 1)
        }
    }

    fn active_channel_ref(&self) -> Option<&ChannelUiState> {
        self.channels.get(self.active_index())
    }

    fn select_channel(&mut self, idx: usize) {
        if idx < self.channels.len() {
            self.active_channel = idx;
            self.drag = None;
        }
    }

    // ----- telemetry preview helpers ------------------------------------------------

    fn refresh_target(&mut self, idx: usize) {
        if let Some(ch) = self.channels.get_mut(idx) {
            ch.target_pct = preview_target_for(ch);
        }
    }

    /// Recomputes effective temperature, thermal override, and preview target for
    /// channel `idx` from the global GPU/CPU sensor readings and its local config.
    fn refresh_from_sensors(&mut self, idx: usize) {
        if idx >= self.channels.len() {
            return;
        }
        let gpu = self.gpu_temp_c;
        let cpu = self.cpu_temp_c;
        let ch = &mut self.channels[idx];
        ch.effective_temp_c = ch
            .config
            .temp_source
            .effective_temp(Some(gpu), cpu)
            .filter(|temp| temp.is_finite())
            .unwrap_or(gpu);
        ch.thermal_override = ch
            .config
            .temp_source
            .is_thermal_override(Some(gpu), cpu);
        ch.target_pct = preview_target_for(ch);
    }

    // ----- actions ------------------------------------------------------------------

    fn choose_mode(&mut self, choice: ModeChoice) {
        if self.channels.is_empty() {
            return;
        }
        let ci = self.active_index();
        let id;
        {
            let ch = &mut self.channels[ci];
            let floor = ch.floor();
            let mode = match choice {
                ModeChoice::Curve => Mode::Curve,
                ModeChoice::Auto => Mode::Auto,
                ModeChoice::Manual => {
                    let speed = match ch.config.mode {
                        Mode::Manual { speed_pct } => speed_pct.clamp(floor, 100),
                        _ => ch.fan_pct.clamp(floor, 100),
                    };
                    Mode::Manual { speed_pct: speed }
                }
            };
            if ch.config.mode != mode {
                ch.config.mode = mode;
                ch.dirty = true;
            }
            id = ch.id.clone();
        }
        self.refresh_target(ci);
        self.send(Request::SetChannelMode {
            channel_id: id,
            mode: match choice {
                ModeChoice::Curve => Mode::Curve,
                ModeChoice::Auto => Mode::Auto,
                ModeChoice::Manual => match self.channels[ci].config.mode {
                    Mode::Manual { speed_pct } => Mode::Manual { speed_pct },
                    _ => Mode::Curve,
                },
            },
        });
    }

    fn apply_preset(&mut self, preset: Preset) {
        if self.channels.is_empty() {
            return;
        }
        let ci = self.active_index();
        let id;
        {
            let ch = &mut self.channels[ci];
            let floor = ch.floor();
            ch.config.curve = preset.points_with_floor(floor);
            ch.config.mode = Mode::Curve;
            ch.selected_point = ch
                .selected_point
                .min(ch.config.curve.len().saturating_sub(1));
            ch.dirty = true;
            id = ch.id.clone();
        }
        self.refresh_target(ci);
        self.send(Request::ApplyChannelPreset {
            channel_id: id,
            preset,
        });
    }

    fn set_manual_speed(&mut self, speed_pct: u8) {
        if self.channels.is_empty() {
            return;
        }
        let ci = self.active_index();
        let ch = &mut self.channels[ci];
        let floor = ch.floor();
        let speed_pct = speed_pct.clamp(floor, 100);
        let mode = Mode::Manual { speed_pct };
        if ch.config.mode != mode {
            ch.config.mode = mode;
            ch.dirty = true;
        }
        ch.target_pct = preview_target_for(ch);
    }

    fn adjust_manual(&mut self, delta_pct: i32) {
        if self.channels.is_empty() {
            return;
        }
        let ci = self.active_index();
        let ch = &self.channels[ci];
        let floor = ch.floor();
        let current = match ch.config.mode {
            Mode::Manual { speed_pct } => speed_pct,
            _ => ch.fan_pct,
        };
        let next = (i32::from(current) + delta_pct).clamp(i32::from(floor), 100) as u8;
        self.set_manual_speed(next);
    }

    fn adjust_hysteresis(&mut self, delta_c: f32) {
        if self.channels.is_empty() {
            return;
        }
        let ci = self.active_index();
        let ch = &mut self.channels[ci];
        let next = (((ch.config.hysteresis_c + delta_c) * 2.0).round() / 2.0).clamp(0.0, 15.0);
        if (next - ch.config.hysteresis_c).abs() > 1e-4 {
            ch.config.hysteresis_c = next;
            ch.dirty = true;
        }
    }

    fn adjust_ramp(&mut self, delta_pct: i32) {
        if self.channels.is_empty() {
            return;
        }
        let ci = self.active_index();
        let ch = &mut self.channels[ci];
        let next = (i32::from(ch.config.ramp_step_pct) + delta_pct).clamp(1, 25) as u8;
        if next != ch.config.ramp_step_pct {
            ch.config.ramp_step_pct = next;
            ch.dirty = true;
        }
    }

    /// Steps the active channel's minimum speed floor by `delta_pct` (5% steps),
    /// clamped to the role's allowed range and re-clamping curve + manual speed.
    fn adjust_floor(&mut self, delta_pct: i32) {
        if self.channels.is_empty() {
            return;
        }
        let ci = self.active_index();
        let changed;
        {
            let ch = &mut self.channels[ci];
            let is_pump = ch.is_aio_pump();
            let min_floor = if is_pump { AIO_PUMP_MIN_SPEED_FLOOR } else { 0 };
            let max_floor = if is_pump {
                PUMP_MAX_FLOOR_PCT
            } else {
                FAN_MAX_FLOOR_PCT
            };
            let current = ch.floor();
            let next = (i32::from(current) + delta_pct)
                .clamp(i32::from(min_floor), i32::from(max_floor)) as u8;
            if next == ch.config.min_speed_pct {
                changed = false;
            } else {
                ch.config.min_speed_pct = next;
                clamp_channel_floor(ch);
                ch.dirty = true;
                changed = true;
            }
        }
        if changed {
            self.refresh_target(ci);
        }
    }

    /// Switches the active channel between fan and AIO pump roles. Selecting
    /// `AioPump` raises the minimum speed floor to at least 50% and clamps every
    /// curve point and manual speed to the new enforced floor.
    fn set_role(&mut self, role: ChannelRole) {
        if self.channels.is_empty() {
            return;
        }
        let ci = self.active_index();
        let target_role = if role == ChannelRole::AioPump {
            ChannelRole::AioPump
        } else {
            ChannelRole::CpuFan
        };
        let changed;
        {
            let ch = &mut self.channels[ci];
            if ch.config.role == target_role {
                changed = false;
            } else {
                ch.config.role = target_role;
                if target_role == ChannelRole::AioPump {
                    ch.config.min_speed_pct = ch
                        .config
                        .min_speed_pct
                        .max(AIO_PUMP_DEFAULT_MIN_SPEED);
                } else {
                    ch.config.min_speed_pct = ch.config.min_speed_pct.min(FAN_MAX_FLOOR_PCT);
                }
                clamp_channel_floor(ch);
                ch.dirty = true;
                changed = true;
            }
        }
        if changed {
            self.refresh_target(ci);
        }
    }

    /// Switches the active channel's temperature source and recomputes effective
    /// temperature, override state, and preview target. Curve temperatures are
    /// clamped to the new source's safety threshold.
    fn set_temp_source(&mut self, source: TempSource) {
        if self.channels.is_empty() {
            return;
        }
        let ci = self.active_index();
        let changed;
        {
            let ch = &mut self.channels[ci];
            if ch.config.temp_source == source {
                changed = false;
            } else {
                ch.config.temp_source = source;
                let safety_c = source.safety_threshold_c();
                let floor = ch.floor();
                for point in &mut ch.config.curve {
                    point.temp_c = point.temp_c.clamp(POINT_TEMP_MIN, safety_c);
                    point.speed_pct = point.speed_pct.clamp(floor.min(100), 100);
                }
                ch.selected_point = ch
                    .selected_point
                    .min(ch.config.curve.len().saturating_sub(1));
                ch.dirty = true;
                changed = true;
            }
        }
        if changed {
            self.refresh_from_sensors(ci);
        }
    }

    /// Pulses the active channel at the identify speed for 3 seconds. In mock /
    /// headless mode the identifying flag flips immediately for visual feedback.
    fn identify(&mut self) {
        if self.channels.is_empty() {
            return;
        }
        let ci = self.active_index();
        let id = self.channels[ci].id.clone();
        if self.source == Source::Mock {
            self.channels[ci].identifying = true;
        }
        self.send(Request::IdentifyChannel {
            channel_id: id,
            duration_s: 3,
        });
    }

    /// Inserts a new control point in the widest gap (relative to the active
    /// channel's editable `20..=safety` domain), with speed interpolated from
    /// the existing curve and clamped to the enforced floor.
    fn add_point(&mut self) -> bool {
        if self.channels.is_empty() {
            return false;
        }
        let ci = self.active_index();
        let safety_c = self.channels[ci].safety_c();
        let floor = self.channels[ci].floor();
        let ch = &mut self.channels[ci];
        let mut pts = ch.config.curve.clone();
        if pts.len() >= MAX_POINTS || pts.is_empty() {
            return false;
        }
        pts.sort_by(|a, b| a.temp_c.total_cmp(&b.temp_c));

        // Candidate gaps: [20, p0], [p0, p1], ..., [pn, safety]. Pick the widest.
        let mut best: Option<(f32, usize, f32, f32)> = None;
        let mut prev = POINT_TEMP_MIN;
        for (i, p) in pts.iter().enumerate() {
            let high = p.temp_c.clamp(POINT_TEMP_MIN, safety_c);
            let gap = high - prev;
            if gap >= 3.0 && best.is_none_or(|b| gap > b.0) {
                best = Some((gap, i, prev, high));
            }
            prev = prev.max(high);
        }
        let tail_gap = (safety_c - prev).max(0.0);
        if tail_gap >= 3.0 && best.is_none_or(|b| tail_gap > b.0) {
            best = Some((tail_gap, pts.len(), prev, safety_c));
        }
        let Some((_, at, low, high)) = best else {
            return false;
        };
        let mid = ((low + high) * 0.5).round().clamp(low + 1.0, high - 1.0);
        let speed_pct = interpolate_curve(&pts, mid).clamp(floor, 100);
        pts.insert(
            at,
            CurvePoint {
                temp_c: mid,
                speed_pct,
            },
        );
        ch.config.curve = pts;
        ch.selected_point = at;
        ch.dirty = true;
        ch.target_pct = preview_target_for(ch);
        true
    }

    /// Removes the selected control point, keeping at least [`MIN_POINTS`] anchors.
    fn delete_point(&mut self) -> bool {
        if self.channels.is_empty() {
            return false;
        }
        let ci = self.active_index();
        let ch = &mut self.channels[ci];
        if ch.config.curve.len() <= MIN_POINTS {
            return false;
        }
        let idx = ch.selected_point.min(ch.config.curve.len() - 1);
        ch.config.curve.remove(idx);
        ch.selected_point = idx.min(ch.config.curve.len() - 1);
        ch.dirty = true;
        ch.target_pct = preview_target_for(ch);
        true
    }

    /// Applies the pending drag of control point `idx` for this gesture phase.
    #[allow(clippy::too_many_arguments)]
    fn drag_curve_point(
        &mut self,
        idx: usize,
        phase: Phase,
        dx: f32,
        dy: f32,
        geom: PlotGeom,
        cancelled: bool,
    ) {
        if self.channels.is_empty() {
            self.drag = None;
            return;
        }
        let ci = self.active_index();
        let safety_c = self.channels[ci].safety_c();
        let floor = self.channels[ci].floor();
        let ch = &mut self.channels[ci];
        if idx >= ch.config.curve.len() {
            self.drag = None;
            return;
        }
        match phase {
            Phase::Down => {
                ch.selected_point = idx;
                let p = ch.config.curve[idx];
                self.drag = Some(DragOrigin {
                    idx,
                    temp_c: p.temp_c,
                    speed_pct: p.speed_pct,
                });
            }
            Phase::Move | Phase::Up => {
                let origin = self.drag.unwrap_or_else(|| {
                    let p = ch.config.curve[idx];
                    DragOrigin {
                        idx,
                        temp_c: p.temp_c,
                        speed_pct: p.speed_pct,
                    }
                });
                if origin.idx != idx {
                    if phase == Phase::Up {
                        self.drag = None;
                    }
                    return;
                }
                if phase == Phase::Up && cancelled {
                    // Escape / lost capture: restore the point where the drag began.
                    if idx < ch.config.curve.len() {
                        ch.config.curve[idx] = CurvePoint {
                            temp_c: origin.temp_c,
                            speed_pct: origin.speed_pct,
                        };
                        ch.target_pct = preview_target_for(ch);
                    }
                    self.drag = None;
                    return;
                }

                let n = ch.config.curve.len();
                let raw_temp = origin.temp_c + dx * geom.temp_per_px();
                let raw_speed = f32::from(origin.speed_pct) - dy * geom.speed_per_px();

                // Keep the point strictly between its neighbours so indices never swap mid-drag.
                let min_temp = if idx == 0 {
                    POINT_TEMP_MIN
                } else {
                    (ch.config.curve[idx - 1].temp_c + 1.0).max(POINT_TEMP_MIN)
                };
                let max_temp = if idx + 1 == n {
                    safety_c
                } else {
                    (ch.config.curve[idx + 1].temp_c - 1.0).min(safety_c)
                };
                let temp_c = if min_temp <= max_temp {
                    raw_temp.round().clamp(min_temp, max_temp)
                } else if idx > 0 && idx + 1 < n {
                    // Degenerate neighbours closer than 2°C: hold the midpoint, still sorted.
                    let lo = ch.config.curve[idx - 1].temp_c;
                    let hi = ch.config.curve[idx + 1].temp_c.min(safety_c);
                    ((lo + hi) * 0.5).round().clamp(lo.min(hi), hi)
                } else {
                    origin.temp_c.clamp(POINT_TEMP_MIN, safety_c)
                };
                let speed_pct = raw_speed.round().clamp(f32::from(floor), 100.0) as u8;

                let previous = ch.config.curve[idx];
                if previous.temp_c != temp_c || previous.speed_pct != speed_pct {
                    ch.config.curve[idx] = CurvePoint { temp_c, speed_pct };
                    ch.dirty = true;
                    ch.target_pct = preview_target_for(ch);
                }
                if phase == Phase::Up {
                    self.drag = None;
                }
            }
        }
    }

    /// Absolute slider mapping for the manual speed control (`x / w` -> `0..=100%`,
    /// clamped to the active channel's enforced floor).
    fn drag_manual_slider(&mut self, x: f32, w: f32) {
        if !(w > 0.0) {
            return;
        }
        let frac = (x / w).clamp(0.0, 1.0);
        let speed_pct = (frac * 100.0).round() as u8;
        self.set_manual_speed(speed_pct);
    }

    fn apply_changes(&mut self) {
        if self.channels.is_empty() {
            return;
        }
        let ci = self.active_index();
        self.refresh_target(ci);
        let id = self.channels[ci].id.clone();
        if self.want_daemon && self.daemon.is_some() {
            // Optimistically show the applied values; the worker confirms with fresh status.
            let config = self.channels[ci].config.clone();
            self.channels[ci].pending_apply = Some(config.clone());
            self.channels[ci].dirty = false;
            self.send(Request::SetChannelConfig {
                channel_id: id,
                config,
            });
        } else {
            self.channels[ci].dirty = false;
        }
    }

    fn reset_auto(&mut self) {
        if self.channels.is_empty() {
            return;
        }
        let ci = self.active_index();
        let id;
        {
            let ch = &mut self.channels[ci];
            ch.config.mode = Mode::Auto;
            ch.pending_apply = None;
            ch.dirty = false;
            ch.target_pct = preview_target_for(ch);
            id = ch.id.clone();
        }
        self.send(Request::ResetChannelAuto { channel_id: id });
    }

    // ----- daemon plumbing ------------------------------------------------------------

    fn send(&self, request: Request) {
        if let Some(handle) = &self.daemon {
            let _ = handle.cmd_tx.send(request);
        }
    }

    /// Applies a status snapshot from the daemon. Global and per-channel
    /// telemetry always update; a channel's local configuration is preserved
    /// while it has unsaved edits or a pending apply, and otherwise replaced by
    /// the daemon's authoritative config. Channels are synced/added by `id`.
    fn apply_status(&mut self, status: DaemonStatus) {
        self.gpu_name = status.gpu_name;
        self.gpu_temp_c = status.gpu_temp_c;
        self.gpu_power_w = status.gpu_power_w;
        self.gpu_pstate = status.gpu_pstate;
        self.cpu_temp_c = status.cpu_temp_c;
        self.cpu_name = status.cpu_name;
        self.poll_interval_ms = status.poll_interval_ms;

        if status.channels.is_empty() {
            return;
        }

        let active_id = self
            .channels
            .get(self.active_index())
            .map(|ch| ch.id.clone());
        let mut old: Vec<ChannelUiState> = std::mem::take(&mut self.channels);
        let mut next = Vec::with_capacity(status.channels.len());

        for cs in status.channels {
            let existing = old
                .iter()
                .position(|ch| ch.id == cs.id)
                .map(|i| old.remove(i));
            let mut ch = match existing {
                Some(ch) => ch,
                None => ChannelUiState::from_status(&cs),
            };

            // Live telemetry always refreshes.
            ch.label = cs.label;
            ch.kind = cs.kind;
            ch.effective_temp_c = cs.effective_temp_c;
            ch.fan_pct = cs.fan_pct;
            ch.rpm = cs.rpm;
            ch.policy = cs.policy;
            ch.thermal_override = cs.thermal_override;
            ch.identifying = cs.identifying;
            ch.history = cs.history;

            let remote_config = cs.config;
            let accept_remote = if let Some(pending) = ch.pending_apply.take() {
                // Pending apply either confirmed or rejected by the daemon: in both
                // cases the status is authoritative and the optimistic state clears.
                let _confirmed = pending == remote_config;
                ch.dirty = false;
                true
            } else {
                !ch.dirty
            };

            if accept_remote {
                ch.config = remote_config;
                ch.target_pct = cs.target_pct;
                ch.selected_point = ch
                    .selected_point
                    .min(ch.config.curve.len().saturating_sub(1));
            } else {
                // Preserve local edits; preview the target from the local config.
                ch.target_pct = preview_target_for(&ch);
            }
            next.push(ch);
        }

        self.channels = next;
        if let Some(id) = active_id
            && let Some(pos) = self.channels.iter().position(|ch| ch.id == id)
        {
            self.active_channel = pos;
        } else {
            self.active_channel = self.active_channel.min(self.channels.len() - 1);
        }
    }

    /// Deterministic 1 Hz mock telemetry drift for the interactive `--mock` window.
    fn advance_mock(&mut self, tick: i64) {
        let t = tick as f32;
        let gpu_temp = (58.0 + 3.2 * (t * 0.37).sin() + 1.3 * (t * 0.13 + 1.0).sin()).clamp(38.0, 92.0);
        let cpu_temp = (48.0 + 4.5 * (t * 0.21 + 0.7).sin() + 1.5 * (t * 0.5).sin()).clamp(35.0, 95.0);
        self.gpu_temp_c = gpu_temp;
        self.cpu_temp_c = Some(cpu_temp);
        self.gpu_power_w = (98.0 + (gpu_temp - 40.0) * 1.9 + 4.0 * (t * 0.9).sin()).max(40.0);
        self.gpu_pstate = if gpu_temp > 72.0 {
            1
        } else if gpu_temp < 50.0 {
            8
        } else {
            2
        };

        let timestamp_s = 1_700_000_060 + tick.max(0) as u64;
        for ch in &mut self.channels {
            let effective = ch
                .config
                .temp_source
                .effective_temp(Some(gpu_temp), Some(cpu_temp))
                .filter(|temp| temp.is_finite())
                .unwrap_or(gpu_temp);
            ch.effective_temp_c = effective;
            let override_active = ch
                .config
                .temp_source
                .is_thermal_override(Some(gpu_temp), Some(cpu_temp));
            ch.thermal_override = override_active;
            let floor = ch.floor();
            let target = if override_active {
                Some(100)
            } else {
                match ch.config.mode {
                    Mode::Auto => None,
                    Mode::Manual { speed_pct } => Some(speed_pct.clamp(floor, 100)),
                    Mode::Curve => {
                        Some(interpolate_curve(&ch.config.curve, effective).clamp(floor, 100))
                    }
                }
            };
            ch.target_pct = target;
            ch.fan_pct = target.unwrap_or(ch.fan_pct);
            if ch.is_hwmon() {
                let (base_rpm, per_pct) = if ch.is_aio_pump() { (930, 22) } else { (401, 18) };
                ch.rpm = Some(base_rpm + per_pct * u32::from(ch.fan_pct));
            }
            ch.history.push(ChannelSample {
                timestamp_s,
                temp_c: effective,
                fan_pct: ch.fan_pct,
                rpm: ch.rpm,
                target_pct: ch.target_pct,
            });
            if ch.history.len() > MAX_HISTORY_SAMPLES {
                let overflow = ch.history.len() - MAX_HISTORY_SAMPLES;
                ch.history.drain(0..overflow);
            }
        }
    }
}

/// Target the controller would command for a channel's local config at its
/// current telemetry, applying the role floor and hard thermal override.
fn preview_target_for(ch: &ChannelUiState) -> Option<u8> {
    if ch.thermal_override {
        return Some(100);
    }
    let floor = ch.floor();
    match ch.config.mode {
        Mode::Auto => None,
        Mode::Manual { speed_pct } => Some(speed_pct.clamp(floor, 100)),
        Mode::Curve => Some(interpolate_curve(&ch.config.curve, ch.effective_temp_c).clamp(floor, 100)),
    }
}

/// Recomputes one channel's live telemetry fields from the global GPU/CPU
/// sensor readings and its local config (used to keep mock scenes consistent).
fn update_channel_from_sensors(ch: &mut ChannelUiState, gpu: f32, cpu: Option<f32>) {
    ch.effective_temp_c = ch
        .config
        .temp_source
        .effective_temp(Some(gpu), cpu)
        .filter(|temp| temp.is_finite())
        .unwrap_or(gpu);
    ch.thermal_override = ch
        .config
        .temp_source
        .is_thermal_override(Some(gpu), cpu);
    let target = preview_target_for(ch);
    ch.target_pct = target;
    if let Some(fan) = target {
        ch.fan_pct = fan;
        if ch.is_hwmon() {
            let (base_rpm, per_pct) = if ch.is_aio_pump() { (930, 22) } else { (401, 18) };
            ch.rpm = Some(base_rpm + per_pct * u32::from(fan));
        }
    }
}

/// Clamps every curve point's speed and any manual speed to the channel's
/// enforced minimum floor.
fn clamp_channel_floor(ch: &mut ChannelUiState) {
    let floor = ch.floor().min(100);
    for point in &mut ch.config.curve {
        point.speed_pct = point.speed_pct.clamp(floor, 100);
    }
    if let Mode::Manual { speed_pct } = &mut ch.config.mode {
        *speed_pct = (*speed_pct).clamp(floor, 100);
    }
}

// ---------------------------------------------------------------------------
// Daemon worker (background thread, off the UI thread)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct LatestPoll {
    seq: u64,
    status: Option<DaemonStatus>,
    error: Option<String>,
}

struct Shared {
    latest: Mutex<LatestPoll>,
    wake: Waker,
}

struct DaemonHandle {
    shared: Arc<Shared>,
    cmd_tx: Sender<Request>,
}

fn publish(shared: &Shared, status: Option<DaemonStatus>, error: Option<String>) {
    {
        let mut latest = shared
            .latest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        latest.seq = latest.seq.wrapping_add(1);
        latest.status = status;
        latest.error = error;
    }
    (shared.wake)();
}

fn poll_status_once(socket: &Path, shared: &Shared, request_error: Option<String>) {
    match send_request(socket, &Request::GetStatus) {
        Ok(Response::Status(status)) => publish(shared, Some(status), request_error),
        Ok(Response::Error(message)) => {
            publish(shared, None, Some(request_error.unwrap_or(message)));
        }
        Ok(_) => publish(
            shared,
            None,
            request_error.or_else(|| Some("unexpected response from fanctld".to_string())),
        ),
        Err(error) => publish(
            shared,
            None,
            Some(request_error.unwrap_or_else(|| error.to_string())),
        ),
    }
}

fn worker_loop(socket: PathBuf, rx: Receiver<Request>, shared: Arc<Shared>) {
    let mut last_poll: Option<Instant> = None;
    loop {
        let wait = match last_poll {
            None => Duration::ZERO,
            Some(at) => WORKER_POLL_INTERVAL.saturating_sub(at.elapsed()),
        };
        match rx.recv_timeout(wait) {
            Ok(request) => {
                // Execute the mutation, then immediately refresh status so the UI sees the result.
                let mut request_error = None;
                match send_request(&socket, &request) {
                    Ok(Response::Error(message)) => request_error = Some(message),
                    Ok(_) => {}
                    Err(error) => request_error = Some(error.to_string()),
                }
                poll_status_once(&socket, &shared, request_error);
                last_poll = Some(Instant::now());
            }
            Err(RecvTimeoutError::Timeout) => {
                poll_status_once(&socket, &shared, None);
                last_poll = Some(Instant::now());
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}

fn setup_daemon(s: &mut State, wake: Waker) {
    if !s.want_daemon || s.daemon.is_some() {
        return;
    }
    let socket = s.socket.clone();
    let (cmd_tx, cmd_rx) = mpsc::channel::<Request>();
    let shared = Arc::new(Shared {
        latest: Mutex::new(LatestPoll::default()),
        wake,
    });
    let worker_shared = Arc::clone(&shared);
    let spawned = std::thread::Builder::new()
        .name("fanctl-rpc".to_string())
        .spawn(move || worker_loop(socket, cmd_rx, worker_shared));
    if let Ok(_handle) = spawned {
        s.daemon = Some(DaemonHandle { shared, cmd_tx });
    } else {
        s.source = Source::Offline;
        s.daemon_error = Some("failed to start fanctl RPC worker".to_string());
    }
}

// ---------------------------------------------------------------------------
// CLI flags (Rune passes unrecognized flags through `extra_args()`)
// ---------------------------------------------------------------------------

#[derive(Default, Debug)]
struct Cli {
    mock: bool,
    socket: Option<PathBuf>,
    headless: bool,
}

fn parse_cli() -> Cli {
    let mut cli = Cli::default();
    let extra = rune::extra_args();
    let mut i = 0;
    while i < extra.len() {
        let arg = extra[i].as_str();
        if arg == "--mock" {
            cli.mock = true;
        } else if arg == "--socket" {
            if let Some(value) = extra.get(i + 1) {
                if !value.is_empty() {
                    cli.socket = Some(PathBuf::from(value));
                }
                i += 1;
            }
        } else if let Some(value) = arg.strip_prefix("--socket=") {
            if !value.is_empty() {
                cli.socket = Some(PathBuf::from(value));
            }
        }
        i += 1;
    }
    cli.headless = std::env::args().skip(1).any(|arg| {
        matches!(
            arg.as_str(),
            "--snap"
                | "--tree"
                | "--list-scenes"
                | "--script"
                | "--trace"
                | "--strip"
                | "--video"
                | "--out"
                | "--frames"
                | "--first-pixels"
                | "--html"
                | "--desktop"
        ) || arg.starts_with("--scene")
    });
    cli
}

fn resolve_socket(cli: &Cli) -> PathBuf {
    cli.socket
        .clone()
        .or_else(|| {
            std::env::var_os("FANCTL_SOCKET")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        })
        .unwrap_or_else(|| PathBuf::from(DEFAULT_SOCKET_PATH))
}

fn init() -> State {
    let cli = parse_cli();
    let mut s = State::mock();
    if cli.headless {
        // Snapshots / scripts never block on (or connect to) a real daemon.
        s.mock_animate = false;
        return s;
    }
    if cli.mock {
        s.mock_animate = true;
        return s;
    }
    s.socket = resolve_socket(&cli);
    s.want_daemon = true;
    s.source = Source::Offline;
    s.mock_animate = false;
    s
}

fn poll_app(s: &mut State, t: f64, _tx: &mut Tx) -> bool {
    let mut changed = false;

    if s.mock_animate {
        let tick = (t.max(0.0)).floor() as i64;
        if tick != s.mock_tick {
            s.mock_tick = tick;
            s.advance_mock(tick);
            changed = true;
        }
    }

    let Some(handle) = &s.daemon else {
        return changed;
    };
    let update = {
        let latest = handle
            .shared
            .latest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if latest.seq == s.poll_seq {
            None
        } else {
            s.poll_seq = latest.seq;
            Some((latest.status.clone(), latest.error.clone()))
        }
    };
    let Some((status, error)) = update else {
        return changed;
    };

    if let Some(status) = status {
        s.apply_status(status);
        if s.source != Source::Live || s.daemon_error != error {
            changed = true;
        }
        s.source = Source::Live;
        s.daemon_error = error.filter(|e| !e.is_empty());
    } else if let Some(error) = error {
        if s.source != Source::Offline || s.daemon_error.as_deref() != Some(error.as_str()) {
            changed = true;
        }
        s.source = Source::Offline;
        s.daemon_error = Some(error);
        for ch in &mut s.channels {
            ch.pending_apply = None;
        }
    }
    changed
}

// ---------------------------------------------------------------------------
// Mock channels, history generators, and scenes
// ---------------------------------------------------------------------------

fn mock_gpu_channel() -> ChannelUiState {
    let config = ChannelConfig {
        mode: Mode::Curve,
        curve: Preset::ZeroRpm.points(),
        ..ChannelConfig::default_gpu()
    };
    ChannelUiState {
        id: config.id.clone(),
        label: config.label.clone(),
        kind: ChannelKind::NvidiaGpu,
        effective_temp_c: 58.0,
        fan_pct: 36,
        rpm: None,
        target_pct: Some(36),
        policy: FanControlPolicy::Manual,
        thermal_override: false,
        identifying: false,
        history: gpu_history(&config.curve),
        selected_point: 2,
        config,
        dirty: false,
        pending_apply: None,
    }
}

fn mock_cpu_channel() -> ChannelUiState {
    let config = ChannelConfig {
        temp_source: TempSource::Cpu,
        mode: Mode::Curve,
        min_speed_pct: 20,
        curve: Preset::Balanced.points_with_floor(20),
        ..ChannelConfig::default_hwmon(
            "hwmon:nct6686:pwm1",
            "CPU Radiator (PWM 1)",
            ChannelRole::CpuFan,
        )
    };
    let fan = interpolate_curve(&config.curve, 54.0);
    ChannelUiState {
        id: config.id.clone(),
        label: config.label.clone(),
        kind: ChannelKind::HwmonPwm {
            chip: "nct6686".to_string(),
            pwm_index: 1,
        },
        effective_temp_c: 54.0,
        fan_pct: fan,
        rpm: Some(401 + u32::from(fan) * 18),
        target_pct: Some(fan),
        policy: FanControlPolicy::Manual,
        thermal_override: false,
        identifying: false,
        history: hwmon_fan_history(&config.curve, 20, 54.0, 1.4),
        selected_point: 2,
        config,
        dirty: false,
        pending_apply: None,
    }
}

fn mock_pump_channel() -> ChannelUiState {
    let config = ChannelConfig {
        mode: Mode::Curve,
        temp_source: TempSource::Cpu,
        min_speed_pct: AIO_PUMP_DEFAULT_MIN_SPEED,
        curve: Preset::PumpQuiet.points_with_floor(AIO_PUMP_DEFAULT_MIN_SPEED),
        ..ChannelConfig::default_hwmon(
            "hwmon:nct6686:pwm2",
            "AIO Pump (PWM 2)",
            ChannelRole::AioPump,
        )
    };
    let fan = interpolate_curve(&config.curve, 54.0);
    ChannelUiState {
        id: config.id.clone(),
        label: config.label.clone(),
        kind: ChannelKind::HwmonPwm {
            chip: "nct6686".to_string(),
            pwm_index: 2,
        },
        effective_temp_c: 54.0,
        fan_pct: fan,
        rpm: Some(2580),
        target_pct: Some(fan),
        policy: FanControlPolicy::Manual,
        thermal_override: false,
        identifying: false,
        history: pump_history(),
        selected_point: 1,
        config,
        dirty: false,
        pending_apply: None,
    }
}

fn gpu_history(curve: &[CurvePoint]) -> Vec<ChannelSample> {
    let base = 1_700_000_000_u64;
    (0..60)
        .map(|i| {
            let u = i as f32 / 59.0;
            let taper = 1.0 - u;
            let tau = std::f32::consts::TAU;
            // A gentle multi-cycle thermal wave drifting up to the live 58°C / 36% point.
            let temp_c = 52.0
                + 6.0 * u
                + 3.4 * (u * tau * 2.25 + 0.5).sin() * taper
                + 1.1 * (u * tau * 5.0).sin() * taper;
            let fan_pct = interpolate_curve(curve, temp_c);
            ChannelSample {
                timestamp_s: base + i as u64,
                temp_c,
                fan_pct,
                rpm: None,
                target_pct: Some(fan_pct),
            }
        })
        .collect()
}

fn manual_history() -> Vec<ChannelSample> {
    let base = 1_700_000_000_u64;
    (0..60)
        .map(|i| {
            let u = i as f32 / 59.0;
            let taper = 1.0 - u;
            let tau = std::f32::consts::TAU;
            let temp_c = 49.0 + 2.6 * (u * tau * 1.5 + 0.3).sin() * taper;
            let fan_pct = (65.0 + 4.0 * (u * tau * 2.0 + 0.9).sin() * taper)
                .round()
                .clamp(0.0, 100.0) as u8;
            ChannelSample {
                timestamp_s: base + i as u64,
                temp_c,
                fan_pct,
                rpm: None,
                target_pct: Some(65),
            }
        })
        .collect()
}

fn hot_history(curve: &[CurvePoint]) -> Vec<ChannelSample> {
    let base = 1_700_000_000_u64;
    (0..60)
        .map(|i| {
            let u = i as f32 / 59.0;
            let taper = 1.0 - u;
            let tau = std::f32::consts::TAU;
            let temp_c = 58.0 + 29.5 * u.powf(1.7) + 1.1 * (u * tau * 3.0).sin() * taper;
            let fan_pct = if temp_c >= 85.0 {
                100
            } else {
                interpolate_curve(curve, temp_c)
            };
            ChannelSample {
                timestamp_s: base + i as u64,
                temp_c,
                fan_pct,
                rpm: None,
                target_pct: Some(fan_pct),
            }
        })
        .collect()
}

fn hwmon_fan_history(
    curve: &[CurvePoint],
    floor: u8,
    end_temp: f32,
    amp: f32,
) -> Vec<ChannelSample> {
    let base = 1_700_000_000_u64;
    (0..60)
        .map(|i| {
            let u = i as f32 / 59.0;
            let taper = 1.0 - u;
            let tau = std::f32::consts::TAU;
            let temp_c = end_temp - 5.0 * taper + amp * (u * tau * 2.1 + 0.4).sin() * taper;
            let fan_pct = interpolate_curve(curve, temp_c).clamp(floor, 100);
            let rpm = Some(401 + u32::from(fan_pct) * 18);
            ChannelSample {
                timestamp_s: base + i as u64,
                temp_c,
                fan_pct,
                rpm,
                target_pct: Some(fan_pct),
            }
        })
        .collect()
}

fn pump_history() -> Vec<ChannelSample> {
    let base = 1_700_000_000_u64;
    (0..60)
        .map(|i| {
            let u = i as f32 / 59.0;
            let taper = 1.0 - u;
            let tau = std::f32::consts::TAU;
            let temp_c = 54.0 - 3.0 * taper + 1.2 * (u * tau * 2.2 + 0.5).sin() * taper;
            ChannelSample {
                timestamp_s: base + i as u64,
                temp_c,
                fan_pct: 75,
                rpm: Some(2580),
                target_pct: Some(75),
            }
        })
        .collect()
}

fn scene_default(s: &mut State) {
    *s = State::mock();
}

fn scene_cpu(s: &mut State) {
    *s = State::mock();
    s.active_channel = 1;
    s.gpu_temp_c = 52.0;
    s.gpu_power_w = 71.5;
    s.gpu_pstate = 8;
    s.cpu_temp_c = Some(55.0);
    if let Some(ch) = s.channels.get_mut(1) {
        ch.config.temp_source = TempSource::MaxCpuGpu;
    }
    for ch in &mut s.channels {
        update_channel_from_sensors(ch, s.gpu_temp_c, s.cpu_temp_c);
    }
    if let Some(ch) = s.channels.get_mut(1) {
        let floor = ch.floor();
        let curve = ch.config.curve.clone();
        let effective = ch.effective_temp_c;
        ch.history = hwmon_fan_history(&curve, floor, effective, 1.6);
        ch.selected_point = 2;
        ch.dirty = false;
    }
}

fn scene_pump(s: &mut State) {
    *s = State::mock();
    s.active_channel = 2;
}

fn scene_manual(s: &mut State) {
    *s = State::mock();
    s.active_channel = 0;
    s.gpu_temp_c = 49.0;
    s.gpu_power_w = 88.2;
    s.gpu_pstate = 2;
    s.cpu_temp_c = Some(47.0);
    if let Some(ch) = s.channels.get_mut(0) {
        ch.config.mode = Mode::Manual { speed_pct: 65 };
        ch.config.curve = Preset::Balanced.points();
        ch.config.min_speed_pct = 0;
        ch.config.hysteresis_c = 2.0;
        ch.config.ramp_step_pct = 5;
        ch.policy = FanControlPolicy::Manual;
    }
    for ch in &mut s.channels {
        update_channel_from_sensors(ch, s.gpu_temp_c, s.cpu_temp_c);
    }
    if let Some(ch) = s.channels.get_mut(0) {
        ch.selected_point = 2;
        ch.history = manual_history();
        ch.dirty = false;
    }
}

fn scene_hot(s: &mut State) {
    *s = State::mock();
    s.active_channel = 0;
    s.gpu_temp_c = 87.5;
    s.gpu_power_w = 214.0;
    s.gpu_pstate = 0;
    s.cpu_temp_c = Some(61.0);
    if let Some(ch) = s.channels.get_mut(0) {
        ch.config.mode = Mode::Curve;
        ch.config.curve = Preset::ZeroRpm.points();
        ch.config.min_speed_pct = 0;
        ch.policy = FanControlPolicy::Manual;
    }
    for ch in &mut s.channels {
        update_channel_from_sensors(ch, s.gpu_temp_c, s.cpu_temp_c);
    }
    if let Some(ch) = s.channels.get_mut(0) {
        ch.selected_point = 4;
        ch.history = hot_history(&ch.config.curve);
        ch.dirty = false;
    }
}

// ---------------------------------------------------------------------------
// Shapes
// ---------------------------------------------------------------------------

fn circle_points(cx: f32, cy: f32, r: f32, steps: usize) -> Vec<[f32; 2]> {
    (0..steps)
        .map(|i| {
            let a = i as f32 * std::f32::consts::TAU / steps as f32;
            let (sin, cos) = a.sin_cos();
            [cx + cos * r, cy + sin * r]
        })
        .collect()
}

/// The full fan-curve graph: grid, dynamic safety zone, minimum-speed floor
/// zone, curve area + stroke, override jump, live operating-point crosshair
/// and marker dot.
fn curve_shape(ch: &ChannelUiState, g: PlotGeom) -> Shape {
    let mut shape = Shape::new();
    let left = PLOT_INSET;
    let right = g.w - PLOT_INSET;
    let top = PLOT_INSET;
    let bottom = g.h - PLOT_INSET;
    let safety_c = ch.safety_c();
    let floor = ch.floor();
    let is_pump = ch.is_aio_pump();

    // Horizontal grid: 0%, 25%, 50%, 75%, 100%.
    for pct in [0.0_f32, 25.0, 50.0, 75.0, 100.0] {
        let y = g.y(pct);
        let color = if pct == 0.0 {
            c(0x2a3548)
        } else {
            c(0x1e2737)
        };
        shape = shape.line([left, y], [right, y], 1.0, LineCap::Butt, color);
    }
    // Vertical grid: 20, 40, 60, 80, 100 °C.
    for temp in TEMP_TICKS {
        let x = g.x(temp);
        shape = shape.line([x, top], [x, bottom], 1.0, LineCap::Butt, c(0x1b2433));
    }

    // Safety zone background: safety threshold ..= 100°C.
    let x_safe = g.x(safety_c);
    shape = shape.rect(
        [
            x_safe,
            top,
            (right - x_safe).max(0.0),
            (bottom - top).max(0.0),
        ],
        red().alpha(0.13),
    );

    // Minimum-speed floor forbidden zone: 0..floor% across the editable domain.
    if floor > 0 {
        let y_floor = g.y(f32::from(floor));
        let zone_color = if is_pump {
            amber().alpha(0.10)
        } else {
            slate().alpha(0.14)
        };
        shape = shape.rect(
            [
                left,
                y_floor,
                (x_safe - left).max(0.0),
                (bottom - y_floor).max(0.0),
            ],
            zone_color,
        );
    }

    // Sorted copy for robust geometry even if the config was edited externally.
    let mut pts: Vec<CurvePoint> = ch
        .config
        .curve
        .iter()
        .copied()
        .filter(|p| p.temp_c.is_finite())
        .collect();
    pts.sort_by(|a, b| a.temp_c.total_cmp(&b.temp_c));

    if !pts.is_empty() {
        let floor_f = f32::from(floor);
        // Curve clamped to the editable domain: flat below the first point to 20°C,
        // flat above the last point to the safety threshold, then the hard jump to 100%.
        let speed_at_min = f32::from(interpolate_curve(&pts, TEMP_MIN)).max(floor_f);
        let speed_at_safe = f32::from(interpolate_curve(&pts, safety_c))
            .max(floor_f)
            .min(100.0);

        let mut curve_pts: Vec<[f32; 2]> = vec![[g.x(TEMP_MIN), g.y(speed_at_min)]];
        for p in &pts {
            if p.temp_c > TEMP_MIN && p.temp_c < safety_c {
                let speed = f32::from(p.speed_pct).max(floor_f).min(100.0);
                curve_pts.push([g.x(p.temp_c), g.y(speed)]);
            }
        }
        curve_pts.push([g.x(safety_c), g.y(speed_at_safe)]);

        // Translucent cyan area under the curve.
        let mut area = Vec::with_capacity(curve_pts.len() + 2);
        area.push([g.x(TEMP_MIN), bottom]);
        area.extend_from_slice(&curve_pts);
        area.push([g.x(safety_c), bottom]);
        shape = shape.fill(area, cyan().alpha(0.11));

        // Area under the 100% thermal-override line in the safety zone.
        let full_y = g.y(100.0);
        shape = shape.rect(
            [
                x_safe,
                full_y,
                (right - x_safe).max(0.0),
                (bottom - full_y).max(0.0),
            ],
            cyan().alpha(0.10),
        );

        // Vertical threshold line at the safety limit (also reads as the jump to 100%).
        shape = shape.line(
            [x_safe, top],
            [x_safe, bottom],
            1.5,
            LineCap::Butt,
            red().alpha(0.95),
        );

        // Main piecewise-linear curve stroke.
        shape = shape.stroke(curve_pts, 2.5, cyan());

        // 100% override plateau inside the safety zone.
        shape = shape.line(
            [x_safe, full_y],
            [right, full_y],
            2.5,
            LineCap::Round,
            red(),
        );
    } else {
        shape = shape.line(
            [x_safe, top],
            [x_safe, bottom],
            1.5,
            LineCap::Butt,
            red().alpha(0.95),
        );
    }

    // Crisp floor boundary line across the editable domain.
    if floor > 0 {
        let y_floor = g.y(f32::from(floor));
        let line_color = if is_pump {
            amber().alpha(0.85)
        } else {
            text_muted().alpha(0.65)
        };
        shape = shape.line(
            [left, y_floor],
            [x_safe, y_floor],
            1.5,
            LineCap::Butt,
            line_color,
        );
    }

    // Live operating-point crosshair: vertical amber line at temperature, horizontal emerald
    // line at fan speed, plus a glowing marker dot.
    let lx = g.x(ch.effective_temp_c);
    let ly = g.y(f32::from(ch.fan_pct));
    shape = shape.line(
        [lx, top],
        [lx, bottom],
        1.0,
        LineCap::Butt,
        amber().alpha(0.55),
    );
    shape = shape.line(
        [left, ly],
        [right, ly],
        1.0,
        LineCap::Butt,
        emerald().alpha(0.55),
    );
    // Keep the full marker dot inside the plot even at 100% / domain edges.
    let dot_x = lx.clamp(left + 8.0, (right - 8.0).max(left + 8.0));
    let dot_y = ly.clamp(top + 8.0, (bottom - 8.0).max(top + 8.0));
    shape = shape
        .fill(circle_points(dot_x, dot_y, 8.0, 28), amber().alpha(0.18))
        .fill(circle_points(dot_x, dot_y, 5.5, 24), amber())
        .fill(circle_points(dot_x, dot_y, 2.2, 16), text_hi());

    shape
}

/// Telemetry sparkline: temperature (`20..=100°C`, amber) and fan speed (`0..=100%`, cyan),
/// with the dynamic safety threshold reference line.
fn sparkline_shape(history: &[ChannelSample], safety_c: f32) -> Shape {
    let (w, h) = (600.0_f32, 52.0_f32);
    let pad_y = 2.0_f32;
    let mut shape = Shape::new();

    // Subtle reference lines at 25% / 50% / 75% of the fan-speed scale.
    for fy in [0.25_f32, 0.5, 0.75] {
        let y = h * fy;
        shape = shape.line([0.0, y], [w, y], 0.75, LineCap::Butt, c(0x1f2838).alpha(0.85));
    }
    // Dynamic safety threshold reference line.
    let safe_frac = ((safety_c - TEMP_MIN) / (TEMP_MAX - TEMP_MIN)).clamp(0.0, 1.0);
    let y_safe = pad_y + (1.0 - safe_frac) * (h - 2.0 * pad_y);
    shape = shape.line(
        [0.0, y_safe],
        [w, y_safe],
        0.75,
        LineCap::Butt,
        red().alpha(0.40),
    );

    if history.len() < 2 {
        return shape.view_box(w, h);
    }
    let n = history.len();
    let px = |i: usize| i as f32 / (n - 1) as f32 * w;
    let temp_y = |t: f32| {
        pad_y + (1.0 - ((t - TEMP_MIN) / (TEMP_MAX - TEMP_MIN)).clamp(0.0, 1.0)) * (h - 2.0 * pad_y)
    };
    let fan_y = |f: u8| pad_y + (1.0 - f32::from(f) / 100.0) * (h - 2.0 * pad_y);

    let temp_pts: Vec<[f32; 2]> = history
        .iter()
        .enumerate()
        .map(|(i, sample)| [px(i), temp_y(sample.temp_c)])
        .collect();
    let fan_pts: Vec<[f32; 2]> = history
        .iter()
        .enumerate()
        .map(|(i, sample)| [px(i), fan_y(sample.fan_pct)])
        .collect();

    // Soft fills under each line.
    let mut temp_fill = temp_pts.clone();
    temp_fill.push([w, h]);
    temp_fill.push([0.0, h]);
    let mut fan_fill = fan_pts.clone();
    fan_fill.push([w, h]);
    fan_fill.push([0.0, h]);
    shape = shape
        .fill(temp_fill, amber().alpha(0.09))
        .fill(fan_fill, cyan().alpha(0.07));

    // Polylines.
    shape = shape
        .stroke(temp_pts.clone(), 1.75, amber())
        .stroke(fan_pts.clone(), 1.75, cyan());

    // Latest-value dots, slightly inset so they are never clipped at the right edge.
    if let (Some(t), Some(f)) = (temp_pts.last(), fan_pts.last()) {
        shape = shape
            .fill(circle_points(t[0] - 2.5, t[1], 2.4, 16), amber())
            .fill(circle_points(f[0] - 2.5, f[1], 2.4, 16), cyan());
    }
    shape.view_box(w, h)
}

// ---------------------------------------------------------------------------
// Shared widgets
// ---------------------------------------------------------------------------

fn tnum(size: f32, weight: f32) -> TextStyle {
    TextStyle::new(size, weight).features("'tnum' 1")
}

fn card(key: &'static str) -> El {
    col()
        .key(key)
        .w_full()
        .padding(10.0)
        .gap(6.0)
        .radius(11.0)
        .fill(card_bg())
        .border(1.0, border())
}

fn card_title(title: &str) -> El {
    text(title)
        .font(TextStyle::new(12.5, 600.0))
        .color(text_hi())
        .h(16.0)
}

fn legend_chip(label: &str, color: Color) -> El {
    row()
        .items_center()
        .gap(4.0)
        .child(el().size(6.0, 6.0).radius(3.0).fill(color))
        .child(
            text(label)
                .font(TextStyle::new(10.5, 500.0))
                .color(text_muted()),
        )
}

fn policy_label(policy: &FanControlPolicy) -> String {
    match policy {
        FanControlPolicy::Auto => "Auto".to_string(),
        FanControlPolicy::Manual => "Manual".to_string(),
        FanControlPolicy::Unknown(code) => format!("Unknown({code})"),
    }
}

// ---------------------------------------------------------------------------
// Top telemetry bar
// ---------------------------------------------------------------------------

fn metric_tile(label: &'static str, value: &str, value_color: Color) -> El {
    col()
        .w(TILE_W)
        .h(48.0)
        .px(7.0)
        .justify_center()
        .gap(2.0)
        .radius(8.0)
        .fill(c(0x0f141d))
        .border(1.0, c(0x1f2837))
        .child(
            text(label)
                .font(TextStyle::new(8.5, 700.0).tracking(0.5))
                .color(text_muted()),
        )
        .child(
            text(value)
                .font(tnum(15.5, 600.0))
                .color(value_color)
                .truncate(),
        )
}

fn pill(key: &'static str, label: &str, color: Color, filled: bool) -> El {
    let base = row()
        .key(key)
        .h(20.0)
        .px(6.0)
        .gap(4.0)
        .items_center()
        .radius(10.0);
    let base = if filled {
        base.fill(color)
    } else {
        base.fill(color.alpha(0.14)).border(1.0, color.alpha(0.40))
    };
    base.child(
        text(label)
            .font(TextStyle::new(9.0, 700.0).tracking(0.4))
            .color(if filled { Color::WHITE } else { color }),
    )
}

fn top_bar(s: &State) -> El {
    let (pill_label, pill_color) = match s.source {
        Source::Live => ("LIVE", emerald()),
        Source::Mock => ("MOCK", cyan()),
        Source::Offline => ("OFFLINE", text_muted()),
    };
    let status_pill = row()
        .key("status-pill")
        .h(20.0)
        .px(6.0)
        .gap(4.0)
        .items_center()
        .radius(10.0)
        .fill(pill_color.alpha(0.14))
        .border(1.0, pill_color.alpha(0.35))
        .child(el().size(6.0, 6.0).radius(3.0).fill(pill_color))
        .child(
            text(pill_label)
                .font(TextStyle::new(9.0, 700.0).tracking(0.5))
                .color(pill_color),
        );

    let active = s.active_channel_ref();
    let any_override = s.channels.iter().any(|ch| ch.thermal_override);
    let active_identifying = active.is_some_and(|ch| ch.identifying);

    let mut title_line = row()
        .gap(6.0)
        .items_center()
        .child(
            text("fanctl")
                .font(TextStyle::new(19.0, 700.0).tracking(-0.3))
                .color(text_hi()),
        )
        .child(status_pill);
    if any_override {
        title_line = title_line.child(pill("override-pill", "THERMAL OVERRIDE 100%", red(), true));
    }
    if active_identifying {
        title_line = title_line.child(pill("identify-pill", "IDENTIFYING", cyan(), false));
    }

    let subtitle = match &s.cpu_name {
        Some(cpu) if !cpu.trim().is_empty() => format!("{} · {}", s.gpu_name, cpu),
        _ => s.gpu_name.clone(),
    };
    let left = col()
        .key("title-block")
        .grow(1.0)
        .min_w(0.0)
        .justify_center()
        .gap(3.0)
        .child(title_line)
        .child(
            text(subtitle)
                .font(TextStyle::new(11.0, 500.0).tracking(0.1))
                .color(text_muted())
                .truncate(),
        );

    let (fan_pct, target_pct) = active
        .map(|ch| (ch.fan_pct, ch.target_pct))
        .unwrap_or((0, None));
    let target_text = target_pct
        .map(|pct| format!("{pct}%"))
        .unwrap_or_else(|| "AUTO".to_string());
    let cpu_value = match s.cpu_temp_c {
        Some(temp) => format!("{temp:.0}°C"),
        None => "—".to_string(),
    };
    let cpu_color = s.cpu_temp_c.map(temp_color).unwrap_or(text_muted());

    let mut tiles = row()
        .key("metrics")
        .gap(6.0)
        .items_center()
        .child(metric_tile(
            "GPU",
            &format!("{:.0}°C", s.gpu_temp_c),
            temp_color(s.gpu_temp_c),
        ))
        .child(metric_tile("CPU", &cpu_value, cpu_color))
        .child(metric_tile("FAN", &format!("{fan_pct}%"), cyan()))
        .child(metric_tile("TARGET", &target_text, text_hi()));

    if let Some(ch) = active {
        if matches!(&ch.kind, ChannelKind::NvidiaGpu) {
            tiles = tiles
                .child(metric_tile(
                    "POWER",
                    &format!("{:.0} W", s.gpu_power_w),
                    amber(),
                ))
                .child(metric_tile(
                    "P-STATE",
                    &format!("P{}", s.gpu_pstate),
                    text_hi(),
                ));
        } else if matches!(&ch.kind, ChannelKind::HwmonPwm { .. }) {
            let rpm_text = ch
                .rpm
                .map(|rpm| rpm.to_string())
                .unwrap_or_else(|| "—".to_string());
            let floor = ch.floor();
            tiles = tiles
                .child(metric_tile("RPM", &rpm_text, cyan_soft()))
                .child(metric_tile(
                    "FLOOR",
                    &format!("{floor}%"),
                    if ch.is_aio_pump() { amber() } else { text_hi() },
                ));
        }
    }

    row()
        .key("top-bar")
        .w_full()
        .h(TOP_H)
        .px(16.0)
        .gap(12.0)
        .items_center()
        .radius(12.0)
        .fill(card_bg())
        .border(1.0, border())
        .child(left)
        .child(tiles)
}

// ---------------------------------------------------------------------------
// Channel tab strip
// ---------------------------------------------------------------------------

fn channel_tabs(s: &State) -> El {
    let active_idx = s.active_index();
    let mut bar = row()
        .key("channel-tabs")
        .w_full()
        .h(TAB_BAR_H)
        .gap(8.0)
        .items_center();

    for (i, ch) in s.channels.iter().enumerate() {
        let is_active = i == active_idx;
        let mut tab = row()
            .key(format!("channel-tab-{i}"))
            .w_fit()
            .h(34.0)
            .px(11.0)
            .gap(7.0)
            .items_center()
            .radius(9.0)
            .fill(if is_active { c(0x16202f) } else { c(0x10151f) })
            .border(
                if is_active { 1.5 } else { 1.0 },
                if is_active { cyan().alpha(0.85) } else { c(0x1f2837) },
            )
            .cursor(Cursor::Pointer)
            .focusable(true)
            .role("button")
            .checked(is_active)
            .label(format!("Select channel {}", ch.label))
            .on_press(move |s: &mut State| s.select_channel(i));
        if !is_active {
            tab = tab.hover(Color::WHITE.alpha(0.06));
        }

        let dot_color = if ch.thermal_override {
            Some(red())
        } else if ch.identifying {
            Some(cyan())
        } else if ch.dirty {
            Some(amber())
        } else {
            None
        };
        if let Some(color) = dot_color {
            tab = tab.child(el().size(6.0, 6.0).radius(3.0).fill(color));
        }

        tab = tab.child(
            text(ch.label.as_str())
                .font(TextStyle::new(11.5, 600.0))
                .color(if is_active { text_hi() } else { text_mid() })
                .max_w(150.0)
                .truncate(),
        );

        if ch.is_aio_pump() {
            tab = tab.child(
                row()
                    .h(16.0)
                    .px(5.0)
                    .items_center()
                    .radius(4.0)
                    .fill(amber().alpha(0.18))
                    .border(1.0, amber().alpha(0.45))
                    .child(
                        text("PUMP")
                            .font(TextStyle::new(8.5, 700.0).tracking(0.5))
                            .color(amber()),
                    ),
            );
        }

        let badge = if matches!(&ch.kind, ChannelKind::NvidiaGpu) {
            format!("{:.0}°C · {}%", ch.effective_temp_c, ch.fan_pct)
        } else if let Some(rpm) = ch.rpm {
            format!("{rpm} RPM · {}%", ch.fan_pct)
        } else {
            format!("{:.0}°C · {}%", ch.effective_temp_c, ch.fan_pct)
        };
        tab = tab.child(
            text(badge)
                .font(tnum(10.5, 500.0))
                .color(if is_active { cyan_soft() } else { text_muted() }),
        );

        bar = bar.child(tab);
    }
    bar
}

// ---------------------------------------------------------------------------
// Curve editor card
// ---------------------------------------------------------------------------

fn small_action_button(
    key: &'static str,
    label: &'static str,
    enabled: bool,
    danger: bool,
    action: fn(&mut State),
) -> El {
    let text_color = if !enabled {
        text_dim()
    } else if danger {
        c(0xfca5a5)
    } else {
        text_hi()
    };
    let btn = el()
        .key(key)
        .h(26.0)
        .px(10.0)
        .center()
        .radius(7.0)
        .fill(if enabled { control_bg() } else { c(0x111722) })
        .border(1.0, if enabled { control_border() } else { c(0x1a2230) })
        .cursor(if enabled { Cursor::Pointer } else { Cursor::Default })
        .focusable(enabled)
        .disabled(!enabled)
        .role("button")
        .label(label)
        .child(
            text(label)
                .font(TextStyle::new(11.0, 600.0))
                .color(text_color),
        );
    if enabled {
        btn.hover(Color::WHITE.alpha(0.07)).on_press(action)
    } else {
        btn
    }
}

fn curve_card(ch: &ChannelUiState, g: PlotGeom) -> El {
    let curve = &ch.config.curve;
    let safety_c = ch.safety_c();
    let floor = ch.floor();
    let is_pump = ch.is_aio_pump();
    let selected = ch.selected_point.min(curve.len().saturating_sub(1));
    let (sel_temp, sel_speed) = curve
        .get(selected)
        .map(|p| (p.temp_c, p.speed_pct))
        .unwrap_or((TEMP_MIN, 0));
    let readout_text = format!(
        "Point {} · {:.0}°C → {}%",
        selected + 1,
        sel_temp,
        sel_speed
    );
    let readout = row()
        .key("point-readout")
        .h(24.0)
        .px(10.0)
        .items_center()
        .radius(12.0)
        .fill(cyan().alpha(0.10))
        .border(1.0, cyan().alpha(0.28))
        .child(
            text(readout_text)
                .font(tnum(11.5, 600.0))
                .color(cyan_soft()),
        );

    let can_add = curve.len() < MAX_POINTS;
    let can_delete = curve.len() > MIN_POINTS;
    let add_btn = small_action_button(
        "btn-add-point",
        "+ Add Point",
        can_add,
        false,
        |s: &mut State| {
            s.add_point();
        },
    );
    let delete_btn = small_action_button(
        "btn-delete-point",
        "Delete Point",
        can_delete,
        true,
        |s: &mut State| {
            s.delete_point();
        },
    );

    let header = row()
        .w_full()
        .h(CURVE_HEADER_H)
        .gap(8.0)
        .items_center()
        .child(
            text("Fan Curve")
                .font(TextStyle::new(15.0, 600.0))
                .color(text_hi()),
        )
        .child(readout)
        .child(spacer())
        .child(add_btn)
        .child(delete_btn);

    // Y-axis labels (100%, 75%, 50%, 25%, 0%) right-aligned to the plot's horizontal grid lines.
    let mut y_labels = el().size(YLABEL_W, g.h);
    for pct in [100.0_f32, 75.0, 50.0, 25.0, 0.0] {
        let y = (g.y(pct) - 6.0).clamp(0.0, (g.h - 12.0).max(0.0));
        y_labels = y_labels.child(
            el()
                .absolute(0.0, y)
                .w(YLABEL_W)
                .h(12.0)
                .justify_end()
                .items_center()
                .child(
                    text(format!("{pct:.0}%"))
                        .font(tnum(10.5, 500.0))
                        .color(text_muted()),
                ),
        );
    }

    // Plot box: canvas (grid, zones, curve, live crosshair) + labels + draggable nodes.
    let mut plot = el()
        .key("curve-plot")
        .size(g.w, g.h)
        .radius(10.0)
        .fill(inset_bg())
        .border(1.0, border())
        .child(
            canvas(curve_shape(ch, g))
                .key("curve-canvas")
                .size(g.w, g.h)
                .absolute(0.0, 0.0)
                .clip_rounded(10.0),
        );

    // "{safety}°C MAX" annotation inside the top-right of the crimson safety zone.
    let label_w = 52.0_f32;
    let label_left = (g.w - PLOT_INSET - label_w - 2.0).max(0.0);
    plot = plot.child(
        el()
            .key("safety-label")
            .absolute(label_left, PLOT_INSET + 5.0)
            .w(label_w)
            .h(12.0)
            .center()
            .child(
                text(format!("{safety_c:.0}°C MAX"))
                    .font(TextStyle::new(8.5, 700.0).tracking(0.1))
                    .color(red_soft()),
            ),
    );

    // Minimum-speed floor badge inside the bottom-left of the plot.
    if floor > 0 {
        let (floor_text, floor_w, fill, border_color, text_color) = if is_pump {
            (
                format!("PUMP MIN {floor}%"),
                92.0,
                amber().alpha(0.16),
                amber().alpha(0.55),
                amber(),
            )
        } else {
            (
                format!("MIN {floor}%"),
                62.0,
                slate().alpha(0.20),
                slate().alpha(0.60),
                text_muted(),
            )
        };
        plot = plot.child(
            el()
                .key("floor-label")
                .absolute(PLOT_INSET + 6.0, (g.h - PLOT_INSET - 21.0).max(0.0))
                .w(floor_w)
                .h(16.0)
                .center()
                .radius(5.0)
                .fill(fill)
                .border(1.0, border_color)
                .child(
                    text(floor_text)
                        .font(TextStyle::new(8.5, 700.0).tracking(0.2))
                        .color(text_color),
                ),
        );
    }

    // Draggable control-point nodes. A zero-size anchor sits exactly at the data coordinate
    // (fractional so it tracks any window size) and the circular node is centred on it.
    for (i, p) in curve.iter().enumerate() {
        let is_selected = i == selected;
        let diameter = if is_selected { 20.0 } else { 13.0 };
        let radius = diameter * 0.5;
        let fx = g.fx(p.temp_c);
        let fy = g.fy(f32::from(p.speed_pct));

        let mut node = el()
            .key(format!("curve-point-{i}"))
            .absolute(-radius, -radius)
            .size(diameter, diameter)
            .radius(radius)
            .fill(if is_selected { cyan() } else { bg() })
            .border(
                if is_selected { 3.0 } else { 2.5 },
                if is_selected { c(0xe0f2fe) } else { cyan() },
            )
            .hover(Color::WHITE.alpha(0.18))
            .cursor(Cursor::Pointer)
            .focusable(true)
            .role("slider")
            .label(format!(
                "Curve point {}: {:.0}°C at {}%",
                i + 1,
                p.temp_c,
                p.speed_pct
            ))
            .a11y_value(format!("{:.0}°C, {}%", p.temp_c, p.speed_pct))
            .range_value(
                f64::from(p.temp_c),
                f64::from(POINT_TEMP_MIN),
                f64::from(safety_c),
            )
            .on_drag(move |s: &mut State, d: &mut Drag, _tx: &mut Tx| {
                let geom = PlotGeom { w: g.w, h: g.h };
                s.drag_curve_point(i, d.phase, d.dx, d.dy, geom, d.cancelled());
            });
        if is_selected {
            node = node.shadow(0.0, 10.0, cyan().alpha(0.55));
        }
        plot = plot.child(
            el()
                .key(format!("curve-point-anchor-{i}"))
                .absolute_frac(fx.clamp(0.0, 1.0), fy.clamp(0.0, 1.0))
                .size(0.0, 0.0)
                .child(node),
        );
    }

    // X-axis tick labels centered beneath the vertical grid lines (clamped inside the plot width).
    let mut tick_row = el().size(g.w, TICK_ROW_H);
    for temp in TEMP_TICKS {
        let center_x = g.fx(temp) * g.w;
        let label_left = (center_x - 18.0).clamp(0.0, (g.w - 36.0).max(0.0));
        tick_row = tick_row.child(
            el()
                .absolute(label_left, 0.0)
                .w(36.0)
                .h(TICK_ROW_H)
                .center()
                .child(
                    text(format!("{temp:.0}°C"))
                        .font(tnum(10.5, 500.0))
                        .color(text_muted()),
                ),
        );
    }

    let graph = row()
        .w_full()
        .items_start()
        .gap(YLABEL_GAP)
        .child(y_labels)
        .child(
            col()
                .gap(PLOT_TICK_GAP)
                .child(plot)
                .child(tick_row),
        );

    col()
        .key("curve-card")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .padding(CARD_PAD)
        .gap(CURVE_GAP)
        .radius(12.0)
        .fill(card_bg())
        .border(1.0, border())
        .help(format!(
            "{} · driver policy: {}",
            ch.label,
            policy_label(&ch.policy)
        ))
        .child(header)
        .child(graph)
}

// ---------------------------------------------------------------------------
// Telemetry history card
// ---------------------------------------------------------------------------

fn history_card(s: &State, ch: &ChannelUiState) -> El {
    let header = row()
        .w_full()
        .h(20.0)
        .gap(8.0)
        .items_center()
        .child(
            text("History (Last 120s)")
                .font(TextStyle::new(13.0, 600.0))
                .color(text_hi()),
        )
        .child(el().w(4.0))
        .child(legend_chip("Temp °C", amber()))
        .child(legend_chip("Fan %", cyan()))
        .child(spacer())
        .child(
            text(format!("{:.1}°C · {}%", ch.effective_temp_c, ch.fan_pct))
                .font(tnum(11.5, 600.0))
                .color(text_hi()),
        );

    let spark = canvas(sparkline_shape(&ch.history, ch.safety_c()))
        .key("history-spark")
        .w_full()
        .h(52.0)
        .radius(6.0)
        .fill(inset_bg())
        .clip_rounded(6.0);

    col()
        .key("history-card")
        .w_full()
        .h(HISTORY_H)
        .padding(12.0)
        .gap(6.0)
        .radius(12.0)
        .fill(card_bg())
        .border(1.0, border())
        .help(format!("Polling every {} ms", s.poll_interval_ms))
        .child(header)
        .child(spark)
}

// ---------------------------------------------------------------------------
// Sidebar cards
// ---------------------------------------------------------------------------

fn step_button_sized(
    key: &'static str,
    label: &'static str,
    size: f32,
    enabled: bool,
    action: impl Fn(&mut State) + 'static,
) -> El {
    let btn = el()
        .key(key)
        .size(size, size)
        .center()
        .radius(6.0)
        .fill(if enabled { control_bg() } else { c(0x111722) })
        .border(1.0, if enabled { control_border() } else { c(0x1a2230) })
        .cursor(if enabled { Cursor::Pointer } else { Cursor::Default })
        .focusable(enabled)
        .disabled(!enabled)
        .role("button")
        .label(label)
        .child(
            text(label)
                .font(TextStyle::new(if size >= 22.0 { 12.5 } else { 11.5 }, 700.0))
                .color(if enabled { text_hi() } else { text_dim() }),
        );
    if enabled {
        btn.hover(Color::WHITE.alpha(0.08)).on_press(action)
    } else {
        btn
    }
}

fn mode_segment(
    key: &'static str,
    label: &'static str,
    active: bool,
    choice: ModeChoice,
    aria: &'static str,
) -> El {
    let btn = el()
        .key(key)
        .grow(1.0)
        .h(22.0)
        .center()
        .radius(6.0)
        .fill(if active { cyan() } else { Color::TRANSPARENT })
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("button")
        .checked(active)
        .label(aria)
        .on_press(move |s: &mut State| s.choose_mode(choice))
        .child(
            text(label)
                .font(TextStyle::new(10.5, if active { 700.0 } else { 500.0 }))
                .color(if active { ink_on_cyan() } else { text_muted() }),
        );
    if active {
        btn
    } else {
        btn.hover(Color::WHITE.alpha(0.07))
    }
}

fn mode_card(ch: &ChannelUiState) -> El {
    let current = ch.config.mode;
    let segments = row()
        .w(176.0)
        .h(26.0)
        .padding(2.0)
        .gap(2.0)
        .radius(8.0)
        .fill(bg())
        .border(1.0, c(0x1f2837))
        .child(mode_segment(
            "mode-curve",
            "Curve",
            matches!(current, Mode::Curve),
            ModeChoice::Curve,
            "Curve mode",
        ))
        .child(mode_segment(
            "mode-manual",
            "Manual",
            matches!(current, Mode::Manual { .. }),
            ModeChoice::Manual,
            "Manual mode",
        ))
        .child(mode_segment(
            "mode-auto",
            "Auto",
            matches!(current, Mode::Auto),
            ModeChoice::Auto,
            "Auto mode",
        ));

    let header = row()
        .w_full()
        .h(26.0)
        .gap(6.0)
        .items_center()
        .child(
            text("Control Mode")
                .font(TextStyle::new(12.5, 600.0))
                .color(text_hi())
                .grow(1.0)
                .truncate(),
        )
        .child(segments);

    let mut card = card("mode-card").child(header);

    match current {
        Mode::Manual { speed_pct } => {
            let floor = ch.floor();
            let frac = f32::from(speed_pct) / 100.0;
            let badge = row()
                .key("manual-readout")
                .h(16.0)
                .px(6.0)
                .items_center()
                .radius(8.0)
                .fill(cyan().alpha(0.14))
                .child(
                    text(format!("{speed_pct}%"))
                        .font(tnum(10.5, 700.0))
                        .color(cyan()),
                );
            let slider_header = row()
                .w_full()
                .h(14.0)
                .items_center()
                .gap(6.0)
                .child(
                    text("Manual Speed")
                        .font(TextStyle::new(10.5, 500.0))
                        .color(text_muted())
                        .grow(1.0),
                )
                .child(badge);

            let slider = el()
                .key("manual-slider")
                .w_full()
                .h(18.0)
                .cursor(Cursor::Pointer)
                .focusable(true)
                .role("slider")
                .label("Manual fan speed")
                .a11y_value(format!("{speed_pct}%"))
                .range_value(f64::from(speed_pct), f64::from(floor), 100.0)
                .range_step(1.0)
                .child(
                    el()
                        .absolute(0.0, 6.0)
                        .w_full()
                        .h(6.0)
                        .radius(3.0)
                        .fill(bg())
                        .border(1.0, c(0x232b3a)),
                )
                .child(
                    el()
                        .absolute(0.0, 6.0)
                        .w_frac(frac.clamp(0.0, 1.0))
                        .h(6.0)
                        .radius(3.0)
                        .fill(cyan()),
                )
                .child(
                    el()
                        .absolute_frac(frac.clamp(0.0, 1.0), 0.5)
                        .size(0.0, 0.0)
                        .child(
                            el()
                                .absolute(-7.0, -7.0)
                                .size(14.0, 14.0)
                                .radius(7.0)
                                .fill(text_hi())
                                .border(2.5, cyan())
                                .shadow(0.0, 5.0, Color::BLACK.alpha(0.45)),
                        ),
                )
                .on_drag(|s: &mut State, d: &mut Drag, _tx: &mut Tx| {
                    s.drag_manual_slider(d.x, d.w);
                });

            let step_btn = |key: &'static str, label: &'static str, delta: i32| {
                el()
                    .key(key)
                    .grow(1.0)
                    .h(22.0)
                    .center()
                    .radius(6.0)
                    .fill(control_bg())
                    .border(1.0, control_border())
                    .hover(Color::WHITE.alpha(0.07))
                    .cursor(Cursor::Pointer)
                    .focusable(true)
                    .role("button")
                    .label(label)
                    .on_press(move |s: &mut State| s.adjust_manual(delta))
                    .child(
                        text(label)
                            .font(tnum(10.5, 600.0))
                            .color(text_hi()),
                    )
            };

            let buttons = row()
                .w_full()
                .gap(6.0)
                .child(step_btn("manual-dec", "-5%", -5))
                .child(step_btn("manual-inc", "+5%", 5));

            let manual_block = col()
                .key("manual-block")
                .w_full()
                .gap(4.0)
                .child(slider_header)
                .child(slider)
                .child(buttons);
            card = card.child(manual_block);
        }
        Mode::Curve => {
            let source = match ch.config.temp_source {
                TempSource::Gpu => "GPU",
                TempSource::Cpu => "CPU",
                TempSource::MaxCpuGpu => "Max(CPU/GPU)",
            };
            let target = ch
                .target_pct
                .map(|pct| format!("{pct}%"))
                .unwrap_or_else(|| "AUTO".to_string());
            let summary = format!(
                "Curve · {source} {:.0}°C → {target}",
                ch.effective_temp_c
            );
            card = card.child(
                text(summary)
                    .key("mode-summary")
                    .font(TextStyle::new(10.5, 500.0))
                    .color(text_muted())
                    .h(14.0)
                    .truncate(),
            );
        }
        Mode::Auto => {
            card = card.child(
                text("Hardware automatic control")
                    .key("mode-summary")
                    .font(TextStyle::new(10.5, 500.0))
                    .color(text_muted())
                    .h(14.0)
                    .truncate(),
            );
        }
    }
    card
}

fn mini_segment(
    key: &'static str,
    label: &'static str,
    active: bool,
    on_press: impl Fn(&mut State) + 'static,
) -> El {
    let btn = el()
        .key(key)
        .grow(1.0)
        .h(20.0)
        .center()
        .radius(5.0)
        .fill(if active { cyan() } else { Color::TRANSPARENT })
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("button")
        .checked(active)
        .label(label)
        .on_press(on_press)
        .child(
            text(label)
                .font(TextStyle::new(10.0, if active { 700.0 } else { 500.0 }))
                .color(if active { ink_on_cyan() } else { text_muted() }),
        );
    if active {
        btn
    } else {
        btn.hover(Color::WHITE.alpha(0.07))
    }
}

fn segment_shell() -> El {
    row()
        .w(174.0)
        .h(24.0)
        .padding(2.0)
        .gap(2.0)
        .radius(7.0)
        .fill(bg())
        .border(1.0, c(0x1f2837))
}

fn safety_card(ch: &ChannelUiState) -> El {
    let is_hwmon = ch.is_hwmon();
    let is_pump = ch.is_aio_pump();
    let floor = ch.floor();
    let min_floor = if is_pump { AIO_PUMP_MIN_SPEED_FLOOR } else { 0 };
    let max_floor = if is_pump {
        PUMP_MAX_FLOOR_PCT
    } else {
        FAN_MAX_FLOOR_PCT
    };

    let mut card = card("safety-card");

    if is_hwmon {
        let identify_label = if ch.identifying {
            format!("Identifying ({}%)...", IDENTIFY_SPEED_PCT)
        } else {
            "Identify Header (3s)".to_string()
        };
        let identify_btn = el()
            .key("btn-identify")
            .h(24.0)
            .px(8.0)
            .center()
            .radius(6.0)
            .fill(if ch.identifying {
                cyan().alpha(0.18)
            } else {
                control_bg()
            })
            .border(
                1.0,
                if ch.identifying {
                    cyan().alpha(0.65)
                } else {
                    control_border()
                },
            )
            .hover(Color::WHITE.alpha(0.07))
            .cursor(Cursor::Pointer)
            .focusable(true)
            .role("button")
            .label(identify_label.clone())
            .on_press(|s: &mut State| s.identify())
            .child(
                text(identify_label)
                    .font(TextStyle::new(10.0, 600.0))
                    .color(if ch.identifying { cyan_soft() } else { text_hi() }),
            );
        card = card.child(
            row()
                .key("safety-title-row")
                .w_full()
                .h(24.0)
                .gap(6.0)
                .items_center()
                .child(
                    text("Sensor & Safety")
                        .font(TextStyle::new(12.5, 600.0))
                        .color(text_hi())
                        .grow(1.0)
                        .truncate(),
                )
                .child(identify_btn),
        );

        let source = ch.config.temp_source;
        let temp_segments = segment_shell()
            .child(mini_segment(
                "src-gpu",
                "GPU",
                source == TempSource::Gpu,
                |s: &mut State| s.set_temp_source(TempSource::Gpu),
            ))
            .child(mini_segment(
                "src-cpu",
                "CPU",
                source == TempSource::Cpu,
                |s: &mut State| s.set_temp_source(TempSource::Cpu),
            ))
            .child(mini_segment(
                "src-max",
                "Max",
                source == TempSource::MaxCpuGpu,
                |s: &mut State| s.set_temp_source(TempSource::MaxCpuGpu),
            ));
        card = card.child(
            row()
                .key("temp-source-row")
                .w_full()
                .h(24.0)
                .gap(6.0)
                .items_center()
                .child(
                    text("Temp Source")
                        .font(TextStyle::new(10.5, 500.0))
                        .color(text_muted())
                        .grow(1.0),
                )
                .child(temp_segments),
        );

        let role = ch.config.role;
        let role_segments = segment_shell()
            .child(mini_segment(
                "role-fan",
                "Fan",
                role != ChannelRole::AioPump,
                |s: &mut State| s.set_role(ChannelRole::CpuFan),
            ))
            .child(mini_segment(
                "role-pump",
                "AIO Pump",
                role == ChannelRole::AioPump,
                |s: &mut State| s.set_role(ChannelRole::AioPump),
            ));
        card = card.child(
            row()
                .key("role-row")
                .w_full()
                .h(24.0)
                .gap(6.0)
                .items_center()
                .child(
                    text("Role")
                        .font(TextStyle::new(10.5, 500.0))
                        .color(text_muted())
                        .grow(1.0),
                )
                .child(role_segments),
        );
    } else {
        card = card.child(card_title("Sensor & Safety").key("safety-title-text"));
    }

    let floor_row = row()
        .key("floor-row")
        .w_full()
        .h(24.0)
        .gap(6.0)
        .items_center()
        .child(
            text("Min Floor")
                .font(TextStyle::new(10.5, 500.0))
                .color(text_muted())
                .grow(1.0),
        )
        .child(step_button_sized(
            "floor-dec",
            "−",
            22.0,
            floor > min_floor,
            |s: &mut State| s.adjust_floor(-5),
        ))
        .child(
            el()
                .key("floor-value")
                .w(46.0)
                .h(22.0)
                .center()
                .child(
                    text(format!("{floor}%"))
                        .font(tnum(11.5, 600.0))
                        .color(if is_pump { amber() } else { text_hi() }),
                ),
        )
        .child(step_button_sized(
            "floor-inc",
            "+",
            22.0,
            floor < max_floor,
            |s: &mut State| s.adjust_floor(5),
        ));
    card = card.child(floor_row);
    card
}

fn active_preset(ch: &ChannelUiState) -> Option<Preset> {
    let floor = ch.floor();
    Preset::all()
        .iter()
        .copied()
        .find(|preset| preset.points_with_floor(floor) == ch.config.curve)
}

fn preset_button(preset: Preset, active: bool) -> El {
    let key = match preset {
        Preset::ZeroRpm => "preset-zero-rpm",
        Preset::Quiet => "preset-quiet",
        Preset::Balanced => "preset-balanced",
        Preset::Aggressive => "preset-aggressive",
        Preset::PumpQuiet => "preset-pump-quiet",
    };
    let (fill, border_color, text_color) = if active {
        (cyan().alpha(0.14), cyan().alpha(0.80), cyan_soft())
    } else {
        (c(0x171f2c), c(0x283449), text_mid())
    };
    el()
        .key(key)
        .grow(1.0)
        .h(24.0)
        .center()
        .radius(6.0)
        .fill(fill)
        .border(1.0, border_color)
        .hover(Color::WHITE.alpha(0.06))
        .press_fill(Color::WHITE.alpha(0.10))
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("button")
        .checked(active)
        .label(format!("{} preset", preset.label()))
        .on_press(move |s: &mut State| s.apply_preset(preset))
        .child(
            text(preset.label())
                .font(TextStyle::new(10.5, 600.0))
                .color(text_color),
        )
}

fn pump_quiet_button(active: bool) -> El {
    let (fill, border_color, text_color) = if active {
        (amber().alpha(0.16), amber().alpha(0.75), amber())
    } else {
        (c(0x171f2c), c(0x283449), text_mid())
    };
    el()
        .key("preset-pump-quiet")
        .w_full()
        .h(24.0)
        .center()
        .radius(6.0)
        .fill(fill)
        .border(1.0, border_color)
        .hover(Color::WHITE.alpha(0.06))
        .press_fill(Color::WHITE.alpha(0.10))
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("button")
        .checked(active)
        .label("Pump Quiet (75%) preset")
        .on_press(|s: &mut State| s.apply_preset(Preset::PumpQuiet))
        .child(
            text("Pump Quiet (75%)")
                .font(TextStyle::new(10.5, 600.0))
                .color(text_color),
        )
}

fn presets_card(ch: &ChannelUiState) -> El {
    let active = active_preset(ch);
    let mut grid = col().w_full().gap(5.0);
    let fan_presets = [
        Preset::ZeroRpm,
        Preset::Quiet,
        Preset::Balanced,
        Preset::Aggressive,
    ];
    for pair in fan_presets.chunks(2) {
        let mut line = row().w_full().gap(6.0);
        for &preset in pair {
            line = line.child(preset_button(preset, active == Some(preset)));
        }
        grid = grid.child(line);
    }
    let mut card = card("presets-card").child(card_title("Presets")).child(grid);
    if ch.is_hwmon() || ch.is_aio_pump() {
        card = card.child(pump_quiet_button(active == Some(Preset::PumpQuiet)));
    }
    card
}

fn tuning_col(
    label: &str,
    value: String,
    value_key: &'static str,
    dec_key: &'static str,
    inc_key: &'static str,
    can_dec: bool,
    can_inc: bool,
    dec_label: &'static str,
    inc_label: &'static str,
    dec_action: impl Fn(&mut State) + 'static,
    inc_action: impl Fn(&mut State) + 'static,
) -> El {
    col()
        .grow(1.0)
        .min_w(0.0)
        .gap(3.0)
        .child(
            text(label)
                .font(TextStyle::new(10.0, 500.0))
                .color(text_muted())
                .h(12.0)
                .truncate(),
        )
        .child(
            row()
                .w_full()
                .h(22.0)
                .items_center()
                .gap(4.0)
                .child(
                    step_button_sized(dec_key, "−", 20.0, can_dec, dec_action).label(dec_label),
                )
                .child(
                    el()
                        .key(value_key)
                        .grow(1.0)
                        .h(22.0)
                        .center()
                        .child(text(value).font(tnum(10.5, 600.0)).color(text_hi())),
                )
                .child(
                    step_button_sized(inc_key, "+", 20.0, can_inc, inc_action).label(inc_label),
                ),
        )
}

fn hyst_dec(s: &mut State) {
    s.adjust_hysteresis(-0.5);
}
fn hyst_inc(s: &mut State) {
    s.adjust_hysteresis(0.5);
}
fn ramp_dec(s: &mut State) {
    s.adjust_ramp(-1);
}
fn ramp_inc(s: &mut State) {
    s.adjust_ramp(1);
}

fn tuning_card(ch: &ChannelUiState) -> El {
    let h = ch.config.hysteresis_c;
    let ramp = ch.config.ramp_step_pct;
    card("tuning-card")
        .child(card_title("Curve Tuning"))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(tuning_col(
                    "Hysteresis",
                    format!("{h:.1}°C"),
                    "hyst-value",
                    "hyst-dec",
                    "hyst-inc",
                    h > 0.05,
                    h < 14.95,
                    "Decrease hysteresis",
                    "Increase hysteresis",
                    hyst_dec,
                    hyst_inc,
                ))
                .child(tuning_col(
                    "Ramp Step",
                    format!("{ramp}%/s"),
                    "ramp-value",
                    "ramp-dec",
                    "ramp-inc",
                    ramp > 1,
                    ramp < 25,
                    "Decrease ramp step",
                    "Increase ramp step",
                    ramp_dec,
                    ramp_inc,
                )),
        )
}

fn status_note(s: &State, ch: &ChannelUiState) -> (String, Color) {
    if ch.dirty {
        ("Unsaved changes".to_string(), amber())
    } else if ch.pending_apply.is_some() {
        ("Applying changes…".to_string(), cyan())
    } else {
        match s.source {
            Source::Live => ("Synced with fanctld".to_string(), emerald()),
            Source::Offline => ("Daemon offline — demo preview".to_string(), red()),
            Source::Mock => ("Mock preview — changes stay local".to_string(), cyan()),
        }
    }
}

fn actions_card(s: &State, ch: &ChannelUiState) -> El {
    let (note, dot_color) = status_note(s, ch);
    let mut note_row = row()
        .key("status-note")
        .w_full()
        .h(14.0)
        .items_center()
        .gap(6.0)
        .child(el().size(6.0, 6.0).radius(3.0).fill(dot_color))
        .child(
            text(note)
                .font(TextStyle::new(11.0, 500.0))
                .color(c(0xa3b0c2))
                .truncate(),
        );
    if let Some(error) = &s.daemon_error {
        note_row = note_row.help(error.clone());
    }

    let apply_btn = el()
        .key("btn-apply")
        .w_full()
        .h(28.0)
        .center()
        .radius(8.0)
        .fill(cyan())
        .hover(Color::WHITE.alpha(0.16))
        .press_fill(c(0x0ea5e9))
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("button")
        .label("Apply Changes")
        .on_press(|s: &mut State| s.apply_changes())
        .child(
            text("Apply Changes")
                .font(TextStyle::new(12.0, 700.0))
                .color(ink_on_cyan()),
        );

    let reset_btn = el()
        .key("btn-reset-auto")
        .w_full()
        .h(24.0)
        .center()
        .radius(7.0)
        .fill(c(0x18202e))
        .border(1.0, c(0x2a3549))
        .hover(Color::WHITE.alpha(0.07))
        .hover_border(c(0x3a4862))
        .press_fill(Color::BLACK.alpha(0.20))
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("button")
        .label("Reset to Auto")
        .on_press(|s: &mut State| s.reset_auto())
        .child(
            text("Reset to Auto")
                .font(TextStyle::new(11.5, 600.0))
                .color(c(0xcbd5e1)),
        );

    card("actions-card")
        .child(note_row)
        .child(apply_btn)
        .child(reset_btn)
}

fn sidebar(s: &State, ch: &ChannelUiState, main_h: f32) -> El {
    let content = col()
        .key("sidebar")
        .w_full()
        .min_h(main_h)
        .gap(8.0)
        .child(mode_card(ch))
        .child(safety_card(ch))
        .child(presets_card(ch))
        .child(tuning_card(ch))
        .child(spacer().key("sidebar-spacer"))
        .child(actions_card(s, ch));

    el()
        .key("sidebar-wrap")
        .w(SIDEBAR_W)
        .h(main_h)
        .min_h(0.0)
        .child(
            col()
                .key("sidebar-scroll")
                .w_full()
                .h_full()
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(content),
        )
}

// ---------------------------------------------------------------------------
// Root view
// ---------------------------------------------------------------------------

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let (win_w, win_h) = cx.window_size();

    // The layout is deterministic from the window size, so the plot dimensions are known
    // exactly at view time: this keeps Shape coordinates, node fractions and drag mapping
    // pixel-exact in both live windows and headless snapshots.
    let main_h = (win_h - 2.0 * PAD - TOP_H - TAB_BAR_H - 2.0 * MAIN_GAP).max(0.0);
    let left_w = (win_w - 2.0 * PAD - SIDEBAR_W - MAIN_GAP).max(320.0);
    let plot_w = (left_w - 2.0 * CARD_PAD - YLABEL_W - YLABEL_GAP).max(260.0);
    let curve_card_h = (main_h - HISTORY_H - MAIN_GAP).max(200.0);
    let plot_h = (curve_card_h
        - 2.0 * CARD_PAD
        - CURVE_HEADER_H
        - CURVE_GAP
        - PLOT_TICK_GAP
        - TICK_ROW_H)
        .max(140.0);
    let geom = PlotGeom {
        w: plot_w,
        h: plot_h,
    };

    let fallback = empty_channel_state();
    let active = s.active_channel_ref().unwrap_or(&fallback);

    let left = col()
        .key("left-col")
        .grow(1.0)
        .min_w(0.0)
        .h(main_h)
        .gap(MAIN_GAP)
        .child(curve_card(active, geom))
        .child(history_card(s, active));

    let main_row = row()
        .key("main-row")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(MAIN_GAP)
        .child(left)
        .child(sidebar(s, active, main_h));

    col()
        .key("root")
        .w_full()
        .h_full()
        .padding(PAD)
        .gap(MAIN_GAP)
        .fill(bg())
        // A dense control surface: mode/tab switches must re-lay out and become
        // clickable in the same frame instead of springing between layouts.
        .instant_changes()
        .child(top_bar(s))
        .child(channel_tabs(s))
        .child(main_row)
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

fn main() {
    rune::run(AppSpec::<State> {
        min_size: Some((MIN_WIN_W, MIN_WIN_H)),
        scenes: &[
            ("default", scene_default),
            ("cpu", scene_cpu),
            ("pump", scene_pump),
            ("manual", scene_manual),
            ("hot", scene_hot),
        ],
        setup: Some(setup_daemon),
        poll: Some(poll_app),
        ..AppSpec::new("fanctl", (WIN_W, WIN_H), init, view)
    });
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    const VIEWPORT: (f32, f32) = (WIN_W, WIN_H);

    fn runtime_with(state: State) -> Runtime<State> {
        let mut rt = Runtime::new(state, view, VIEWPORT, Env::new(true, 2.0));
        rt.frame(0.0);
        rt
    }

    fn runtime_for_scene(scene: fn(&mut State)) -> Runtime<State> {
        let mut state = State::mock();
        scene(&mut state);
        runtime_with(state)
    }

    fn find(rt: &Runtime<State>, key: &str) -> (f32, f32) {
        rt.find(key).unwrap_or_else(|| panic!("missing element `{key}`"))
    }

    fn settle(rt: &mut Runtime<State>) {
        // One frame runs the queued pointer handlers and view rebuild; a second
        // guarantees the freshly built tree is laid out, painted, and hit-testable.
        rt.frame(0.0);
        rt.frame(0.0);
    }

    fn click(rt: &mut Runtime<State>, key: &str) {
        let (x, y) = find(rt, key);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(rt);
    }

    fn drag(rt: &mut Runtime<State>, key: &str, dx: f32, dy: f32) {
        let (x, y) = find(rt, key);
        rt.pointer_down(x, y);
        rt.pointer_move(x + dx, y + dy);
        rt.pointer_up(x + dx, y + dy);
        settle(rt);
    }

    fn active(rt: &Runtime<State>) -> &ChannelUiState {
        let idx = rt.state.active_index();
        &rt.state.channels[idx]
    }

    fn status_channel(
        cfg: ChannelConfig,
        kind: ChannelKind,
        temp: f32,
        fan: u8,
    ) -> ChannelStatus {
        ChannelStatus {
            id: cfg.id.clone(),
            label: cfg.label.clone(),
            kind,
            role: cfg.role,
            temp_source: cfg.temp_source,
            effective_temp_c: temp,
            fan_pct: fan,
            rpm: None,
            target_pct: Some(fan),
            policy: FanControlPolicy::Manual,
            mode: cfg.mode,
            thermal_override: false,
            identifying: false,
            config: cfg,
            history: Vec::new(),
        }
    }

    fn status_fixture(gpu_temp: f32, gpu_name: &str, channels: Vec<ChannelStatus>) -> DaemonStatus {
        DaemonStatus {
            gpu_name: gpu_name.to_string(),
            gpu_temp_c: gpu_temp,
            gpu_power_w: 133.0,
            gpu_pstate: 1,
            cpu_temp_c: Some(57.0),
            cpu_name: Some("AMD Ryzen 7 7800X3D".to_string()),
            channels,
            poll_interval_ms: 500,
        }
    }

    #[test]
    fn mode_buttons_switch_modes_and_update_target() {
        let mut rt = runtime_for_scene(scene_default);
        assert_eq!(active(&rt).config.mode, Mode::Curve);

        click(&mut rt, "mode-manual");
        match active(&rt).config.mode {
            Mode::Manual { speed_pct } => assert!(speed_pct <= 100),
            other => panic!("expected Manual, got {other:?}"),
        }
        assert_eq!(active(&rt).target_pct, Some(active(&rt).fan_pct));
        assert!(active(&rt).dirty, "switching modes is an unsaved change");

        click(&mut rt, "mode-auto");
        assert_eq!(active(&rt).config.mode, Mode::Auto);
        assert_eq!(active(&rt).target_pct, None);

        click(&mut rt, "mode-curve");
        assert_eq!(active(&rt).config.mode, Mode::Curve);
        assert_eq!(
            active(&rt).target_pct,
            Some(interpolate_curve(
                &active(&rt).config.curve,
                active(&rt).effective_temp_c
            ))
        );
    }

    #[test]
    fn preset_buttons_replace_the_curve_and_switch_to_curve_mode() {
        let mut rt = runtime_for_scene(scene_default);

        click(&mut rt, "preset-aggressive");
        assert_eq!(active(&rt).config.curve, Preset::Aggressive.points());
        assert_eq!(active(&rt).config.mode, Mode::Curve);
        assert!(active(&rt).dirty);
        assert_eq!(active_preset(active(&rt)), Some(Preset::Aggressive));

        click(&mut rt, "preset-quiet");
        assert_eq!(active(&rt).config.curve, Preset::Quiet.points());
        assert_eq!(active(&rt).config.mode, Mode::Curve);
        assert_eq!(active_preset(active(&rt)), Some(Preset::Quiet));

        click(&mut rt, "preset-balanced");
        assert_eq!(active(&rt).config.curve, Preset::Balanced.points());
        assert_eq!(active_preset(active(&rt)), Some(Preset::Balanced));
        let curve_len = active(&rt).config.curve.len();
        assert!(active(&rt).selected_point < curve_len);

        // Presets also pull the UI back into Curve mode from Manual.
        click(&mut rt, "mode-manual");
        assert!(matches!(active(&rt).config.mode, Mode::Manual { .. }));
        click(&mut rt, "preset-zero-rpm");
        assert_eq!(active(&rt).config.curve, Preset::ZeroRpm.points());
        assert_eq!(active(&rt).config.mode, Mode::Curve);
        assert_eq!(active_preset(active(&rt)), Some(Preset::ZeroRpm));

        // Pump Quiet shortcut is for hwmon / pump channels only; it applies the
        // pump preset with the enforced floor.
        assert!(rt.find("preset-pump-quiet").is_none());
    }

    #[test]
    fn dragging_a_curve_point_moves_it_within_bounds_and_keeps_the_curve_sorted() {
        let mut rt = runtime_for_scene(scene_default);
        let before = active(&rt).config.curve.clone();
        assert_eq!(
            before[2],
            CurvePoint {
                temp_c: 55.0,
                speed_pct: 30
            }
        );

        // A modest up-right drag raises both temperature and speed.
        drag(&mut rt, "curve-point-2", 34.0, -46.0);
        let after = active(&rt).config.curve.clone();
        assert_eq!(active(&rt).selected_point, 2);
        assert!(active(&rt).dirty, "dragging a point marks the config dirty");
        assert_eq!(after.len(), before.len());
        let moved = after[2];
        assert!(
            moved.temp_c > before[2].temp_c,
            "temperature should rise: {moved:?}"
        );
        assert!(
            moved.speed_pct > before[2].speed_pct,
            "speed should rise: {moved:?}"
        );
        assert!((20.0..=85.0).contains(&moved.temp_c));
        assert!(
            after.windows(2).all(|w| w[0].temp_c <= w[1].temp_c),
            "sorted: {after:?}"
        );

        // A huge up-right drag is clamped by the next neighbour (65°C) and the 100% ceiling.
        drag(&mut rt, "curve-point-2", 420.0, -420.0);
        let high = active(&rt).config.curve.clone();
        assert_eq!(high[2].speed_pct, 100, "speed clamps at 100%: {high:?}");
        assert!(
            (high[2].temp_c - (high[3].temp_c - 1.0)).abs() < 0.01,
            "temperature clamps one degree below the next point: {high:?}"
        );
        assert!(
            high.windows(2).all(|w| w[0].temp_c <= w[1].temp_c),
            "sorted: {high:?}"
        );

        // A huge down-left drag is clamped by the previous neighbour (48°C) and the 0% floor.
        drag(&mut rt, "curve-point-2", -420.0, 420.0);
        let low = active(&rt).config.curve.clone();
        assert_eq!(low[2].speed_pct, 0, "speed clamps at 0%: {low:?}");
        assert!(
            (low[2].temp_c - (low[1].temp_c + 1.0)).abs() < 0.01,
            "temperature clamps one degree above the previous point: {low:?}"
        );
        assert!((20.0..=85.0).contains(&low[2].temp_c));
        assert!(
            low.windows(2).all(|w| w[0].temp_c <= w[1].temp_c),
            "sorted: {low:?}"
        );

        // Every point stays inside the valid domain.
        for p in &low {
            assert!(
                (20.0..=85.0).contains(&p.temp_c),
                "temp out of bounds: {p:?}"
            );
            assert!(p.speed_pct <= 100);
        }
    }

    #[test]
    fn curve_points_align_with_plot_geometry() {
        let rt = runtime_for_scene(scene_default);
        let (plot_rect, _) = rt.presented("curve-plot").expect("plot presented");
        assert_eq!(plot_rect[2], 636.0, "plot width at 1040x720");
        assert_eq!(plot_rect[3], 360.0, "plot height at 1040x720");
        let geom = PlotGeom {
            w: plot_rect[2],
            h: plot_rect[3],
        };

        let curve = active(&rt).config.curve.clone();
        for (i, p) in curve.iter().enumerate() {
            let (rect, _) = rt
                .presented(&format!("curve-point-{i}"))
                .unwrap_or_else(|| panic!("curve point {i} not presented"));
            let center_x = rect[0] + rect[2] * 0.5;
            let center_y = rect[1] + rect[3] * 0.5;
            let expect_x = plot_rect[0] + geom.fx(p.temp_c) * plot_rect[2];
            let expect_y = plot_rect[1] + geom.fy(f32::from(p.speed_pct)) * plot_rect[3];
            assert!(
                (center_x - expect_x).abs() < 0.05,
                "point {i} x: {center_x} vs {expect_x}"
            );
            assert!(
                (center_y - expect_y).abs() < 0.05,
                "point {i} y: {center_y} vs {expect_y}"
            );
        }
    }

    #[test]
    fn safety_label_stays_inside_the_crimson_safety_zone() {
        let mut rt = runtime_for_scene(scene_default);
        let check = |rt: &Runtime<State>, safety_c: f32| {
            let (plot, _) = rt.presented("curve-plot").expect("plot");
            let (label, _) = rt.presented("safety-label").expect("safety label");
            let geom = PlotGeom {
                w: plot[2],
                h: plot[3],
            };
            let x_safe = plot[0] + geom.x(safety_c);
            assert!(
                label[0] >= x_safe - 0.5,
                "safety label starts before the safety zone at {safety_c}°C: {label:?} vs x_safe {x_safe}"
            );
            assert!(
                label[0] + label[2] <= plot[0] + plot[2] - PLOT_INSET + 0.5,
                "safety label overflows the plot right edge at {safety_c}°C: {label:?}"
            );
        };
        check(&rt, 85.0);

        // CPU-sourced channels use the 95°C threshold; even the narrower
        // 95..105°C zone must contain the annotation.
        click(&mut rt, "channel-tab-1");
        click(&mut rt, "src-cpu");
        assert_eq!(active(&rt).safety_c(), 95.0);
        check(&rt, 95.0);

        // Switching back to the GPU source restores the 85°C threshold.
        click(&mut rt, "src-max");
        assert_eq!(active(&rt).safety_c(), 85.0);
        check(&rt, 85.0);
    }

    #[test]
    fn add_delete_hysteresis_and_reset_auto_produce_expected_transitions() {
        let mut rt = runtime_for_scene(scene_default);
        let n0 = active(&rt).config.curve.len();
        assert_eq!(n0, 6);

        // Add a point: count grows, the new point is selected, config is dirty.
        click(&mut rt, "btn-add-point");
        let n1 = active(&rt).config.curve.len();
        assert_eq!(n1, n0 + 1);
        assert!(active(&rt).selected_point < n1);
        let added_idx = active(&rt).selected_point;
        let added = active(&rt).config.curve[added_idx];
        assert!((20.0..=85.0).contains(&added.temp_c));
        assert!(
            active(&rt)
                .config
                .curve
                .windows(2)
                .all(|w| w[0].temp_c < w[1].temp_c)
        );
        assert!(active(&rt).dirty);

        // Delete the selected point: back to the original count and curve.
        click(&mut rt, "btn-delete-point");
        assert_eq!(active(&rt).config.curve.len(), n0);
        assert_eq!(active(&rt).config.curve, Preset::ZeroRpm.points());
        assert!(active(&rt).selected_point < n0);

        // Hysteresis steps by 0.5°C and clamps to 0..=15.
        let h0 = active(&rt).config.hysteresis_c;
        click(&mut rt, "hyst-inc");
        assert!((active(&rt).config.hysteresis_c - (h0 + 0.5)).abs() < 1e-6);
        click(&mut rt, "hyst-dec");
        assert!((active(&rt).config.hysteresis_c - h0).abs() < 1e-6);
        for _ in 0..12 {
            click(&mut rt, "hyst-dec");
        }
        assert_eq!(active(&rt).config.hysteresis_c, 0.0);
        for _ in 0..40 {
            click(&mut rt, "hyst-inc");
        }
        assert_eq!(active(&rt).config.hysteresis_c, 15.0);

        // Ramp step moves by 1 and clamps to 1..=25.
        let r0 = active(&rt).config.ramp_step_pct;
        click(&mut rt, "ramp-inc");
        assert_eq!(
            active(&rt).config.ramp_step_pct,
            (r0 + 1).min(25)
        );
        click(&mut rt, "ramp-dec");
        assert_eq!(active(&rt).config.ramp_step_pct, r0);
        for _ in 0..40 {
            click(&mut rt, "ramp-inc");
        }
        assert_eq!(active(&rt).config.ramp_step_pct, 25);
        for _ in 0..40 {
            click(&mut rt, "ramp-dec");
        }
        assert_eq!(active(&rt).config.ramp_step_pct, 1);

        // Apply clears the dirty flag in mock/offline preview mode.
        assert!(active(&rt).dirty);
        click(&mut rt, "btn-apply");
        assert!(!active(&rt).dirty);

        // Reset to Auto switches mode and clears dirty.
        click(&mut rt, "btn-reset-auto");
        assert_eq!(active(&rt).config.mode, Mode::Auto);
        assert_eq!(active(&rt).target_pct, None);
        assert!(!active(&rt).dirty);

        // Deleting stops at two points (button disabled / muted below that).
        while active(&rt).config.curve.len() > MIN_POINTS {
            click(&mut rt, "btn-delete-point");
        }
        assert_eq!(active(&rt).config.curve.len(), 2);
        click(&mut rt, "btn-delete-point");
        assert_eq!(active(&rt).config.curve.len(), 2);
    }

    #[test]
    fn manual_mode_slider_and_step_buttons_adjust_speed() {
        let mut rt = runtime_for_scene(scene_manual);
        assert_eq!(active(&rt).config.mode, Mode::Manual { speed_pct: 65 });
        assert_eq!(active(&rt).target_pct, Some(65));

        click(&mut rt, "manual-inc");
        assert_eq!(active(&rt).config.mode, Mode::Manual { speed_pct: 70 });
        assert_eq!(active(&rt).target_pct, Some(70));
        click(&mut rt, "manual-dec");
        assert_eq!(active(&rt).config.mode, Mode::Manual { speed_pct: 65 });
        assert!(active(&rt).dirty);

        // Drag the slider to a quarter of its width -> 25%.
        let (sx, sy) = find(&rt, "manual-slider");
        let (rect, _) = rt.presented("manual-slider").expect("slider presented");
        let left = rect[0];
        let width = rect[2];
        rt.pointer_down(sx, sy);
        rt.pointer_move(left + width * 0.25, sy);
        rt.pointer_up(left + width * 0.25, sy);
        rt.frame(0.0);
        match active(&rt).config.mode {
            Mode::Manual { speed_pct } => {
                assert!(
                    (speed_pct as i32 - 25).abs() <= 2,
                    "slider mapped to {speed_pct}%"
                )
            }
            other => panic!("expected Manual, got {other:?}"),
        }

        // Clamps to 100% at the far right edge and 0% at the far left.
        drag(&mut rt, "manual-slider", 2000.0, 0.0);
        assert_eq!(active(&rt).config.mode, Mode::Manual { speed_pct: 100 });
        drag(&mut rt, "manual-slider", -2000.0, 0.0);
        assert_eq!(active(&rt).config.mode, Mode::Manual { speed_pct: 0 });
    }

    #[test]
    fn channel_tabs_switch_channels_with_independent_state() {
        let mut rt = runtime_for_scene(scene_default);
        assert_eq!(rt.state.active_channel, 0);
        assert_eq!(rt.state.channels.len(), 3);
        assert_eq!(rt.state.channels[0].id, "gpu");
        assert_eq!(rt.state.channels[1].id, "hwmon:nct6686:pwm1");
        assert_eq!(rt.state.channels[2].id, "hwmon:nct6686:pwm2");

        // Edit the GPU channel (manual mode) -> GPU becomes dirty.
        click(&mut rt, "mode-manual");
        assert!(rt.state.channels[0].dirty);
        assert!(matches!(
            rt.state.channels[0].config.mode,
            Mode::Manual { .. }
        ));

        // Switch to the CPU radiator tab: clean, independent config.
        click(&mut rt, "channel-tab-1");
        assert_eq!(rt.state.active_channel, 1);
        assert_eq!(active(&rt).config.mode, Mode::Curve);
        assert!(!rt.state.channels[1].dirty);

        // Edit the CPU channel's temperature source and floor.
        click(&mut rt, "src-gpu");
        assert_eq!(rt.state.channels[1].config.temp_source, TempSource::Gpu);
        assert!(rt.state.channels[1].dirty);
        assert_eq!(rt.state.channels[0].config.temp_source, TempSource::Gpu);
        click(&mut rt, "floor-inc");
        assert_eq!(rt.state.channels[1].floor(), 25);

        // Switch to the AIO pump tab: distinct role, floor, and dirty state.
        click(&mut rt, "channel-tab-2");
        assert_eq!(rt.state.active_channel, 2);
        assert_eq!(active(&rt).config.role, ChannelRole::AioPump);
        assert_eq!(active(&rt).floor(), 50);
        assert!(!rt.state.channels[2].dirty);
        click(&mut rt, "floor-dec");
        assert_eq!(rt.state.channels[2].floor(), 45);

        // Switching back preserves every channel's independent edits.
        click(&mut rt, "channel-tab-0");
        assert_eq!(rt.state.active_channel, 0);
        assert!(matches!(
            rt.state.channels[0].config.mode,
            Mode::Manual { .. }
        ));
        assert!(rt.state.channels[0].dirty);
        assert_eq!(rt.state.channels[1].config.temp_source, TempSource::Gpu);
        assert_eq!(rt.state.channels[1].floor(), 25);
        assert_eq!(rt.state.channels[2].floor(), 45);
        assert_eq!(rt.state.channels[2].config.role, ChannelRole::AioPump);
    }

    #[test]
    fn temp_source_switching_updates_safety_threshold_and_effective_temp() {
        let mut rt = runtime_for_scene(scene_cpu);
        assert_eq!(rt.state.active_channel, 1);
        assert_eq!(
            active(&rt).config.temp_source,
            TempSource::MaxCpuGpu,
            "cpu scene uses max-of-both source"
        );
        let gpu_temp = rt.state.gpu_temp_c;
        let cpu_temp = rt.state.cpu_temp_c.expect("cpu temp present");

        // Max -> GPU: threshold becomes 85°C and effective temp follows the GPU.
        click(&mut rt, "src-gpu");
        assert_eq!(active(&rt).config.temp_source, TempSource::Gpu);
        assert_eq!(active(&rt).safety_c(), 85.0);
        assert!((active(&rt).effective_temp_c - gpu_temp).abs() < 0.01);
        assert!(active(&rt).dirty);
        assert_eq!(
            active(&rt).target_pct,
            Some(interpolate_curve(
                &active(&rt).config.curve,
                active(&rt).effective_temp_c
            )
            .clamp(active(&rt).floor(), 100))
        );

        // GPU -> CPU: threshold becomes 95°C and effective temp follows the CPU.
        click(&mut rt, "src-cpu");
        assert_eq!(active(&rt).config.temp_source, TempSource::Cpu);
        assert_eq!(active(&rt).safety_c(), 95.0);
        assert!((active(&rt).effective_temp_c - cpu_temp).abs() < 0.01);

        // With the 95°C threshold, the last point can be dragged out to 95°C...
        drag(&mut rt, "curve-point-4", 300.0, 0.0);
        assert_eq!(
            active(&rt).config.curve.last().unwrap().temp_c,
            95.0,
            "point clamps at the CPU safety threshold"
        );

        // ...and switching back to a GPU-sourced channel clamps it to 85°C.
        click(&mut rt, "src-gpu");
        assert!(
            active(&rt)
                .config
                .curve
                .iter()
                .all(|p| p.temp_c <= 85.0 && p.temp_c >= POINT_TEMP_MIN),
            "curve temps clamp to the new safety threshold: {:?}",
            active(&rt).config.curve
        );
        assert_eq!(active(&rt).safety_c(), 85.0);

        // Max follows whichever of CPU / GPU is hotter.
        click(&mut rt, "src-max");
        assert_eq!(active(&rt).config.temp_source, TempSource::MaxCpuGpu);
        assert_eq!(active(&rt).safety_c(), 85.0);
        assert!(
            (active(&rt).effective_temp_c - cpu_temp.max(gpu_temp)).abs() < 0.01
        );
        assert!(active(&rt).config.validate().is_ok());
    }

    #[test]
    fn aio_pump_minimum_floor_is_enforced() {
        // ---- Pump channel: floor stepper, drag clamping, preset floor ----
        let mut rt = runtime_for_scene(scene_pump);
        assert_eq!(rt.state.active_channel, 2);
        assert_eq!(active(&rt).config.role, ChannelRole::AioPump);
        assert_eq!(active(&rt).floor(), AIO_PUMP_DEFAULT_MIN_SPEED);
        assert!(rt.find("floor-label").is_some(), "pump floor badge missing");
        assert!(rt.find("preset-pump-quiet").is_some());

        // floor-dec stops at the 40% pump safety floor.
        click(&mut rt, "floor-dec");
        assert_eq!(active(&rt).floor(), 45);
        assert_eq!(active(&rt).config.min_speed_pct, 45);
        click(&mut rt, "floor-dec");
        assert_eq!(active(&rt).floor(), 40);
        click(&mut rt, "floor-dec");
        assert_eq!(
            active(&rt).floor(),
            AIO_PUMP_MIN_SPEED_FLOOR,
            "floor-dec never goes below 40% for a pump"
        );
        click(&mut rt, "floor-inc");
        assert_eq!(active(&rt).floor(), 45);
        click(&mut rt, "floor-inc");
        assert_eq!(active(&rt).floor(), 50);

        // Dragging a curve point far downward clamps its speed to the floor.
        assert_eq!(
            active(&rt).config.curve[0],
            CurvePoint {
                temp_c: 30.0,
                speed_pct: 75
            }
        );
        drag(&mut rt, "curve-point-0", 0.0, 400.0);
        assert_eq!(
            active(&rt).config.curve[0].speed_pct, 50,
            "curve point speed clamps to the 50% pump floor"
        );
        assert!(active(&rt).dirty);

        // Applying Zero-RPM on a pump clamps every point to >= floor.
        click(&mut rt, "preset-zero-rpm");
        assert_eq!(
            active(&rt).config.curve,
            Preset::ZeroRpm.points_with_floor(50)
        );
        assert!(active(&rt).config.curve.iter().all(|p| p.speed_pct >= 50));
        assert_eq!(active(&rt).config.mode, Mode::Curve);
        assert_eq!(active_preset(active(&rt)), Some(Preset::ZeroRpm));

        // Raising the floor clamps all curve points up to the new floor.
        click(&mut rt, "floor-inc");
        click(&mut rt, "floor-inc");
        click(&mut rt, "floor-inc");
        click(&mut rt, "floor-inc");
        click(&mut rt, "floor-inc");
        click(&mut rt, "floor-inc");
        assert_eq!(active(&rt).floor(), PUMP_MAX_FLOOR_PCT);
        assert_eq!(
            active(&rt).config.curve,
            Preset::ZeroRpm.points_with_floor(PUMP_MAX_FLOOR_PCT)
        );
        click(&mut rt, "floor-inc");
        assert_eq!(
            active(&rt).floor(),
            PUMP_MAX_FLOOR_PCT,
            "pump floor caps at 80%"
        );

        // Pump Quiet one-click button applies the pump preset with the floor.
        click(&mut rt, "preset-quiet");
        assert_eq!(active(&rt).config.curve, Preset::Quiet.points_with_floor(80));
        click(&mut rt, "preset-pump-quiet");
        assert_eq!(
            active(&rt).config.curve,
            Preset::PumpQuiet.points_with_floor(80)
        );
        assert_eq!(active(&rt).config.mode, Mode::Curve);
        assert_eq!(active_preset(active(&rt)), Some(Preset::PumpQuiet));

        // Pump manual mode clamps slider and step buttons to the floor.
        click(&mut rt, "mode-manual");
        match active(&rt).config.mode {
            Mode::Manual { speed_pct } => assert_eq!(speed_pct, 80),
            other => panic!("expected Manual, got {other:?}"),
        }
        click(&mut rt, "manual-inc");
        assert_eq!(active(&rt).config.mode, Mode::Manual { speed_pct: 85 });
        click(&mut rt, "manual-dec");
        assert_eq!(active(&rt).config.mode, Mode::Manual { speed_pct: 80 });
        drag(&mut rt, "manual-slider", -400.0, 0.0);
        assert_eq!(active(&rt).config.mode, Mode::Manual { speed_pct: 80 });

        // ---- CPU fan channel: switching role to AIO Pump enforces >= 40%, default 50% ----
        let mut rt = runtime_for_scene(scene_cpu);
        assert_eq!(active(&rt).config.role, ChannelRole::CpuFan);
        assert_eq!(active(&rt).config.min_speed_pct, 20);
        assert_eq!(active(&rt).floor(), 20);

        click(&mut rt, "role-pump");
        assert_eq!(active(&rt).config.role, ChannelRole::AioPump);
        assert_eq!(
            active(&rt).config.min_speed_pct,
            AIO_PUMP_DEFAULT_MIN_SPEED
        );
        assert_eq!(active(&rt).floor(), 50);
        assert_eq!(
            active(&rt).config.curve,
            Preset::Balanced.points_with_floor(50),
            "switching to pump clamps the balanced curve to the 50% floor"
        );
        assert_eq!(active_preset(active(&rt)), Some(Preset::Balanced));
        // The clamped curve (30,50)..(60,55) evaluates to 53% at 55°C, above the 50% floor.
        assert_eq!(
            active(&rt).target_pct,
            Some(interpolate_curve(&active(&rt).config.curve, 55.0))
        );
        assert!(active(&rt).target_pct.unwrap() >= 50);
        assert!(active(&rt).dirty);

        click(&mut rt, "floor-dec");
        assert_eq!(active(&rt).floor(), 45);
        click(&mut rt, "floor-dec");
        assert_eq!(active(&rt).floor(), AIO_PUMP_MIN_SPEED_FLOOR);
        click(&mut rt, "floor-dec");
        assert_eq!(active(&rt).floor(), AIO_PUMP_MIN_SPEED_FLOOR);

        // Switching back to Fan keeps the floor and restores the CPU fan role.
        click(&mut rt, "role-fan");
        assert_eq!(active(&rt).config.role, ChannelRole::CpuFan);
        assert_eq!(active(&rt).floor(), AIO_PUMP_MIN_SPEED_FLOOR);
        assert!(active(&rt).config.validate().is_ok());
    }

    #[test]
    fn identify_button_marks_hwmon_channel_as_identifying() {
        let mut rt = runtime_for_scene(scene_cpu);
        assert!(!rt.state.channels[1].identifying);
        assert!(rt.find("identify-pill").is_none());

        click(&mut rt, "btn-identify");
        assert!(rt.state.channels[1].identifying);
        assert!(
            rt.find("identify-pill").is_some(),
            "identifying pill appears in the top bar"
        );
        assert!(!rt.state.channels[0].identifying);
        assert!(!rt.state.channels[2].identifying);

        // GPU channels have no header to identify.
        let rt = runtime_for_scene(scene_default);
        assert!(rt.find("btn-identify").is_none());
        assert!(rt.find("src-gpu").is_none());
        assert!(rt.find("role-pump").is_none());
    }

    #[test]
    fn scenes_layout_and_render_cleanly() {
        for (name, scene) in [
            ("default", scene_default as fn(&mut State)),
            ("cpu", scene_cpu),
            ("pump", scene_pump),
            ("manual", scene_manual),
            ("hot", scene_hot),
        ] {
            let mut state = State::mock();
            scene(&mut state);
            let mut rt = Runtime::new(state, view, VIEWPORT, Env::new(true, 2.0));
            rt.frame(0.0);
            for _ in 0..4 {
                rt.frame(1.0 / 60.0);
            }

            // Core widgets exist in every scene.
            for key in [
                "top-bar",
                "channel-tabs",
                "channel-tab-0",
                "channel-tab-1",
                "channel-tab-2",
                "curve-card",
                "curve-plot",
                "history-card",
                "history-spark",
                "mode-card",
                "mode-curve",
                "mode-manual",
                "mode-auto",
                "safety-card",
                "floor-dec",
                "floor-inc",
                "floor-value",
                "presets-card",
                "preset-zero-rpm",
                "preset-quiet",
                "preset-balanced",
                "preset-aggressive",
                "tuning-card",
                "hyst-dec",
                "hyst-inc",
                "ramp-dec",
                "ramp-inc",
                "actions-card",
                "btn-apply",
                "btn-reset-auto",
                "btn-add-point",
                "btn-delete-point",
            ] {
                assert!(rt.find(key).is_some(), "{name}: missing element `{key}`");
            }
            let active = &rt.state.channels[rt.state.active_index()];
            for i in 0..active.config.curve.len() {
                assert!(
                    rt.presented(&format!("curve-point-{i}")).is_some(),
                    "{name}: curve point {i} was not painted"
                );
            }

            // The top bar and tab strip stay inside the window bounds.
            let (top, _) = rt.presented("top-bar").expect("top bar");
            assert!(
                top[0] >= 0.0
                    && top[1] >= 0.0
                    && top[0] + top[2] <= VIEWPORT.0 + 0.01,
                "{name}: {top:?}"
            );
            assert!(
                (top[2] - (VIEWPORT.0 - 2.0 * PAD)).abs() < 0.5,
                "{name}: top bar width {}",
                top[2]
            );

            let (tabs, _) = rt.presented("channel-tabs").expect("channel tabs");
            assert!(
                (tabs[2] - (VIEWPORT.0 - 2.0 * PAD)).abs() < 0.5,
                "{name}: channel tabs width {}",
                tabs[2]
            );
            assert!(
                (tabs[1] - (top[1] + top[3] + MAIN_GAP)).abs() < 0.5,
                "{name}: channel tabs y {} vs top bottom {}",
                tabs[1],
                top[1] + top[3]
            );

            let (apply, _) = rt.presented("btn-apply").expect("apply button");
            assert!(
                apply[1] + apply[3] <= VIEWPORT.1 - PAD + 0.01,
                "{name}: apply button outside window: {apply:?}"
            );
            assert!(
                apply[0] >= 0.0 && apply[0] + apply[2] <= VIEWPORT.0,
                "{name}: apply button x: {apply:?}"
            );
            let (reset, _) = rt.presented("btn-reset-auto").expect("reset button");
            assert!(
                reset[1] + reset[3] <= VIEWPORT.1 - PAD + 0.01,
                "{name}: reset button outside window: {reset:?}"
            );

            let (plot, _) = rt.presented("curve-plot").expect("plot");
            assert!(
                plot[0] + plot[2] <= VIEWPORT.0 - PAD,
                "{name}: plot overflows horizontally: {plot:?}"
            );
            assert!(
                plot[1] + plot[3] <= VIEWPORT.1 - PAD,
                "{name}: plot overflows vertically: {plot:?}"
            );
            assert_eq!((plot[2], plot[3]), (636.0, 360.0), "{name}: plot size");

            let hwmon = active.is_hwmon();
            if hwmon {
                for key in ["btn-identify", "src-gpu", "src-cpu", "src-max", "role-fan", "role-pump", "preset-pump-quiet"] {
                    assert!(rt.find(key).is_some(), "{name}: missing hwmon element `{key}`");
                }
            } else {
                for key in ["btn-identify", "src-gpu", "src-cpu", "src-max", "role-fan", "role-pump", "preset-pump-quiet"] {
                    assert!(rt.find(key).is_none(), "{name}: unexpected element `{key}`");
                }
            }

            // Mode-specific widgets and floor badge.
            match name {
                "default" => {
                    assert_eq!(rt.state.active_channel, 0);
                    assert_eq!(rt.state.channels.len(), 3);
                    assert_eq!(active.id, "gpu");
                    assert_eq!(active.config.mode, Mode::Curve);
                    assert_eq!(active.config.min_speed_pct, 0);
                    assert_eq!(active.selected_point, 2);
                    assert_eq!(active.history.len(), 60);
                    assert_eq!(active.effective_temp_c, 58.0);
                    assert_eq!(active.fan_pct, 36);
                    assert_eq!(active.target_pct, Some(36));
                    let last = active.history.last().unwrap();
                    assert!((last.temp_c - 58.0).abs() < 0.01);
                    assert_eq!(last.fan_pct, 36);
                    assert_eq!(rt.state.gpu_temp_c, 58.0);
                    assert_eq!(rt.state.cpu_temp_c, Some(54.0));
                    assert!(rt.find("manual-slider").is_none());
                    assert!(rt.find("floor-label").is_none());
                    assert!(rt.find("override-pill").is_none());
                    assert!(rt.find("identify-pill").is_none());
                }
                "cpu" => {
                    assert_eq!(rt.state.active_channel, 1);
                    assert_eq!(active.id, "hwmon:nct6686:pwm1");
                    assert_eq!(active.config.role, ChannelRole::CpuFan);
                    assert_eq!(active.config.temp_source, TempSource::MaxCpuGpu);
                    assert_eq!(active.config.mode, Mode::Curve);
                    assert_eq!(active.config.min_speed_pct, 20);
                    assert_eq!(active.config.curve, Preset::Balanced.points_with_floor(20));
                    assert_eq!(active.effective_temp_c, 55.0);
                    assert_eq!(active.fan_pct, 48);
                    assert_eq!(active.target_pct, Some(48));
                    assert_eq!(active.rpm, Some(1265));
                    assert_eq!(active.history.len(), 60);
                    let last = active.history.last().unwrap();
                    assert!((last.temp_c - 55.0).abs() < 0.01);
                    assert_eq!(last.fan_pct, 48);
                    assert_eq!(last.rpm, Some(1265));
                    assert!(rt.find("manual-slider").is_none());
                    assert!(rt.find("floor-label").is_some());
                    assert!(rt.find("override-pill").is_none());
                }
                "pump" => {
                    assert_eq!(rt.state.active_channel, 2);
                    assert_eq!(active.id, "hwmon:nct6686:pwm2");
                    assert_eq!(active.config.role, ChannelRole::AioPump);
                    assert_eq!(active.config.temp_source, TempSource::Cpu);
                    assert_eq!(active.config.mode, Mode::Curve);
                    assert_eq!(active.config.min_speed_pct, 50);
                    assert_eq!(
                        active.config.curve,
                        Preset::PumpQuiet.points_with_floor(50)
                    );
                    assert_eq!(active.effective_temp_c, 54.0);
                    assert_eq!(active.fan_pct, 75);
                    assert_eq!(active.target_pct, Some(75));
                    assert_eq!(active.rpm, Some(2580));
                    assert_eq!(active.selected_point, 1);
                    assert_eq!(active.history.len(), 60);
                    let last = active.history.last().unwrap();
                    assert!((last.temp_c - 54.0).abs() < 0.01);
                    assert_eq!(last.fan_pct, 75);
                    assert_eq!(last.rpm, Some(2580));
                    assert!(rt.find("manual-slider").is_none());
                    assert!(rt.find("floor-label").is_some());
                    assert_eq!(active_preset(active), Some(Preset::PumpQuiet));
                }
                "manual" => {
                    assert_eq!(rt.state.active_channel, 0);
                    assert_eq!(active.config.mode, Mode::Manual { speed_pct: 65 });
                    assert_eq!(active.target_pct, Some(65));
                    assert_eq!(active.effective_temp_c, 49.0);
                    assert_eq!(active.fan_pct, 65);
                    assert!(rt.find("manual-slider").is_some(), "manual slider missing");
                    assert!(rt.find("manual-dec").is_some());
                    assert!(rt.find("manual-inc").is_some());
                    assert!(rt.find("floor-label").is_none());
                }
                "hot" => {
                    assert_eq!(rt.state.active_channel, 0);
                    assert!(active.thermal_override);
                    assert!(rt.find("override-pill").is_some(), "thermal override badge missing");
                    assert_eq!(active.effective_temp_c, 87.5);
                    assert_eq!(active.fan_pct, 100);
                    assert_eq!(active.target_pct, Some(100));
                    assert_eq!(rt.state.gpu_pstate, 0);
                    assert!(rt.find("manual-slider").is_none());
                    assert!(rt.find("floor-label").is_none());
                }
                other => panic!("unknown scene {other}"),
            }
        }
    }

    #[test]
    fn small_window_layout_still_fits_the_plot_and_sidebar_scrolls() {
        let state = State::mock();
        let mut rt = Runtime::new(state, view, (MIN_WIN_W, MIN_WIN_H), Env::new(true, 2.0));
        rt.frame(0.0);
        let (plot, _) = rt.presented("curve-plot").expect("plot");
        assert_eq!((plot[2], plot[3]), (516.0, 260.0), "plot size at 920x620");
        assert!(plot[0] >= 0.0 && plot[0] + plot[2] <= MIN_WIN_W, "plot: {plot:?}");
        assert!(plot[1] >= 0.0 && plot[1] + plot[3] <= MIN_WIN_H, "plot: {plot:?}");
        for i in 0..rt.state.channels[0].config.curve.len() {
            assert!(rt.presented(&format!("curve-point-{i}")).is_some());
        }
        assert!(rt.find("btn-apply").is_some());
    }

    #[test]
    fn mock_telemetry_history_is_deterministic_and_realistic() {
        let default = State::mock();
        assert_eq!(default.channels.len(), 3);
        assert_eq!(default.active_channel, 0);
        let gpu = &default.channels[0];
        assert_eq!(gpu.history.len(), 60);
        assert!(gpu.history.windows(2).all(|w| w[0].timestamp_s < w[1].timestamp_s));
        assert!(gpu
            .history
            .iter()
            .all(|s| (35.0..=70.0).contains(&s.temp_c) && s.fan_pct <= 100));

        let mut manual = State::mock();
        scene_manual(&mut manual);
        assert_eq!(manual.channels[0].config.mode, Mode::Manual { speed_pct: 65 });
        assert_eq!(manual.channels[0].history.len(), 60);
        let last = manual.channels[0].history.last().unwrap();
        assert!((last.temp_c - 49.0).abs() < 0.01);
        assert_eq!(last.fan_pct, 65);
        assert_eq!(manual.channels[0].target_pct, Some(65));

        let mut hot = State::mock();
        scene_hot(&mut hot);
        assert_eq!(hot.channels[0].history.len(), 60);
        let last = hot.channels[0].history.last().unwrap();
        assert!((last.temp_c - 87.5).abs() < 0.01);
        assert_eq!(last.fan_pct, 100);
        assert!(hot.channels[0].history.first().unwrap().temp_c < 62.0);
        assert!(hot.channels[0].thermal_override);
        assert_eq!(hot.channels[0].target_pct, Some(100));

        let mut cpu = State::mock();
        scene_cpu(&mut cpu);
        let ch = &cpu.channels[1];
        assert_eq!(ch.history.len(), 60);
        let last = ch.history.last().unwrap();
        assert!((last.temp_c - 55.0).abs() < 0.01);
        assert_eq!(last.fan_pct, 48);
        assert_eq!(last.rpm, Some(1265));
        assert_eq!(ch.target_pct, Some(48));

        let mut pump = State::mock();
        scene_pump(&mut pump);
        let ch = &pump.channels[2];
        assert_eq!(ch.history.len(), 60);
        let last = ch.history.last().unwrap();
        assert!((last.temp_c - 54.0).abs() < 0.01);
        assert_eq!(last.fan_pct, 75);
        assert_eq!(last.rpm, Some(2580));
        assert_eq!(ch.target_pct, Some(75));
    }

    #[test]
    fn adding_points_stays_sorted_and_respects_the_cap() {
        let mut s = State::mock();
        for _ in 0..20 {
            s.add_point();
        }
        let ch = &s.channels[0];
        assert_eq!(ch.config.curve.len(), MAX_POINTS);
        assert!(
            ch.config
                .curve
                .windows(2)
                .all(|w| w[0].temp_c < w[1].temp_c),
            "{:?}",
            ch.config.curve
        );
        for p in &ch.config.curve {
            assert!((POINT_TEMP_MIN..=ch.safety_c()).contains(&p.temp_c));
            assert!(p.speed_pct <= 100);
        }
        // The edited curve is still a valid fanctl-core config.
        assert!(ch.config.validate().is_ok(), "{:?}", ch.config.validate());
    }

    #[test]
    fn mock_animation_drifts_telemetry_and_caps_history() {
        let mut s = State::mock();
        for tick in 0..200 {
            s.advance_mock(tick);
        }
        assert!(s.gpu_temp_c >= 38.0 && s.gpu_temp_c <= 92.0);
        assert!(s.cpu_temp_c.is_some());
        for ch in &s.channels {
            assert_eq!(ch.history.len(), MAX_HISTORY_SAMPLES);
            assert!(ch.fan_pct <= 100);
            assert!(!ch.dirty, "mock animation must not dirty local edits");
            if let Some(rpm) = ch.rpm {
                assert!(rpm > 0);
            }
            // Every channel sample is inside the valid telemetry domain.
            for sample in &ch.history {
                assert!(sample.temp_c.is_finite());
                assert!(sample.fan_pct <= 100);
            }
        }
    }

    #[test]
    fn apply_status_syncs_channels_and_preserves_unsaved_edits() {
        let mut state = State::mock();
        // Local unsaved edit on the GPU channel.
        state.channels[0].config.min_speed_pct = 15;
        state.channels[0].dirty = true;
        // Pump channel is active; its selection must survive the status refresh.
        state.active_channel = 2;

        let mut remote_gpu = ChannelConfig::default_gpu();
        remote_gpu.mode = Mode::Curve;
        let mut remote_cpu = state.channels[1].config.clone();
        remote_cpu.min_speed_pct = 25;
        let remote_pump = state.channels[2].config.clone();
        let new_cfg = ChannelConfig::default_hwmon(
            "hwmon:nct6686:pwm3",
            "Rear Fan (PWM 3)",
            ChannelRole::CaseFan,
        );

        let status = status_fixture(
            63.0,
            "NVIDIA GeForce RTX 5090",
            vec![
                status_channel(remote_gpu.clone(), ChannelKind::NvidiaGpu, 63.0, 47),
                status_channel(
                    remote_cpu.clone(),
                    ChannelKind::HwmonPwm {
                        chip: "nct6686".to_string(),
                        pwm_index: 1,
                    },
                    57.0,
                    52,
                ),
                status_channel(
                    remote_pump.clone(),
                    ChannelKind::HwmonPwm {
                        chip: "nct6686".to_string(),
                        pwm_index: 2,
                    },
                    57.0,
                    75,
                ),
                status_channel(
                    new_cfg.clone(),
                    ChannelKind::HwmonPwm {
                        chip: "nct6686".to_string(),
                        pwm_index: 3,
                    },
                    57.0,
                    30,
                ),
            ],
        );
        state.apply_status(status);

        // Global telemetry refreshed.
        assert_eq!(state.gpu_name, "NVIDIA GeForce RTX 5090");
        assert_eq!(state.gpu_temp_c, 63.0);
        assert_eq!(state.gpu_power_w, 133.0);
        assert_eq!(state.gpu_pstate, 1);
        assert_eq!(state.cpu_temp_c, Some(57.0));
        assert_eq!(state.poll_interval_ms, 500);

        // Channels synced by id, new channel appended, active selection preserved by id.
        assert_eq!(state.channels.len(), 4);
        assert_eq!(state.channels[3].id, "hwmon:nct6686:pwm3");
        assert_eq!(state.channels[3].config, new_cfg);
        assert_eq!(state.channels[3].fan_pct, 30);
        assert_eq!(
            state.channels[state.active_channel].id,
            "hwmon:nct6686:pwm2"
        );
        assert_eq!(state.channels[state.active_channel].effective_temp_c, 57.0);

        // GPU channel: dirty local edit preserved while live telemetry updates.
        let gpu = &state.channels[0];
        assert_eq!(gpu.config.min_speed_pct, 15);
        assert!(gpu.dirty);
        assert_eq!(gpu.fan_pct, 47);
        assert_eq!(gpu.effective_temp_c, 63.0);
        assert_eq!(
            gpu.target_pct,
            Some(interpolate_curve(&gpu.config.curve, 63.0))
        );

        // CPU channel: clean locally, so remote config + target are adopted.
        let cpu = &state.channels[1];
        assert!(!cpu.dirty);
        assert_eq!(cpu.config.min_speed_pct, 25);
        assert_eq!(cpu.fan_pct, 52);
        assert_eq!(cpu.target_pct, Some(52));
        assert_eq!(cpu.effective_temp_c, 57.0);

        // Pump: clean locally, remote config adopted, telemetry updated.
        let pump = &state.channels[2];
        assert!(!pump.dirty);
        assert_eq!(pump.config, remote_pump);
        assert_eq!(pump.effective_temp_c, 57.0);
        assert_eq!(pump.target_pct, Some(75));
    }

    #[test]
    fn apply_status_confirms_or_drops_pending_apply() {
        let mut state = State::mock();
        let new_config = ChannelConfig {
            mode: Mode::Curve,
            min_speed_pct: 10,
            curve: Preset::Quiet.points_with_floor(10),
            ..ChannelConfig::default_gpu()
        };
        state.channels[0].config = new_config.clone();
        state.channels[0].pending_apply = Some(new_config.clone());
        state.channels[0].dirty = false;

        // Daemon confirms the applied config.
        state.apply_status(status_fixture(
            60.0,
            "NVIDIA GeForce RTX 2070 SUPER",
            vec![
                status_channel(new_config.clone(), ChannelKind::NvidiaGpu, 60.0, 41),
                status_channel(
                    state.channels[1].config.clone(),
                    ChannelKind::HwmonPwm {
                        chip: "nct6686".to_string(),
                        pwm_index: 1,
                    },
                    53.0,
                    45,
                ),
                status_channel(
                    state.channels[2].config.clone(),
                    ChannelKind::HwmonPwm {
                        chip: "nct6686".to_string(),
                        pwm_index: 2,
                    },
                    53.0,
                    75,
                ),
            ],
        ));
        assert!(state.channels[0].pending_apply.is_none());
        assert!(!state.channels[0].dirty);
        assert_eq!(state.channels[0].config, new_config);
        assert_eq!(state.channels[0].target_pct, Some(41));

        // Daemon rejects / overrides the pending config: fall back to the daemon's config.
        let rejected = ChannelConfig {
            mode: Mode::Curve,
            min_speed_pct: 35,
            curve: Preset::Quiet.points_with_floor(35),
            ..ChannelConfig::default_gpu()
        };
        state.channels[0].config = new_config;
        state.channels[0].pending_apply = Some(rejected.clone());
        state.channels[0].dirty = false;
        state.apply_status(status_fixture(
            60.0,
            "NVIDIA GeForce RTX 2070 SUPER",
            vec![
                status_channel(rejected.clone(), ChannelKind::NvidiaGpu, 60.0, 33),
                status_channel(
                    state.channels[1].config.clone(),
                    ChannelKind::HwmonPwm {
                        chip: "nct6686".to_string(),
                        pwm_index: 1,
                    },
                    53.0,
                    45,
                ),
                status_channel(
                    state.channels[2].config.clone(),
                    ChannelKind::HwmonPwm {
                        chip: "nct6686".to_string(),
                        pwm_index: 2,
                    },
                    53.0,
                    75,
                ),
            ],
        ));
        assert!(state.channels[0].pending_apply.is_none());
        assert!(!state.channels[0].dirty);
        assert_eq!(state.channels[0].config, rejected);
    }
}
