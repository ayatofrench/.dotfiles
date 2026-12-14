//! TOML configuration persistence: loading, validation, atomic saves, and
//! backwards-compatible migration of v1 single-channel configs.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Deserialize;

use crate::model::{
    ChannelConfig, ChannelRole, CurvePoint, FanConfig, Mode, Preset, TempSource,
};
use crate::{
    DEFAULT_HYSTERESIS_C, DEFAULT_POLL_INTERVAL_MS, DEFAULT_RAMP_STEP_PCT, GPU_CHANNEL_ID,
};

/// Errors produced while loading or saving [`FanConfig`].
#[derive(Debug)]
pub enum ConfigError {
    /// Reading, creating, writing, syncing, or renaming a file failed.
    Io {
        /// Path involved in the failed operation.
        path: PathBuf,
        /// Underlying OS error.
        source: io::Error,
    },
    /// The file contents were not valid TOML for [`FanConfig`].
    Parse {
        /// Path of the unparsable file.
        path: PathBuf,
        /// Underlying TOML deserialization error.
        source: toml::de::Error,
    },
    /// The configuration could not be serialized to TOML.
    Serialize(toml::ser::Error),
    /// The configuration failed [`FanConfig::validate`].
    Invalid(String),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::Io { path, source } => {
                write!(f, "I/O error on {}: {source}", path.display())
            }
            ConfigError::Parse { path, source } => {
                write!(f, "failed to parse {}: {source}", path.display())
            }
            ConfigError::Serialize(source) => {
                write!(f, "failed to serialize configuration: {source}")
            }
            ConfigError::Invalid(message) => {
                write!(f, "invalid configuration: {message}")
            }
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ConfigError::Io { source, .. } => Some(source),
            ConfigError::Parse { source, .. } => Some(source),
            ConfigError::Serialize(source) => Some(source),
            ConfigError::Invalid(_) => None,
        }
    }
}

impl ConfigError {
    /// Returns `true` if the error was caused by a missing file.
    pub fn is_not_found(&self) -> bool {
        matches!(
            self,
            ConfigError::Io { source, .. } if source.kind() == io::ErrorKind::NotFound
        )
    }
}

/// Legacy v1 single-channel configuration format, migrated on load into a
/// v2 [`FanConfig`] with one `"gpu"` channel.
#[derive(Deserialize)]
#[serde(default)]
struct LegacyV1Config {
    mode: Mode,
    curve: Vec<CurvePoint>,
    hysteresis_c: f32,
    ramp_step_pct: u8,
    poll_interval_ms: u64,
}

impl Default for LegacyV1Config {
    fn default() -> Self {
        Self {
            mode: Mode::Auto,
            curve: Preset::ZeroRpm.points(),
            hysteresis_c: DEFAULT_HYSTERESIS_C,
            ramp_step_pct: DEFAULT_RAMP_STEP_PCT,
            poll_interval_ms: DEFAULT_POLL_INTERVAL_MS,
        }
    }
}

impl LegacyV1Config {
    fn into_v2(self) -> FanConfig {
        FanConfig {
            poll_interval_ms: self.poll_interval_ms,
            channels: vec![ChannelConfig {
                id: GPU_CHANNEL_ID.to_string(),
                label: "GPU".to_string(),
                role: ChannelRole::GpuFan,
                temp_source: TempSource::Gpu,
                mode: self.mode,
                min_speed_pct: 0,
                curve: self.curve,
                hysteresis_c: self.hysteresis_c,
                ramp_step_pct: self.ramp_step_pct,
            }],
        }
    }
}

/// Parses TOML text as either a v2 config or a legacy v1 config.
///
/// A file without a `channels` key that contains any v1 field (`mode`,
/// `curve`, `hysteresis_c`, `ramp_step_pct`) — or that is empty — is treated
/// as v1 and migrated into a v2 config with a single `"gpu"` channel that
/// preserves the saved mode, curve, hysteresis, ramp step, and poll interval.
fn parse_config_str(raw: &str) -> Result<FanConfig, toml::de::Error> {
    if raw.trim().is_empty() {
        let legacy: LegacyV1Config = toml::from_str(raw)?;
        return Ok(legacy.into_v2());
    }

    let value: toml::Value = toml::from_str(raw)?;
    let table = value.as_table();
    let has_channels = table.is_some_and(|table| table.contains_key("channels"));
    let has_v1_field = table.is_some_and(|table| {
        ["mode", "curve", "hysteresis_c", "ramp_step_pct"]
            .iter()
            .any(|key| table.contains_key(*key))
    });

    if !has_channels && has_v1_field {
        let legacy: LegacyV1Config = toml::from_str(raw)?;
        Ok(legacy.into_v2())
    } else {
        toml::from_str::<FanConfig>(raw)
    }
}

/// Loads a [`FanConfig`] from a TOML file.
///
/// Legacy v1 single-channel files are migrated transparently to v2 with one
/// `"gpu"` channel preserving the saved mode, curve, hysteresis, ramp step,
/// and poll interval. Missing fields fall back to defaults, and the parsed
/// configuration is coerced with [`FanConfig::normalized`] before being
/// validated.
///
/// # Errors
///
/// Returns [`ConfigError`] if the file cannot be read, is not valid TOML for a
/// [`FanConfig`], or fails validation after normalization.
pub fn load_config(path: &Path) -> Result<FanConfig, ConfigError> {
    let raw = fs::read_to_string(path).map_err(|source| ConfigError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let parsed = parse_config_str(&raw).map_err(|source| ConfigError::Parse {
        path: path.to_path_buf(),
        source,
    })?;
    let normalized = parsed.normalized();
    normalized.validate().map_err(ConfigError::Invalid)?;
    Ok(normalized)
}

/// Loads a [`FanConfig`] from `path`, returning the normalized default
/// configuration when the file does not exist.
///
/// Other errors (unreadable file, malformed TOML) are propagated.
pub fn load_config_or_default(path: &Path) -> Result<FanConfig, ConfigError> {
    match load_config(path) {
        Ok(config) => Ok(config),
        Err(error) if error.is_not_found() => Ok(FanConfig::default().normalized()),
        Err(error) => Err(error),
    }
}

/// Atomically persists `config` to `path` as TOML.
///
/// The configuration is normalized before writing. The write sequence is:
///
/// 1. create missing parent directories;
/// 2. write the serialized TOML to a uniquely named sibling temp file;
/// 3. `sync_all()` the temp file so its contents reach stable storage;
/// 4. `rename()` the temp file over `path` (atomic on POSIX filesystems);
/// 5. best-effort `sync_all()` on the parent directory so the rename itself is
///    durable.
///
/// On failure the temp file is removed and the previous contents of `path`
/// (if any) are left untouched.
pub fn save_config_atomic(path: &Path, config: &FanConfig) -> Result<(), ConfigError> {
    let normalized = config.clone().normalized();
    normalized.validate().map_err(ConfigError::Invalid)?;
    let serialized = toml::to_string_pretty(&normalized).map_err(ConfigError::Serialize)?;

    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|source| ConfigError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }

    let temp_path = temp_sibling_path(path);
    let write_result = (|| -> io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)?;
        file.write_all(serialized.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp_path, path)?;
        Ok(())
    })();

    if let Err(source) = write_result {
        let _ = fs::remove_file(&temp_path);
        return Err(ConfigError::Io {
            path: path.to_path_buf(),
            source,
        });
    }

    // Best-effort directory fsync so the rename survives a power loss.
    if let Some(parent) = path.parent() {
        let dir = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        if let Ok(dir_handle) = File::open(dir) {
            let _ = dir_handle.sync_all();
        }
    }

    Ok(())
}

/// Builds a unique temp-file path next to `path` so the final `rename` stays
/// on the same filesystem (and is therefore atomic).
fn temp_sibling_path(path: &Path) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "config.toml".to_string());
    let temp_name = format!(".{file_name}.tmp-{}-{nanos}-{sequence}", std::process::id());
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(temp_name),
        _ => PathBuf::from(temp_name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ChannelRole;
    use crate::test_support::TempDir;

    fn custom_channel() -> ChannelConfig {
        ChannelConfig {
            id: "gpu".to_string(),
            label: "GPU".to_string(),
            role: ChannelRole::GpuFan,
            temp_source: TempSource::Gpu,
            mode: Mode::Manual { speed_pct: 62 },
            min_speed_pct: 10,
            curve: vec![
                CurvePoint {
                    temp_c: 35.0,
                    speed_pct: 15,
                },
                CurvePoint {
                    temp_c: 50.0,
                    speed_pct: 40,
                },
                CurvePoint {
                    temp_c: 70.0,
                    speed_pct: 85,
                },
                CurvePoint {
                    temp_c: 84.0,
                    speed_pct: 100,
                },
            ],
            hysteresis_c: 3.5,
            ramp_step_pct: 8,
        }
    }

    fn custom_config() -> FanConfig {
        let cpu = ChannelConfig {
            id: "hwmon:nct6686:pwm1".to_string(),
            label: "CPU Radiator (PWM 1)".to_string(),
            role: ChannelRole::CpuFan,
            temp_source: TempSource::Cpu,
            mode: Mode::Curve,
            min_speed_pct: 20,
            curve: Preset::Quiet.points_with_floor(20),
            hysteresis_c: 2.0,
            ramp_step_pct: 5,
        };
        let pump = ChannelConfig {
            id: "hwmon:nct6686:pwm2".to_string(),
            label: "AIO Pump (PWM 2)".to_string(),
            role: ChannelRole::AioPump,
            temp_source: TempSource::Cpu,
            mode: Mode::Curve,
            min_speed_pct: 50,
            curve: Preset::PumpQuiet.points(),
            hysteresis_c: 2.0,
            ramp_step_pct: 5,
        };
        FanConfig {
            poll_interval_ms: 500,
            channels: vec![custom_channel(), cpu, pump],
        }
    }

    #[test]
    fn toml_round_trip_preserves_every_field() {
        let config = custom_config();
        let text = toml::to_string_pretty(&config).expect("serialize");
        let parsed: FanConfig = toml::from_str(&text).expect("parse");
        assert_eq!(parsed, config);
        assert_eq!(parsed.clone().normalized(), config);
        assert!(config.validate().is_ok());
    }

    #[test]
    fn toml_round_trip_covers_auto_curve_and_pump_modes() {
        let auto = FanConfig {
            poll_interval_ms: 1000,
            channels: vec![ChannelConfig {
                mode: Mode::Auto,
                curve: Preset::Balanced.points(),
                ..ChannelConfig::default_gpu()
            }],
        };
        let text = toml::to_string_pretty(&auto).expect("serialize");
        let parsed: FanConfig = toml::from_str(&text).expect("parse");
        assert_eq!(parsed, auto);

        let curve = FanConfig {
            channels: vec![ChannelConfig {
                mode: Mode::Curve,
                curve: Preset::Aggressive.points(),
                ..ChannelConfig::default_gpu()
            }],
            ..FanConfig::default()
        };
        let text = toml::to_string_pretty(&curve).expect("serialize");
        let parsed: FanConfig = toml::from_str(&text).expect("parse");
        assert_eq!(parsed, curve);
    }

    #[test]
    fn toml_deserialization_fills_missing_fields_from_defaults() {
        let parsed: FanConfig = toml::from_str("").expect("parse empty v2");
        assert_eq!(parsed, FanConfig::default());

        let parsed_partial: FanConfig =
            toml::from_str("poll_interval_ms = 500\n").expect("parse partial v2");
        assert_eq!(parsed_partial.poll_interval_ms, 500);
        assert_eq!(parsed_partial.channels, vec![ChannelConfig::default_gpu()]);

        let parsed_channel = toml::from_str::<FanConfig>(
            r#"
            [[channels]]
            id = "gpu"
            mode = "Curve"
            hysteresis_c = 4.0
            "#,
        )
        .expect("parse partial channel")
        .normalized();
        let channel = parsed_channel.channel("gpu").unwrap();
        assert_eq!(channel.mode, Mode::Curve);
        assert_eq!(channel.hysteresis_c, 4.0);
        assert_eq!(channel.curve, Preset::ZeroRpm.points());
        assert_eq!(channel.ramp_step_pct, 5);
        assert_eq!(channel.role, ChannelRole::CaseFan);
        assert_eq!(channel.label, "gpu");
        assert_eq!(parsed_channel.clone().normalized(), parsed_channel);
    }

    #[test]
    fn legacy_v1_config_is_migrated_preserving_mode_curve_hysteresis_ramp_and_interval() {
        let dir = TempDir::new("fctl");
        let path = dir.join("config.toml");
        fs::write(
            &path,
            r#"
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
"#,
        )
        .expect("write v1 config");

        let loaded = load_config(&path).expect("load v1 config");
        assert_eq!(loaded.poll_interval_ms, 600);
        assert_eq!(loaded.channels.len(), 1);
        let gpu = &loaded.channels[0];
        assert_eq!(gpu.id, "gpu");
        assert_eq!(gpu.label, "GPU");
        assert_eq!(gpu.role, ChannelRole::GpuFan);
        assert_eq!(gpu.temp_source, TempSource::Gpu);
        assert_eq!(gpu.mode, Mode::Curve);
        assert_eq!(gpu.min_speed_pct, 0);
        assert_eq!(
            gpu.curve,
            vec![
                CurvePoint {
                    temp_c: 30.0,
                    speed_pct: 30
                },
                CurvePoint {
                    temp_c: 70.0,
                    speed_pct: 100
                }
            ]
        );
        assert_eq!(gpu.hysteresis_c, 3.0);
        assert_eq!(gpu.ramp_step_pct, 10);
        assert!(loaded.validate().is_ok());
    }

    #[test]
    fn legacy_v1_manual_mode_and_partial_fields_are_migrated() {
        let dir = TempDir::new("fctl");
        let path = dir.join("config.toml");
        fs::write(&path, "mode = { Manual = { speed_pct = 62 } }\n").expect("write v1");

        let loaded = load_config(&path).expect("load v1");
        let gpu = loaded.channel("gpu").expect("gpu channel");
        assert_eq!(gpu.mode, Mode::Manual { speed_pct: 62 });
        assert_eq!(gpu.curve, Preset::ZeroRpm.points());
        assert_eq!(gpu.hysteresis_c, 2.0);
        assert_eq!(gpu.ramp_step_pct, 5);
        assert_eq!(loaded.poll_interval_ms, 1000);
    }

    #[test]
    fn empty_config_file_migrates_to_default_v2_config() {
        let dir = TempDir::new("fctl");
        let path = dir.join("config.toml");
        fs::write(&path, "   \n").expect("write empty");

        let loaded = load_config(&path).expect("load empty");
        assert_eq!(loaded, FanConfig::default());
    }

    #[test]
    fn v2_config_with_channels_key_is_not_treated_as_v1_even_with_stray_fields() {
        let dir = TempDir::new("fctl");
        let path = dir.join("config.toml");
        fs::write(
            &path,
            r#"
poll_interval_ms = 750

[[channels]]
id = "gpu"
label = "GPU"
role = "GpuFan"
temp_source = "Gpu"
mode = "Curve"
min_speed_pct = 0
hysteresis_c = 2.0
ramp_step_pct = 5

[[channels.curve]]
temp_c = 40.0
speed_pct = 20

[[channels.curve]]
temp_c = 80.0
speed_pct = 100
"#,
        )
        .expect("write v2");

        let loaded = load_config(&path).expect("load v2");
        assert_eq!(loaded.poll_interval_ms, 750);
        assert_eq!(loaded.channels.len(), 1);
        assert_eq!(loaded.channel("gpu").unwrap().mode, Mode::Curve);
        assert_eq!(
            loaded.channel("gpu").unwrap().curve,
            vec![
                CurvePoint {
                    temp_c: 40.0,
                    speed_pct: 20
                },
                CurvePoint {
                    temp_c: 80.0,
                    speed_pct: 100
                }
            ]
        );
    }

    #[test]
    fn save_and_load_round_trip_creates_missing_parent_directories() {
        let dir = TempDir::new("fctl");
        let path = dir.join("nested/deeper/config.toml");
        assert!(!path.exists());

        let config = custom_config();
        save_config_atomic(&path, &config).expect("save");
        assert!(path.exists());

        let loaded = load_config(&path).expect("load");
        assert_eq!(loaded, config);

        let parent = path.parent().unwrap();
        let entries: Vec<_> = fs::read_dir(parent)
            .expect("read dir")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        assert_eq!(entries, vec![std::ffi::OsString::from("config.toml")]);
    }

    #[test]
    fn save_normalizes_before_writing() {
        let dir = TempDir::new("fctl");
        let path = dir.join("config.toml");
        let messy = FanConfig {
            poll_interval_ms: 10,
            channels: vec![ChannelConfig {
                id: "gpu".to_string(),
                label: "".to_string(),
                role: ChannelRole::GpuFan,
                temp_source: TempSource::Gpu,
                mode: Mode::Manual { speed_pct: 250 },
                min_speed_pct: 0,
                curve: vec![
                    CurvePoint {
                        temp_c: 150.0,
                        speed_pct: 200,
                    },
                    CurvePoint {
                        temp_c: 50.0,
                        speed_pct: 40,
                    },
                    CurvePoint {
                        temp_c: -10.0,
                        speed_pct: 10,
                    },
                    CurvePoint {
                        temp_c: f32::NAN,
                        speed_pct: 30,
                    },
                ],
                hysteresis_c: 40.0,
                ramp_step_pct: 5,
            }],
        };
        save_config_atomic(&path, &messy).expect("save");

        let loaded = load_config(&path).expect("load");
        let expected = messy.clone().normalized();
        assert_eq!(loaded, expected);
        assert_eq!(loaded.channel("gpu").unwrap().mode, Mode::Manual { speed_pct: 100 });
        assert_eq!(loaded.channel("gpu").unwrap().hysteresis_c, 15.0);
        assert_eq!(loaded.poll_interval_ms, 200);
        assert_eq!(
            loaded.channel("gpu").unwrap().curve,
            vec![
                CurvePoint {
                    temp_c: 0.0,
                    speed_pct: 10
                },
                CurvePoint {
                    temp_c: 50.0,
                    speed_pct: 40
                },
                CurvePoint {
                    temp_c: 110.0,
                    speed_pct: 100
                },
            ]
        );
    }

    #[test]
    fn save_overwrites_existing_file_atomically() {
        let dir = TempDir::new("fctl");
        let path = dir.join("config.toml");

        let first = FanConfig::default();
        save_config_atomic(&path, &first).expect("first save");
        assert_eq!(load_config(&path).expect("first load"), first);

        let second = custom_config();
        save_config_atomic(&path, &second).expect("second save");
        assert_eq!(load_config(&path).expect("second load"), second);

        let third = FanConfig {
            channels: vec![ChannelConfig {
                mode: Mode::Curve,
                curve: Preset::Quiet.points(),
                ..ChannelConfig::default_gpu()
            }],
            ..FanConfig::default()
        };
        save_config_atomic(&path, &third).expect("third save");
        assert_eq!(load_config(&path).expect("third load"), third);
        assert_eq!(fs::read_dir(dir.path()).expect("read dir").count(), 1);
    }

    #[test]
    fn temp_sibling_path_is_a_hidden_unique_sibling() {
        let dir = TempDir::new("fctl");
        let target = dir.join("config.toml");
        let first = temp_sibling_path(&target);
        let second = temp_sibling_path(&target);

        assert_ne!(first, second, "temp names must be unique");
        assert_eq!(first.parent(), target.parent());
        let name = first.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with(".config.toml.tmp-"), "unexpected name: {name}");

        let bare = temp_sibling_path(Path::new("config.toml"));
        assert_eq!(bare.parent(), Some(Path::new("")));
        assert!(
            bare.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(".config.toml.tmp-")
        );
    }

    #[test]
    fn load_missing_file_reports_not_found() {
        let dir = TempDir::new("fctl");
        let path = dir.join("does-not-exist.toml");
        let error = load_config(&path).expect_err("missing file must error");
        assert!(error.is_not_found(), "unexpected error: {error}");
        assert!(matches!(error, ConfigError::Io { .. }));
        assert!(error.to_string().contains("does-not-exist.toml"));
        assert!(std::error::Error::source(&error).is_some());
    }

    #[test]
    fn load_or_default_returns_default_when_missing() {
        let dir = TempDir::new("fctl");
        let path = dir.join("missing/config.toml");
        let loaded = load_config_or_default(&path).expect("default fallback");
        assert_eq!(loaded, FanConfig::default().normalized());
        assert_eq!(loaded, FanConfig::default());
    }

    #[test]
    fn load_or_default_returns_saved_config_when_present() {
        let dir = TempDir::new("fctl");
        let path = dir.join("config.toml");
        let config = custom_config();
        save_config_atomic(&path, &config).expect("save");
        assert_eq!(load_config_or_default(&path).expect("load"), config);
    }

    #[test]
    fn load_or_default_propagates_malformed_toml() {
        let dir = TempDir::new("fctl");
        let path = dir.join("config.toml");
        fs::write(&path, "this is = not = valid [toml").expect("write garbage");

        let error = load_config_or_default(&path).expect_err("garbage must error");
        assert!(matches!(error, ConfigError::Parse { .. }));
        assert!(error.to_string().contains("config.toml"));
        assert!(std::error::Error::source(&error).is_some());
        assert!(!error.is_not_found());
    }

    #[test]
    fn load_normalizes_valid_v1_toml_with_out_of_range_values() {
        let dir = TempDir::new("fctl");
        let path = dir.join("config.toml");
        fs::write(
            &path,
            r#"
mode = { Manual = { speed_pct = 150 } }
hysteresis_c = 50.0
poll_interval_ms = 5

[[curve]]
temp_c = 70.0
speed_pct = 80

[[curve]]
temp_c = 40.0
speed_pct = 20
"#,
        )
        .expect("write config");

        let loaded = load_config(&path).expect("load");
        let gpu = loaded.channel("gpu").unwrap();
        assert_eq!(gpu.mode, Mode::Manual { speed_pct: 100 });
        assert_eq!(gpu.hysteresis_c, 15.0);
        assert_eq!(loaded.poll_interval_ms, 200);
        assert!(loaded.validate().is_ok());
        assert_eq!(
            gpu.curve,
            vec![
                CurvePoint {
                    temp_c: 40.0,
                    speed_pct: 20
                },
                CurvePoint {
                    temp_c: 70.0,
                    speed_pct: 80
                },
            ]
        );
    }

    #[test]
    fn config_error_display_and_source_are_useful() {
        let parse_source = toml::from_str::<FanConfig>("not valid [toml").expect_err("parse error");
        let parse_error = ConfigError::Parse {
            path: PathBuf::from("/tmp/example.toml"),
            source: parse_source,
        };
        assert!(parse_error.to_string().contains("parse"));
        assert!(parse_error.to_string().contains("/tmp/example.toml"));
        assert!(std::error::Error::source(&parse_error).is_some());

        let invalid = ConfigError::Invalid("bad".to_string());
        assert!(invalid.to_string().contains("bad"));
        assert!(std::error::Error::source(&invalid).is_none());
        assert!(!invalid.is_not_found());
    }
}
