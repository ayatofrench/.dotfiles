//! Line-delimited JSON RPC protocol for the daemon's Unix-domain socket.
//!
//! Each message is a single JSON document (no embedded newlines) terminated by
//! `\n`. Requests and responses use serde's default externally tagged
//! representation, for example:
//!
//! * `"GetStatus"`
//! * `{"SetChannelMode":{"channel_id":"gpu","mode":"Auto"}}`
//! * `{"ApplyChannelPreset":{"channel_id":"gpu","preset":"Aggressive"}}`
//! * `{"IdentifyChannel":{"channel_id":"hwmon:nct6686:pwm2","duration_s":3}}`
//! * `"ResetAllAuto"`
//!
//! Responses are `{"Status":{ ... }}`, `"Ok"`, or `{"Error":"..."}`.

use serde::{Deserialize, Serialize};

use crate::model::{
    ChannelConfig, ChannelKind, ChannelRole, FanControlPolicy, Mode, Preset, TempSource,
};

/// One telemetry history sample recorded by the daemon for a channel.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ChannelSample {
    /// Unix timestamp in seconds when the sample was taken.
    pub timestamp_s: u64,
    /// Channel-relevant temperature in degrees Celsius.
    pub temp_c: f32,
    /// Current fan speed in percent.
    pub fan_pct: u8,
    /// Fan speed in RPM when the hardware reports it.
    pub rpm: Option<u32>,
    /// Fan speed commanded by the controller, or `None` in [`Mode::Auto`].
    pub target_pct: Option<u8>,
}

/// Complete snapshot of one fan channel's state and configuration.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ChannelStatus {
    /// Stable channel identifier.
    pub id: String,
    /// Human-readable channel label.
    pub label: String,
    /// Hardware kind of the channel.
    pub kind: ChannelKind,
    /// Semantic role of the channel.
    pub role: ChannelRole,
    /// Temperature source used by the channel.
    pub temp_source: TempSource,
    /// Effective temperature in degrees Celsius for this channel.
    pub effective_temp_c: f32,
    /// Current fan/pump speed in percent.
    pub fan_pct: u8,
    /// Current fan/pump speed in RPM when reported by the hardware.
    pub rpm: Option<u32>,
    /// Fan speed commanded by the controller, or `None` in [`Mode::Auto`].
    pub target_pct: Option<u8>,
    /// Fan control policy currently reported by the driver/hardware.
    pub policy: FanControlPolicy,
    /// Active control mode (mirrors `config.mode`).
    pub mode: Mode,
    /// `true` if the last evaluation triggered the hard thermal override.
    pub thermal_override: bool,
    /// `true` while an identify pulse is driving this channel.
    pub identifying: bool,
    /// Active configuration for this channel.
    pub config: ChannelConfig,
    /// Rolling history of telemetry samples for this channel, oldest first.
    pub history: Vec<ChannelSample>,
}

/// Complete snapshot of the daemon's view of the system and its configuration.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct DaemonStatus {
    /// GPU name as reported by the backend.
    pub gpu_name: String,
    /// Current GPU temperature in degrees Celsius.
    pub gpu_temp_c: f32,
    /// GPU power draw in watts.
    pub gpu_power_w: f32,
    /// GPU performance state (P-state number, e.g. `0` for P0, `8` for P8).
    pub gpu_pstate: u32,
    /// Current CPU package temperature in degrees Celsius, when available.
    pub cpu_temp_c: Option<f32>,
    /// CPU model name, when available.
    pub cpu_name: Option<String>,
    /// Per-channel status snapshots in discovery order.
    pub channels: Vec<ChannelStatus>,
    /// Telemetry/control polling interval in milliseconds.
    pub poll_interval_ms: u64,
}

/// A client request sent to the daemon.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum Request {
    /// Fetch the current [`DaemonStatus`].
    GetStatus,
    /// Validate, persist, and apply a complete channel configuration.
    SetChannelConfig {
        /// Target channel identifier.
        channel_id: String,
        /// Replacement channel configuration.
        config: ChannelConfig,
    },
    /// Change only one channel's control mode, keeping the rest unchanged.
    SetChannelMode {
        /// Target channel identifier.
        channel_id: String,
        /// New control mode.
        mode: Mode,
    },
    /// Set one channel's curve to the preset's points (with its enforced
    /// minimum floor) and switch it to [`Mode::Curve`].
    ApplyChannelPreset {
        /// Target channel identifier.
        channel_id: String,
        /// Preset to apply.
        preset: Preset,
    },
    /// Temporarily drive one channel at the identify speed for `duration_s`
    /// seconds without changing the persisted mode.
    IdentifyChannel {
        /// Target channel identifier.
        channel_id: String,
        /// Requested duration in seconds (clamped to `1..=5`).
        duration_s: u8,
    },
    /// Switch one channel to [`Mode::Auto`], returning control to the
    /// hardware.
    ResetChannelAuto {
        /// Target channel identifier.
        channel_id: String,
    },
    /// Switch every channel to [`Mode::Auto`].
    ResetAllAuto,
}

/// A daemon response to a [`Request`].
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum Response {
    /// Successful reply to [`Request::GetStatus`].
    Status(DaemonStatus),
    /// Successful reply to a mutating request.
    Ok,
    /// The request failed; carries a human-readable error message.
    Error(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::CurvePoint;
    use crate::test_support::TempDir;
    use std::os::unix::net::UnixListener;
    use std::thread;

    fn sample_channel_config() -> ChannelConfig {
        ChannelConfig {
            id: "gpu".to_string(),
            label: "GPU".to_string(),
            role: ChannelRole::GpuFan,
            temp_source: TempSource::Gpu,
            mode: Mode::Curve,
            min_speed_pct: 0,
            curve: vec![
                CurvePoint {
                    temp_c: 30.0,
                    speed_pct: 20,
                },
                CurvePoint {
                    temp_c: 80.0,
                    speed_pct: 100,
                },
            ],
            hysteresis_c: 2.5,
            ramp_step_pct: 6,
        }
    }

    fn sample_status() -> DaemonStatus {
        DaemonStatus {
            gpu_name: "NVIDIA GeForce RTX 2070 SUPER".to_string(),
            gpu_temp_c: 58.5,
            gpu_power_w: 112.25,
            gpu_pstate: 2,
            cpu_temp_c: Some(54.25),
            cpu_name: Some("AMD Ryzen 7 7800X3D".to_string()),
            channels: vec![
                ChannelStatus {
                    id: "gpu".to_string(),
                    label: "GPU".to_string(),
                    kind: ChannelKind::NvidiaGpu,
                    role: ChannelRole::GpuFan,
                    temp_source: TempSource::Gpu,
                    effective_temp_c: 58.5,
                    fan_pct: 44,
                    rpm: None,
                    target_pct: Some(50),
                    policy: FanControlPolicy::Manual,
                    mode: Mode::Curve,
                    thermal_override: false,
                    identifying: false,
                    config: sample_channel_config(),
                    history: vec![ChannelSample {
                        timestamp_s: 1_700_000_000,
                        temp_c: 55.0,
                        fan_pct: 40,
                        rpm: None,
                        target_pct: Some(40),
                    }],
                },
                ChannelStatus {
                    id: "hwmon:nct6686:pwm2".to_string(),
                    label: "AIO Pump (PWM 2)".to_string(),
                    kind: ChannelKind::HwmonPwm {
                        chip: "nct6686".to_string(),
                        pwm_index: 2,
                    },
                    role: ChannelRole::AioPump,
                    temp_source: TempSource::Cpu,
                    effective_temp_c: 54.25,
                    fan_pct: 75,
                    rpm: Some(2605),
                    target_pct: None,
                    policy: FanControlPolicy::Auto,
                    mode: Mode::Auto,
                    thermal_override: false,
                    identifying: false,
                    config: ChannelConfig::default_hwmon(
                        "hwmon:nct6686:pwm2",
                        "AIO Pump (PWM 2)",
                        ChannelRole::AioPump,
                    ),
                    history: Vec::new(),
                },
            ],
            poll_interval_ms: 750,
        }
    }

    #[test]
    fn requests_serialize_to_stable_json_shapes() {
        assert_eq!(
            serde_json::to_string(&Request::GetStatus).unwrap(),
            r#""GetStatus""#
        );
        assert_eq!(
            serde_json::to_string(&Request::ResetAllAuto).unwrap(),
            r#""ResetAllAuto""#
        );
        assert_eq!(
            serde_json::to_string(&Request::ResetChannelAuto {
                channel_id: "gpu".to_string(),
            })
            .unwrap(),
            r#"{"ResetChannelAuto":{"channel_id":"gpu"}}"#
        );
        assert_eq!(
            serde_json::to_string(&Request::SetChannelMode {
                channel_id: "gpu".to_string(),
                mode: Mode::Curve,
            })
            .unwrap(),
            r#"{"SetChannelMode":{"channel_id":"gpu","mode":"Curve"}}"#
        );
        assert_eq!(
            serde_json::to_string(&Request::SetChannelMode {
                channel_id: "gpu".to_string(),
                mode: Mode::Manual { speed_pct: 60 },
            })
            .unwrap(),
            r#"{"SetChannelMode":{"channel_id":"gpu","mode":{"Manual":{"speed_pct":60}}}}"#
        );
        assert_eq!(
            serde_json::to_string(&Request::ApplyChannelPreset {
                channel_id: "gpu".to_string(),
                preset: Preset::Aggressive,
            })
            .unwrap(),
            r#"{"ApplyChannelPreset":{"channel_id":"gpu","preset":"Aggressive"}}"#
        );
        assert_eq!(
            serde_json::to_string(&Request::IdentifyChannel {
                channel_id: "gpu".to_string(),
                duration_s: 3,
            })
            .unwrap(),
            r#"{"IdentifyChannel":{"channel_id":"gpu","duration_s":3}}"#
        );
        let set_config = serde_json::to_string(&Request::SetChannelConfig {
            channel_id: "gpu".to_string(),
            config: sample_channel_config(),
        })
        .unwrap();
        assert!(set_config.starts_with(r#"{"SetChannelConfig":{"channel_id":"gpu","config":{"#));
    }

    #[test]
    fn responses_serialize_to_stable_json_shapes() {
        assert_eq!(serde_json::to_string(&Response::Ok).unwrap(), r#""Ok""#);
        assert_eq!(
            serde_json::to_string(&Response::Error("boom".to_string())).unwrap(),
            r#"{"Error":"boom"}"#
        );
        let status = serde_json::to_string(&Response::Status(sample_status())).unwrap();
        assert!(status.starts_with(r#"{"Status":{"gpu_name":"NVIDIA GeForce RTX 2070 SUPER""#));
        assert!(status.contains(r#""gpu_power_w":112.25"#));
        assert!(status.contains(r#""cpu_name":"AMD Ryzen 7 7800X3D""#));
        assert!(status.contains(r#""rpm":2605"#));
        assert!(status.contains(r#""policy":"Manual""#));
        assert!(status.contains(r#""mode":"Curve""#));
    }

    #[test]
    fn every_request_round_trips_through_json() {
        let requests = vec![
            Request::GetStatus,
            Request::SetChannelConfig {
                channel_id: "gpu".to_string(),
                config: sample_channel_config(),
            },
            Request::SetChannelConfig {
                channel_id: "hwmon:nct6686:pwm2".to_string(),
                config: ChannelConfig::default_hwmon(
                    "hwmon:nct6686:pwm2",
                    "AIO Pump (PWM 2)",
                    ChannelRole::AioPump,
                ),
            },
            Request::SetChannelMode {
                channel_id: "gpu".to_string(),
                mode: Mode::Auto,
            },
            Request::SetChannelMode {
                channel_id: "gpu".to_string(),
                mode: Mode::Curve,
            },
            Request::SetChannelMode {
                channel_id: "gpu".to_string(),
                mode: Mode::Manual { speed_pct: 75 },
            },
            Request::ApplyChannelPreset {
                channel_id: "gpu".to_string(),
                preset: Preset::ZeroRpm,
            },
            Request::ApplyChannelPreset {
                channel_id: "gpu".to_string(),
                preset: Preset::Quiet,
            },
            Request::ApplyChannelPreset {
                channel_id: "gpu".to_string(),
                preset: Preset::Balanced,
            },
            Request::ApplyChannelPreset {
                channel_id: "gpu".to_string(),
                preset: Preset::Aggressive,
            },
            Request::ApplyChannelPreset {
                channel_id: "gpu".to_string(),
                preset: Preset::PumpQuiet,
            },
            Request::IdentifyChannel {
                channel_id: "gpu".to_string(),
                duration_s: 2,
            },
            Request::ResetChannelAuto {
                channel_id: "gpu".to_string(),
            },
            Request::ResetAllAuto,
        ];
        for request in requests {
            let json = serde_json::to_string(&request).expect("encode request");
            assert!(
                !json.contains('\n'),
                "line-delimited JSON must stay on one line"
            );
            let decoded: Request = serde_json::from_str(&json).expect("decode request");
            assert_eq!(decoded, request);
        }
    }

    #[test]
    fn every_response_round_trips_through_json() {
        let responses = vec![
            Response::Status(sample_status()),
            Response::Ok,
            Response::Error("something went wrong".to_string()),
        ];
        for response in responses {
            let json = serde_json::to_string(&response).expect("encode response");
            assert!(
                !json.contains('\n'),
                "line-delimited JSON must stay on one line"
            );
            let decoded: Response = serde_json::from_str(&json).expect("decode response");
            assert_eq!(decoded, response);
        }
    }

    #[test]
    fn status_round_trip_preserves_optional_and_empty_fields() {
        let mut status = sample_status();
        status.cpu_temp_c = None;
        status.cpu_name = None;
        status.channels[0].target_pct = None;
        status.channels[0].mode = Mode::Auto;
        status.channels[0].policy = FanControlPolicy::Unknown(7);
        status.channels[0].thermal_override = true;
        status.channels[0].identifying = true;
        status.channels[0].history = Vec::new();

        let json = serde_json::to_string(&status).expect("encode status");
        assert!(json.contains(r#""cpu_temp_c":null"#));
        assert!(json.contains(r#""cpu_name":null"#));
        assert!(json.contains(r#""target_pct":null"#));
        assert!(json.contains(r#""history":[]"#));
        assert!(json.contains(r#""policy":{"Unknown":7}"#));
        assert!(json.contains(r#""kind":{"HwmonPwm":{"chip":"nct6686","pwm_index":2}}"#));
        let decoded: DaemonStatus = serde_json::from_str(&json).expect("decode status");
        assert_eq!(decoded, status);
    }

    #[test]
    fn invalid_request_json_is_rejected() {
        assert!(serde_json::from_str::<Request>(r#""NotARequest""#).is_err());
        assert!(serde_json::from_str::<Request>(r#"{"SetMode":"Bogus"}"#).is_err());
        assert!(serde_json::from_str::<Request>("{").is_err());
        assert!(serde_json::from_str::<Response>(r#""Nope""#).is_err());
    }

    #[test]
    fn unknown_fields_in_status_are_ignored_for_forward_compatibility() {
        let status = sample_status();
        let mut value = serde_json::to_value(&status).unwrap();
        value
            .as_object_mut()
            .unwrap()
            .insert("future_field".to_string(), serde_json::json!(123));
        let decoded: DaemonStatus = serde_json::from_value(value).unwrap();
        assert_eq!(decoded, status);
    }

    #[test]
    fn sample_round_trips() {
        let sample = ChannelSample {
            timestamp_s: 1_700_000_123,
            temp_c: 61.25,
            fan_pct: 52,
            rpm: Some(1820),
            target_pct: None,
        };
        let json = serde_json::to_string(&sample).unwrap();
        let decoded: ChannelSample = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, sample);
    }

    /// End-to-end check of the JSON line framing using the real client helper
    /// against a minimal one-shot Unix-socket server.
    #[test]
    fn client_and_minimal_server_exchange_one_json_line() {
        let dir = TempDir::new("fctl");
        let socket_path = dir.join("d.sock");
        let listener = UnixListener::bind(&socket_path).expect("bind test socket");
        let status = sample_status();
        let expected_status = status.clone();

        let server = thread::spawn(move || {
            use std::io::{BufRead, BufReader, Write};
            let (stream, _) = listener.accept().expect("accept");
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).expect("read request line");
            let request: Request = serde_json::from_str(line.trim()).expect("parse request");
            assert_eq!(request, Request::GetStatus);
            let mut stream = stream;
            let mut reply = serde_json::to_string(&Response::Status(status)).unwrap();
            reply.push('\n');
            stream.write_all(reply.as_bytes()).unwrap();
            stream.flush().unwrap();
        });

        let response = crate::send_request(&socket_path, &Request::GetStatus).expect("rpc");
        server.join().expect("server thread");
        assert_eq!(response, Response::Status(expected_status));

        let encoded = serde_json::to_string(&Response::Status(sample_status())).unwrap();
        assert!(!encoded.contains('\n'));
    }
}
