//! Pure fan-curve interpolation and the stateful [`FanController`].

use crate::model::{ChannelConfig, CurvePoint, Mode};
use crate::DEFAULT_HYSTERESIS_C;

/// Evaluates a piecewise-linear fan curve at `temp_c`.
///
/// The function is deliberately forgiving so that it can never be tricked into
/// unsafe behavior by malformed configuration:
///
/// * points with non-finite temperatures are ignored and speeds are clamped to
///   `0..=100`;
/// * points are sorted by temperature internally, so unsorted input is fine;
/// * duplicate temperatures are collapsed to the **highest** commanded speed
///   at that temperature (fail-safe toward more cooling);
/// * temperatures at or below the first point return the first point's speed
///   and temperatures at or above the last point return the last point's speed;
/// * between two points the speed is linearly interpolated and rounded to the
///   nearest `u8`;
/// * an empty (or entirely non-finite) curve fails safe to `100` and a `NaN`
///   temperature also fails safe to `100`.
pub fn interpolate_curve(points: &[CurvePoint], temp_c: f32) -> u8 {
    if temp_c.is_nan() {
        return 100;
    }

    let mut sorted: Vec<CurvePoint> = points
        .iter()
        .filter(|point| point.temp_c.is_finite())
        .map(|point| CurvePoint {
            temp_c: point.temp_c,
            speed_pct: point.speed_pct.min(100),
        })
        .collect();
    if sorted.is_empty() {
        return 100;
    }
    sorted.sort_by(|a, b| a.temp_c.total_cmp(&b.temp_c));

    // Collapse duplicate temperatures, keeping the highest speed at each
    // temperature so the resulting curve has strictly increasing temperatures.
    let mut curve: Vec<CurvePoint> = Vec::with_capacity(sorted.len());
    for point in sorted {
        match curve.last_mut() {
            Some(last) if last.temp_c == point.temp_c => {
                last.speed_pct = last.speed_pct.max(point.speed_pct);
            }
            _ => curve.push(point),
        }
    }

    let first = curve[0];
    let last = curve[curve.len() - 1];
    if temp_c <= first.temp_c {
        return first.speed_pct;
    }
    if temp_c >= last.temp_c {
        return last.speed_pct;
    }

    for window in curve.windows(2) {
        let (low, high) = (window[0], window[1]);
        if temp_c <= high.temp_c {
            // `low.temp_c < high.temp_c` because duplicates were collapsed.
            let ratio = (temp_c - low.temp_c) / (high.temp_c - low.temp_c);
            let speed = f32::from(low.speed_pct)
                + ratio * (f32::from(high.speed_pct) - f32::from(low.speed_pct));
            return speed.round().clamp(0.0, 100.0) as u8;
        }
    }
    last.speed_pct
}

/// Result of one [`FanController::evaluate_channel`] tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControlOutput {
    /// Fan speed to command, or `None` when the hardware's automatic fan
    /// control should be left in charge ([`Mode::Auto`] below the thermal
    /// override).
    pub target_pct: Option<u8>,
    /// `true` when the hard thermal safety override fired.
    pub thermal_override: bool,
}

/// Stateful fan controller implementing mode handling, rising/falling-edge
/// hysteresis, ramp smoothing, and the hard thermal safety override.
///
/// One controller instance belongs to one fan channel. The controller holds two
/// pieces of state across ticks:
///
/// * `current_output_pct`: the fan speed commanded on the previous tick, used
///   to limit per-tick changes by [`ChannelConfig::ramp_step_pct`];
/// * `effective_temp_c`: the temperature the curve is evaluated at, held on
///   small downward temperature movements by [`ChannelConfig::hysteresis_c`].
#[derive(Debug, Clone, Default)]
pub struct FanController {
    current_output_pct: Option<u8>,
    effective_temp_c: Option<f32>,
}

impl FanController {
    /// Creates a controller with no previous output or temperature history.
    pub fn new() -> Self {
        Self::default()
    }

    /// Clears all history so the next evaluation behaves like a fresh start
    /// (no ramp smoothing and no held hysteresis temperature).
    pub fn reset(&mut self) {
        self.current_output_pct = None;
        self.effective_temp_c = None;
    }

    /// Returns the fan speed commanded on the previous evaluation tick.
    pub fn current_output_pct(&self) -> Option<u8> {
        self.current_output_pct
    }

    /// Returns the temperature the controller is currently evaluating at.
    pub fn effective_temp_c(&self) -> Option<f32> {
        self.effective_temp_c
    }

    /// Evaluates the controller for one channel tick.
    ///
    /// `gpu_temp_c` and `cpu_temp_c` are the latest readings from each sensor
    /// (or `None` when a sensor is unavailable); the channel's
    /// [`ChannelConfig::temp_source`] selects which one(s) apply.
    ///
    /// Rules, in priority order:
    ///
    /// 1. **Thermal safety override**: if the channel's source reports a
    ///    temperature at or above its safety threshold (85°C for GPU-sourced,
    ///    90°C for CPU-sourced, and either threshold for max-of-both) or a
    ///    `NaN` reading, the controller always returns `Some(100)` with
    ///    `thermal_override: true`, regardless of mode, hysteresis, or ramp
    ///    limits, and stores `100` as the current output.
    /// 2. [`Mode::Auto`]: clears the current output and records the effective
    ///    temperature; returns `target_pct: None`.
    /// 3. [`Mode::Manual`]: targets the clamped manual speed (never below the
    ///    channel role's enforced floor), ramp-limited when a previous output
    ///    exists and `ramp_step_pct > 0`.
    /// 4. [`Mode::Curve`]: applies hysteresis to the effective temperature,
    ///    interpolates the configured curve, clamps to the enforced floor, and
    ///    ramp-limits the result. Missing or `NaN` temperatures fail safe to
    ///    `Some(100)` without flagging `thermal_override`.
    pub fn evaluate_channel(
        &mut self,
        config: &ChannelConfig,
        gpu_temp_c: Option<f32>,
        cpu_temp_c: Option<f32>,
    ) -> ControlOutput {
        // 1. Hard thermal safety override -- must come first and bypass
        //    everything else (mode, hysteresis, ramp smoothing).
        if config
            .temp_source
            .is_thermal_override(gpu_temp_c, cpu_temp_c)
        {
            self.current_output_pct = Some(100);
            self.effective_temp_c = config
                .temp_source
                .effective_temp(gpu_temp_c, cpu_temp_c)
                .map(|temp| {
                    if temp.is_finite() {
                        temp
                    } else {
                        config.temp_source.safety_threshold_c()
                    }
                });
            return ControlOutput {
                target_pct: Some(100),
                thermal_override: true,
            };
        }

        let floor = config.role.enforced_min_speed(config.min_speed_pct);

        match config.mode {
            Mode::Auto => {
                self.current_output_pct = None;
                self.effective_temp_c = config.temp_source.effective_temp(gpu_temp_c, cpu_temp_c);
                ControlOutput {
                    target_pct: None,
                    thermal_override: false,
                }
            }
            Mode::Manual { speed_pct } => {
                // Manual control does not use the curve, so discard any
                // hysteresis temperature held from a previous Curve session.
                self.effective_temp_c = None;
                let raw = speed_pct.clamp(floor, 100);
                let target = self.apply_ramp(raw, config.ramp_step_pct).max(floor);
                self.current_output_pct = Some(target);
                ControlOutput {
                    target_pct: Some(target),
                    thermal_override: false,
                }
            }
            Mode::Curve => {
                let temp_c = match config.temp_source.effective_temp(gpu_temp_c, cpu_temp_c) {
                    Some(temp_c) if !temp_c.is_nan() => temp_c,
                    _ => {
                        // No usable reading for this channel's source: fail safe
                        // to full speed immediately.
                        self.current_output_pct = Some(100);
                        self.effective_temp_c = None;
                        return ControlOutput {
                            target_pct: Some(100),
                            thermal_override: false,
                        };
                    }
                };

                let hysteresis_c = if config.hysteresis_c.is_finite() {
                    config.hysteresis_c.clamp(0.0, 15.0)
                } else {
                    DEFAULT_HYSTERESIS_C
                };

                let effective = match self.effective_temp_c {
                    None => temp_c,
                    Some(previous) => {
                        // Rising edge: follow the temperature immediately.
                        // Falling edge: hold until the drop reaches hysteresis.
                        if temp_c > previous || previous - temp_c >= hysteresis_c {
                            temp_c
                        } else {
                            previous
                        }
                    }
                };
                self.effective_temp_c = Some(effective);

                let raw = interpolate_curve(&config.curve, effective).clamp(floor, 100);
                let target = self.apply_ramp(raw, config.ramp_step_pct).max(floor);
                self.current_output_pct = Some(target);
                ControlOutput {
                    target_pct: Some(target),
                    thermal_override: false,
                }
            }
        }
    }

    /// Moves the current output toward `raw` by at most `step` percentage
    /// points. With no previous output, or with `step == 0`, `raw` is applied
    /// immediately.
    fn apply_ramp(&mut self, raw: u8, step: u8) -> u8 {
        let raw = raw.min(100);
        let output = match self.current_output_pct {
            Some(previous) if step > 0 => {
                if raw > previous {
                    previous.saturating_add(step).min(raw)
                } else {
                    previous.saturating_sub(step).max(raw)
                }
            }
            _ => raw,
        };
        self.current_output_pct = Some(output);
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ChannelRole, Preset, TempSource};
    use crate::{CPU_THERMAL_OVERRIDE_TEMP_C, GPU_THERMAL_OVERRIDE_TEMP_C};

    fn point(temp_c: f32, speed_pct: u8) -> CurvePoint {
        CurvePoint { temp_c, speed_pct }
    }

    fn curve_config(points: Vec<CurvePoint>, hysteresis_c: f32, ramp_step_pct: u8) -> ChannelConfig {
        ChannelConfig {
            mode: Mode::Curve,
            curve: points,
            hysteresis_c,
            ramp_step_pct,
            ..ChannelConfig::default_gpu()
        }
    }

    fn manual_config(speed_pct: u8, ramp_step_pct: u8) -> ChannelConfig {
        ChannelConfig {
            mode: Mode::Manual { speed_pct },
            ramp_step_pct,
            ..ChannelConfig::default_gpu()
        }
    }

    fn eval(
        controller: &mut FanController,
        config: &ChannelConfig,
        temp_c: f32,
    ) -> ControlOutput {
        controller.evaluate_channel(config, Some(temp_c), Some(30.0))
    }

    // -----------------------------------------------------------------------
    // interpolate_curve
    // -----------------------------------------------------------------------

    #[test]
    fn interpolate_below_first_point_clamps_to_first_speed() {
        let points = [point(40.0, 20), point(60.0, 60), point(80.0, 100)];
        assert_eq!(interpolate_curve(&points, 39.9), 20);
        assert_eq!(interpolate_curve(&points, 0.0), 20);
        assert_eq!(interpolate_curve(&points, -50.0), 20);
        assert_eq!(interpolate_curve(&points, f32::NEG_INFINITY), 20);
    }

    #[test]
    fn interpolate_exact_points_return_their_speed() {
        let points = [point(40.0, 20), point(60.0, 60), point(80.0, 100)];
        assert_eq!(interpolate_curve(&points, 40.0), 20);
        assert_eq!(interpolate_curve(&points, 60.0), 60);
        assert_eq!(interpolate_curve(&points, 80.0), 100);
    }

    #[test]
    fn interpolate_midpoints_are_piecewise_linear() {
        let points = [point(40.0, 20), point(60.0, 60), point(80.0, 100)];
        assert_eq!(interpolate_curve(&points, 50.0), 40);
        assert_eq!(interpolate_curve(&points, 55.0), 50);
        assert_eq!(interpolate_curve(&points, 70.0), 80);
        assert_eq!(interpolate_curve(&points, 45.0), 30);
    }

    #[test]
    fn interpolate_rounds_to_nearest_u8() {
        let points = [point(0.0, 0), point(10.0, 25)];
        assert_eq!(interpolate_curve(&points, 1.5), 4);
        assert_eq!(interpolate_curve(&points, 1.8), 5);
        assert_eq!(interpolate_curve(&points, 1.0), 3);
        assert_eq!(interpolate_curve(&points, 0.9), 2);
    }

    #[test]
    fn interpolate_above_last_point_clamps_to_last_speed() {
        let points = [point(40.0, 20), point(60.0, 60), point(80.0, 100)];
        assert_eq!(interpolate_curve(&points, 80.1), 100);
        assert_eq!(interpolate_curve(&points, 200.0), 100);
        assert_eq!(interpolate_curve(&points, f32::INFINITY), 100);

        let capped = [point(40.0, 10), point(60.0, 50)];
        assert_eq!(interpolate_curve(&capped, 60.0), 50);
        assert_eq!(interpolate_curve(&capped, 90.0), 50);
    }

    #[test]
    fn interpolate_handles_unsorted_points() {
        let sorted = [point(40.0, 20), point(60.0, 60), point(80.0, 100)];
        let shuffled = [point(80.0, 100), point(40.0, 20), point(60.0, 60)];
        for temp in [30.0, 40.0, 50.0, 60.0, 70.0, 80.0, 90.0] {
            assert_eq!(
                interpolate_curve(&shuffled, temp),
                interpolate_curve(&sorted, temp),
                "mismatch at {temp}°C"
            );
        }
        assert_eq!(interpolate_curve(&shuffled, 50.0), 40);
    }

    #[test]
    fn interpolate_duplicate_temperatures_prefer_the_higher_speed() {
        let points = [point(50.0, 30), point(50.0, 80), point(80.0, 100)];
        assert_eq!(interpolate_curve(&points, 40.0), 80);
        assert_eq!(interpolate_curve(&points, 50.0), 80);
        assert_eq!(interpolate_curve(&points, 65.0), 90);

        let reversed = [point(50.0, 80), point(50.0, 30), point(80.0, 100)];
        assert_eq!(interpolate_curve(&reversed, 40.0), 80);
        assert_eq!(interpolate_curve(&reversed, 65.0), 90);

        let single_temp = [point(50.0, 10), point(50.0, 90), point(50.0, 40)];
        assert_eq!(interpolate_curve(&single_temp, 20.0), 90);
        assert_eq!(interpolate_curve(&single_temp, 50.0), 90);
        assert_eq!(interpolate_curve(&single_temp, 99.0), 90);
    }

    #[test]
    fn interpolate_single_point_returns_its_speed_everywhere() {
        let points = [point(60.0, 42)];
        assert_eq!(interpolate_curve(&points, 0.0), 42);
        assert_eq!(interpolate_curve(&points, 60.0), 42);
        assert_eq!(interpolate_curve(&points, 120.0), 42);
    }

    #[test]
    fn interpolate_empty_curve_fails_safe_to_full_speed() {
        assert_eq!(interpolate_curve(&[], 40.0), 100);
        assert_eq!(interpolate_curve(&[], 90.0), 100);
    }

    #[test]
    fn interpolate_ignores_non_finite_points_and_clamps_speeds() {
        let points = [
            point(f32::NAN, 10),
            point(40.0, 120),
            point(f32::INFINITY, 20),
            point(60.0, 180),
        ];
        assert_eq!(interpolate_curve(&points, 40.0), 100);
        assert_eq!(interpolate_curve(&points, 60.0), 100);

        let only_invalid = [point(f32::NAN, 10), point(f32::NEG_INFINITY, 20)];
        assert_eq!(interpolate_curve(&only_invalid, 50.0), 100);

        let speeds = [point(40.0, 200), point(60.0, 50)];
        assert_eq!(interpolate_curve(&speeds, 30.0), 100);
        assert_eq!(interpolate_curve(&speeds, 50.0), 75);
    }

    #[test]
    fn interpolate_nan_temperature_fails_safe() {
        let points = Preset::ZeroRpm.points();
        assert_eq!(interpolate_curve(&points, f32::NAN), 100);
    }

    // -----------------------------------------------------------------------
    // Hysteresis
    // -----------------------------------------------------------------------

    #[test]
    fn hysteresis_rising_edge_responds_immediately() {
        let config = curve_config(
            vec![point(40.0, 20), point(60.0, 60), point(80.0, 100)],
            2.0,
            0,
        );
        let mut controller = FanController::new();

        assert_eq!(eval(&mut controller, &config, 50.0).target_pct, Some(40));
        assert_eq!(eval(&mut controller, &config, 50.5).target_pct, Some(41));
        assert_eq!(eval(&mut controller, &config, 55.0).target_pct, Some(50));
        assert_eq!(eval(&mut controller, &config, 60.0).target_pct, Some(60));
    }

    #[test]
    fn hysteresis_small_drop_is_held() {
        let config = curve_config(
            vec![point(40.0, 20), point(60.0, 60), point(80.0, 100)],
            2.0,
            0,
        );
        let mut controller = FanController::new();

        assert_eq!(eval(&mut controller, &config, 55.0).target_pct, Some(50));
        assert_eq!(eval(&mut controller, &config, 54.5).target_pct, Some(50));
        assert_eq!(eval(&mut controller, &config, 53.5).target_pct, Some(50));
        assert_eq!(eval(&mut controller, &config, 53.1).target_pct, Some(50));
    }

    #[test]
    fn hysteresis_drop_at_or_beyond_threshold_updates_effective_temperature() {
        let config = curve_config(
            vec![point(40.0, 20), point(60.0, 60), point(80.0, 100)],
            2.0,
            0,
        );
        let mut controller = FanController::new();

        assert_eq!(eval(&mut controller, &config, 55.0).target_pct, Some(50));
        assert_eq!(eval(&mut controller, &config, 53.0).target_pct, Some(46));
        assert_eq!(eval(&mut controller, &config, 51.0).target_pct, Some(42));
        assert_eq!(eval(&mut controller, &config, 52.0).target_pct, Some(44));
    }

    #[test]
    fn hysteresis_accumulates_drop_across_ticks() {
        let config = curve_config(
            vec![point(40.0, 20), point(60.0, 60), point(80.0, 100)],
            2.0,
            0,
        );
        let mut controller = FanController::new();

        assert_eq!(eval(&mut controller, &config, 60.0).target_pct, Some(60));
        assert_eq!(eval(&mut controller, &config, 59.0).target_pct, Some(60));
        assert_eq!(eval(&mut controller, &config, 58.5).target_pct, Some(60));
        assert_eq!(eval(&mut controller, &config, 58.1).target_pct, Some(60));
        assert_eq!(eval(&mut controller, &config, 58.0).target_pct, Some(56));
    }

    #[test]
    fn hysteresis_of_zero_updates_on_any_change() {
        let config = curve_config(
            vec![point(40.0, 20), point(60.0, 60), point(80.0, 100)],
            0.0,
            0,
        );
        let mut controller = FanController::new();

        assert_eq!(eval(&mut controller, &config, 55.0).target_pct, Some(50));
        assert_eq!(eval(&mut controller, &config, 54.5).target_pct, Some(49));
        assert_eq!(eval(&mut controller, &config, 54.0).target_pct, Some(48));
    }

    #[test]
    fn hysteresis_with_ramp_smoothing_combines_both_behaviours() {
        let config = curve_config(
            vec![point(40.0, 20), point(60.0, 60), point(80.0, 100)],
            2.0,
            5,
        );
        let mut controller = FanController::new();

        assert_eq!(eval(&mut controller, &config, 55.0).target_pct, Some(50));
        assert_eq!(eval(&mut controller, &config, 53.5).target_pct, Some(50));
        assert_eq!(eval(&mut controller, &config, 52.0).target_pct, Some(45));
        assert_eq!(eval(&mut controller, &config, 52.0).target_pct, Some(44));
        assert_eq!(eval(&mut controller, &config, 52.0).target_pct, Some(44));

        let mut controller = FanController::new();
        assert_eq!(eval(&mut controller, &config, 55.0).target_pct, Some(50));
        assert_eq!(eval(&mut controller, &config, 53.0).target_pct, Some(46));
    }

    // -----------------------------------------------------------------------
    // Ramp smoothing
    // -----------------------------------------------------------------------

    #[test]
    fn ramp_smoothing_steps_up_by_at_most_ramp_step() {
        let config = manual_config(60, 5);
        let mut controller = FanController::new();

        assert_eq!(eval(&mut controller, &config, 50.0).target_pct, Some(60));
        controller.reset();

        let step_down = manual_config(0, 5);
        assert_eq!(eval(&mut controller, &step_down, 50.0).target_pct, Some(0));
        let mut outputs = Vec::new();
        for _ in 0..20 {
            outputs.push(eval(&mut controller, &config, 50.0).target_pct.unwrap());
        }
        assert_eq!(
            &outputs[..12],
            &[5, 10, 15, 20, 25, 30, 35, 40, 45, 50, 55, 60]
        );
        assert!(outputs[12..].iter().all(|&out| out == 60));
    }

    #[test]
    fn ramp_smoothing_steps_down_by_at_most_ramp_step() {
        let mut controller = FanController::new();
        let high = manual_config(80, 10);
        let low = manual_config(20, 10);

        assert_eq!(eval(&mut controller, &high, 50.0).target_pct, Some(80));
        let mut outputs = Vec::new();
        for _ in 0..10 {
            outputs.push(eval(&mut controller, &low, 50.0).target_pct.unwrap());
        }
        assert_eq!(outputs, vec![70, 60, 50, 40, 30, 20, 20, 20, 20, 20]);
    }

    #[test]
    fn ramp_smoothing_never_overshoots_the_raw_target() {
        let mut controller = FanController::new();
        let config = manual_config(12, 5);

        assert_eq!(eval(&mut controller, &config, 50.0).target_pct, Some(12));
        controller.reset();
        let zero = manual_config(0, 5);
        assert_eq!(eval(&mut controller, &zero, 50.0).target_pct, Some(0));
        assert_eq!(eval(&mut controller, &config, 50.0).target_pct, Some(5));
        assert_eq!(eval(&mut controller, &config, 50.0).target_pct, Some(10));
        assert_eq!(eval(&mut controller, &config, 50.0).target_pct, Some(12));
    }

    #[test]
    fn ramp_smoothing_disabled_when_step_is_zero() {
        let mut controller = FanController::new();
        let zero = manual_config(0, 0);
        let full = manual_config(100, 0);

        assert_eq!(eval(&mut controller, &zero, 50.0).target_pct, Some(0));
        assert_eq!(eval(&mut controller, &full, 50.0).target_pct, Some(100));
        assert_eq!(eval(&mut controller, &zero, 50.0).target_pct, Some(0));
    }

    #[test]
    fn ramp_smoothing_applies_in_curve_mode() {
        let config = curve_config(vec![point(30.0, 10), point(80.0, 90)], 0.0, 5);
        let mut controller = FanController::new();

        assert_eq!(eval(&mut controller, &config, 30.0).target_pct, Some(10));
        assert_eq!(eval(&mut controller, &config, 80.0).target_pct, Some(15));
        assert_eq!(eval(&mut controller, &config, 80.0).target_pct, Some(20));
        for _ in 0..20 {
            eval(&mut controller, &config, 80.0);
        }
        assert_eq!(eval(&mut controller, &config, 80.0).target_pct, Some(90));
        assert_eq!(eval(&mut controller, &config, 30.0).target_pct, Some(85));
        assert_eq!(eval(&mut controller, &config, 30.0).target_pct, Some(80));
    }

    #[test]
    fn manual_speed_is_clamped_to_100() {
        let mut controller = FanController::new();
        let config = manual_config(150, 0);
        assert_eq!(eval(&mut controller, &config, 50.0).target_pct, Some(100));
    }

    // -----------------------------------------------------------------------
    // Auto mode and state transitions
    // -----------------------------------------------------------------------

    #[test]
    fn auto_mode_returns_no_target_and_not_override() {
        let mut controller = FanController::new();
        let config = ChannelConfig::default_gpu();
        for temp in [30.0, 50.0, 84.9] {
            let output = eval(&mut controller, &config, temp);
            assert_eq!(
                output,
                ControlOutput {
                    target_pct: None,
                    thermal_override: false
                }
            );
        }
    }

    #[test]
    fn reset_clears_ramp_and_hysteresis_state() {
        let mut controller = FanController::new();
        let high = manual_config(80, 5);
        let low = manual_config(0, 5);
        let curve = curve_config(vec![point(40.0, 20), point(60.0, 60)], 2.0, 0);

        assert_eq!(eval(&mut controller, &high, 50.0).target_pct, Some(80));
        controller.reset();
        assert_eq!(eval(&mut controller, &low, 50.0).target_pct, Some(0));

        assert_eq!(eval(&mut controller, &curve, 60.0).target_pct, Some(60));
        assert_eq!(eval(&mut controller, &curve, 59.5).target_pct, Some(60));
        controller.reset();
        assert_eq!(eval(&mut controller, &curve, 59.5).target_pct, Some(59));
    }

    #[test]
    fn switching_modes_resets_irrelevant_state() {
        let mut controller = FanController::new();
        let auto = ChannelConfig::default_gpu();
        let ramp_curve = curve_config(vec![point(40.0, 20), point(60.0, 60)], 2.0, 5);
        let manual = manual_config(60, 5);

        assert_eq!(eval(&mut controller, &ramp_curve, 40.0).target_pct, Some(20));
        assert_eq!(eval(&mut controller, &auto, 45.0).target_pct, None);
        assert_eq!(eval(&mut controller, &ramp_curve, 50.0).target_pct, Some(40));
        assert_eq!(eval(&mut controller, &manual, 50.0).target_pct, Some(45));
        assert_eq!(eval(&mut controller, &ramp_curve, 40.0).target_pct, Some(40));
        assert_eq!(eval(&mut controller, &ramp_curve, 40.5).target_pct, Some(35));
    }

    #[test]
    fn curve_with_empty_curve_fails_safe_to_full_speed() {
        let mut controller = FanController::new();
        let config = curve_config(Vec::new(), 2.0, 5);
        assert_eq!(eval(&mut controller, &config, 40.0).target_pct, Some(100));
    }

    // -----------------------------------------------------------------------
    // Channel roles, floors, and temperature sources
    // -----------------------------------------------------------------------

    #[test]
    fn role_floor_is_enforced_in_manual_and_curve_modes() {
        let mut controller = FanController::new();
        let manual = ChannelConfig {
            role: ChannelRole::AioPump,
            mode: Mode::Manual { speed_pct: 10 },
            min_speed_pct: 0,
            ramp_step_pct: 0,
            ..ChannelConfig::default_gpu()
        };
        assert_eq!(eval(&mut controller, &manual, 40.0).target_pct, Some(40));

        let pump_curve = ChannelConfig {
            role: ChannelRole::AioPump,
            mode: Mode::Curve,
            min_speed_pct: 10,
            ramp_step_pct: 0,
            curve: vec![point(30.0, 0), point(80.0, 100)],
            ..ChannelConfig::default_gpu()
        };
        controller.reset();
        assert_eq!(eval(&mut controller, &pump_curve, 30.0).target_pct, Some(40));
    }

    #[test]
    fn temperature_source_selects_gpu_cpu_or_max() {
        let curve = vec![point(30.0, 0), point(80.0, 100)];

        let gpu = ChannelConfig {
            temp_source: TempSource::Gpu,
            mode: Mode::Curve,
            curve: curve.clone(),
            ramp_step_pct: 0,
            ..ChannelConfig::default_gpu()
        };
        let mut controller = FanController::new();
        let output = controller.evaluate_channel(&gpu, Some(55.0), Some(75.0));
        assert_eq!(output.target_pct, Some(50));

        let cpu = ChannelConfig {
            role: ChannelRole::CpuFan,
            temp_source: TempSource::Cpu,
            mode: Mode::Curve,
            curve: curve.clone(),
            ramp_step_pct: 0,
            ..ChannelConfig::default_gpu()
        };
        let mut controller = FanController::new();
        let output = controller.evaluate_channel(&cpu, Some(55.0), Some(75.0));
        assert_eq!(output.target_pct, Some(90));
        assert_eq!(controller.effective_temp_c(), Some(75.0));

        let max = ChannelConfig {
            temp_source: TempSource::MaxCpuGpu,
            mode: Mode::Curve,
            curve,
            ramp_step_pct: 0,
            ..ChannelConfig::default_gpu()
        };
        let mut controller = FanController::new();
        let output = controller.evaluate_channel(&max, Some(75.0), Some(55.0));
        assert_eq!(output.target_pct, Some(90));
        assert_eq!(controller.effective_temp_c(), Some(75.0));
    }

    #[test]
    fn missing_temperature_in_curve_mode_fails_safe_to_full_speed() {
        let config = curve_config(vec![point(30.0, 10), point(80.0, 20)], 0.0, 5);
        let mut controller = FanController::new();
        let output = controller.evaluate_channel(&config, None, Some(40.0));
        assert_eq!(
            output,
            ControlOutput {
                target_pct: Some(100),
                thermal_override: false
            }
        );

        let nan_config = ChannelConfig {
            temp_source: TempSource::Cpu,
            ..config.clone()
        };
        let mut controller = FanController::new();
        let output = controller.evaluate_channel(&nan_config, Some(40.0), Some(f32::NAN));
        // NaN on the selected CPU sensor triggers the hard override.
        assert_eq!(
            output,
            ControlOutput {
                target_pct: Some(100),
                thermal_override: true
            }
        );
    }

    // -----------------------------------------------------------------------
    // Thermal safety override
    // -----------------------------------------------------------------------

    #[test]
    fn thermal_override_applies_in_auto_mode() {
        let mut controller = FanController::new();
        let auto = ChannelConfig::default_gpu();

        assert_eq!(
            eval(&mut controller, &auto, 84.9),
            ControlOutput {
                target_pct: None,
                thermal_override: false
            }
        );
        assert_eq!(
            eval(&mut controller, &auto, GPU_THERMAL_OVERRIDE_TEMP_C),
            ControlOutput {
                target_pct: Some(100),
                thermal_override: true
            }
        );
        assert_eq!(
            eval(&mut controller, &auto, 99.0),
            ControlOutput {
                target_pct: Some(100),
                thermal_override: true
            }
        );
        assert_eq!(
            eval(&mut controller, &auto, 84.99),
            ControlOutput {
                target_pct: None,
                thermal_override: false
            }
        );
    }

    #[test]
    fn cpu_channel_override_uses_the_90c_cpu_threshold() {
        let mut controller = FanController::new();
        let cpu = ChannelConfig {
            role: ChannelRole::CpuFan,
            temp_source: TempSource::Cpu,
            ..ChannelConfig::default_gpu()
        };
        // GPU hot does not trigger a CPU channel.
        let output = controller.evaluate_channel(&cpu, Some(95.0), Some(80.0));
        assert_eq!(
            output,
            ControlOutput {
                target_pct: None,
                thermal_override: false
            }
        );
        // 94.9 CPU does not trigger; 95.0 does.
        let output = controller.evaluate_channel(&cpu, Some(50.0), Some(94.9));
        assert!(!output.thermal_override);
        let output = controller.evaluate_channel(&cpu, Some(50.0), Some(95.0));
        assert_eq!(
            output,
            ControlOutput {
                target_pct: Some(100),
                thermal_override: true
            }
        );
        assert_eq!(CPU_THERMAL_OVERRIDE_TEMP_C, 95.0);
    }

    #[test]
    fn max_source_triggers_on_either_sensor_threshold() {
        let max = ChannelConfig {
            temp_source: TempSource::MaxCpuGpu,
            ..ChannelConfig::default_gpu()
        };
        let mut controller = FanController::new();
        assert!(
            !controller
                .evaluate_channel(&max, Some(84.9), Some(94.9))
                .thermal_override
        );
        let gpu_hot = controller.evaluate_channel(&max, Some(85.0), Some(50.0));
        assert_eq!(
            gpu_hot,
            ControlOutput {
                target_pct: Some(100),
                thermal_override: true
            }
        );
        controller.reset();
        let cpu_hot = controller.evaluate_channel(&max, Some(50.0), Some(95.0));
        assert_eq!(
            cpu_hot,
            ControlOutput {
                target_pct: Some(100),
                thermal_override: true
            }
        );
    }

    #[test]
    fn thermal_override_applies_in_curve_mode_and_bypasses_ramp() {
        let config = curve_config(vec![point(30.0, 10), point(110.0, 10)], 2.0, 5);
        let mut controller = FanController::new();

        assert_eq!(
            eval(&mut controller, &config, 84.0),
            ControlOutput {
                target_pct: Some(10),
                thermal_override: false
            }
        );
        assert_eq!(
            eval(&mut controller, &config, 85.0),
            ControlOutput {
                target_pct: Some(100),
                thermal_override: true
            }
        );
        assert_eq!(
            eval(&mut controller, &config, 90.0),
            ControlOutput {
                target_pct: Some(100),
                thermal_override: true
            }
        );
    }

    #[test]
    fn thermal_override_applies_in_manual_zero_mode_and_bypasses_ramp() {
        let config = manual_config(0, 5);
        let mut controller = FanController::new();

        assert_eq!(
            eval(&mut controller, &config, 70.0),
            ControlOutput {
                target_pct: Some(0),
                thermal_override: false
            }
        );
        assert_eq!(
            eval(&mut controller, &config, 85.0),
            ControlOutput {
                target_pct: Some(100),
                thermal_override: true
            }
        );
        assert_eq!(
            eval(&mut controller, &config, 70.0),
            ControlOutput {
                target_pct: Some(95),
                thermal_override: false
            }
        );
        assert_eq!(
            eval(&mut controller, &config, 70.0),
            ControlOutput {
                target_pct: Some(90),
                thermal_override: false
            }
        );
    }

    #[test]
    fn thermal_override_updates_hysteresis_state_for_curve_mode() {
        let config = curve_config(vec![point(30.0, 10), point(90.0, 90)], 2.0, 0);
        let mut controller = FanController::new();

        assert_eq!(eval(&mut controller, &config, 70.0).target_pct, Some(63));
        assert_eq!(
            eval(&mut controller, &config, 86.0),
            ControlOutput {
                target_pct: Some(100),
                thermal_override: true
            }
        );
        assert_eq!(
            eval(&mut controller, &config, 84.5),
            ControlOutput {
                target_pct: Some(85),
                thermal_override: false
            }
        );
        assert_eq!(
            eval(&mut controller, &config, 83.9),
            ControlOutput {
                target_pct: Some(82),
                thermal_override: false
            }
        );
    }

    #[test]
    fn thermal_override_takes_priority_regardless_of_ramp_and_curve_in_all_modes() {
        let configs = [
            ChannelConfig::default_gpu(),
            curve_config(vec![point(30.0, 0), point(110.0, 0)], 5.0, 1),
            curve_config(Preset::Quiet.points(), 5.0, 1),
            manual_config(0, 1),
            manual_config(10, 1),
        ];
        for config in &configs {
            let mut controller = FanController::new();
            eval(&mut controller, config, 40.0);
            for temp in [85.0, 85.5, 90.0, 105.0, f32::INFINITY] {
                let output = eval(&mut controller, config, temp);
                assert_eq!(
                    output,
                    ControlOutput {
                        target_pct: Some(100),
                        thermal_override: true
                    },
                    "mode {:?} at {temp}°C",
                    config.mode
                );
            }
        }
    }

    #[test]
    fn temperatures_just_below_override_do_not_trigger_it() {
        let mut controller = FanController::new();
        let config = curve_config(vec![point(30.0, 10), point(90.0, 90)], 2.0, 0);
        let output = eval(&mut controller, &config, 84.99);
        assert!(!output.thermal_override);
        assert_eq!(output.target_pct, Some(83));
    }
}
