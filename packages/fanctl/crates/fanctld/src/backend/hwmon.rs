//! Linux `hwmon` sysfs backend for CPU package temperature and motherboard PWM
//! channels.
//!
//! Discovery is deliberately conservative: only well-known Super-I/O chips
//! (`nct6686`, `nct6687`, `nct6775`, `nct679*`, `it87*`) are considered, a PWM
//! channel must be writable, and channels with no spinning fan and no active
//! automatic control are filtered out unless they were previously saved in the
//! configuration.
//!
//! Fail-safe behavior: every channel switched into manual mode is tracked and
//! restored to automatic (`pwmN_enable = 2`) both on explicit shutdown and in
//! [`Drop`].

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use fanctl_core::FanControlPolicy;

use super::BackendError;

/// Default sysfs root containing `hwmon*` directories.
pub const HWMON_SYSFS_ROOT: &str = "/sys/class/hwmon";

/// Path of the kernel CPU information file used for the CPU model name.
const PROC_CPUINFO_PATH: &str = "/proc/cpuinfo";

/// One telemetry reading from an `hwmon` PWM channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HwmonReading {
    /// Current fan/pump speed in percent (`0..=100`).
    pub fan_pct: u8,
    /// Current tachometer reading in RPM, when a `fanN_input` file exists.
    pub rpm: Option<u32>,
    /// Current `pwmN_enable` policy.
    pub policy: FanControlPolicy,
}

/// A discovered writable `hwmon` PWM channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HwmonChannel {
    /// Stable channel identifier (`hwmon:{chip}:pwm{N}`).
    pub id: String,
    /// `hwmon` chip name (for example `"nct6686"`).
    pub chip: String,
    /// PWM index (`N` in `pwm{N}`).
    pub pwm_index: u8,
    pwm_path: PathBuf,
    enable_path: PathBuf,
    fan_input_path: Option<PathBuf>,
}

/// `hwmon` sysfs backend for CPU temperature and motherboard PWM fans/pumps.
#[derive(Debug, Default)]
pub struct HwmonBackend {
    cpu_temp_path: Option<PathBuf>,
    cpu_name: Option<String>,
    channels: Vec<HwmonChannel>,
    modified_channels: HashSet<String>,
}

impl HwmonBackend {
    /// Discovers channels under the standard `/sys/class/hwmon` sysfs root.
    pub fn new(saved_channel_ids: &HashSet<String>) -> Self {
        Self::discover(HWMON_SYSFS_ROOT, saved_channel_ids)
    }

    /// Discovers CPU temperature sensor and PWM channels under `sysfs_root`.
    ///
    /// `saved_channel_ids` contains channel IDs present in the persisted
    /// configuration; matching channels are always included even when their
    /// fan is currently stopped and automatic control is off.
    pub fn discover(
        sysfs_root: impl AsRef<Path>,
        saved_channel_ids: &HashSet<String>,
    ) -> Self {
        let root = sysfs_root.as_ref();
        let mut k10temp_path: Option<PathBuf> = None;
        let mut coretemp_path: Option<PathBuf> = None;
        let mut channels: Vec<HwmonChannel> = Vec::new();

        let mut entries: Vec<PathBuf> = match fs::read_dir(root) {
            Ok(read_dir) => read_dir
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .collect(),
            Err(_) => Vec::new(),
        };
        entries.sort();

        for dir in entries {
            let Ok(raw_name) = fs::read_to_string(dir.join("name")) else {
                continue;
            };
            let chip = raw_name.trim();
            match chip {
                "k10temp" => {
                    if k10temp_path.is_none() {
                        let candidate = dir.join("temp1_input");
                        if candidate.exists() {
                            k10temp_path = Some(candidate);
                        }
                    }
                }
                "coretemp" => {
                    if coretemp_path.is_none() {
                        coretemp_path = find_coretemp_package_sensor(&dir);
                    }
                }
                _ => {}
            }
            if is_pwm_chip(chip) {
                discover_pwm_channels(&dir, chip, saved_channel_ids, &mut channels);
            }
        }

        channels.sort_by(|a, b| {
            a.chip
                .cmp(&b.chip)
                .then_with(|| a.pwm_index.cmp(&b.pwm_index))
        });

        Self {
            cpu_temp_path: k10temp_path.or(coretemp_path),
            cpu_name: read_cpu_name(),
            channels,
            modified_channels: HashSet::new(),
        }
    }

    /// Overrides the reported CPU model name (useful for tests).
    pub fn set_cpu_name(&mut self, cpu_name: Option<String>) {
        self.cpu_name = cpu_name;
    }

    /// CPU model name, when available from `/proc/cpuinfo`.
    pub fn cpu_name(&self) -> Option<String> {
        self.cpu_name.clone()
    }

    /// Returns the discovered channels in deterministic order (by chip name,
    /// then PWM index).
    pub fn channels(&self) -> &[HwmonChannel] {
        &self.channels
    }

    /// Reads CPU package temperature in degrees Celsius, if a supported sensor
    /// was discovered.
    pub fn read_cpu_temp(&self) -> Option<f32> {
        let path = self.cpu_temp_path.as_ref()?;
        let raw = read_trimmed(path).ok()?;
        let millidegrees: f32 = raw.parse().ok()?;
        millidegrees.is_finite().then(|| millidegrees / 1000.0)
    }

    /// Reads the current PWM percentage, RPM, and enable policy of `id`.
    ///
    /// # Errors
    ///
    /// Returns [`BackendError`] if the channel is unknown or its sysfs files
    /// cannot be read/parsed.
    pub fn read_channel(&self, id: &str) -> Result<HwmonReading, BackendError> {
        let channel = self.find_channel(id)?;

        let pwm_raw = read_trimmed(&channel.pwm_path).map_err(BackendError::Io)?;
        let pwm: u32 = pwm_raw.parse().map_err(|_| {
            BackendError::Driver(format!(
                "invalid PWM value '{pwm_raw}' for hwmon channel {id}"
            ))
        })?;
        let fan_pct = ((pwm.min(255) * 100 + 127) / 255) as u8;

        let rpm = channel
            .fan_input_path
            .as_ref()
            .and_then(|path| read_trimmed(path).ok())
            .and_then(|raw| raw.parse::<u32>().ok());

        let enable_raw = read_trimmed(&channel.enable_path).map_err(BackendError::Io)?;
        let enable: u32 = enable_raw.parse().map_err(|_| {
            BackendError::Driver(format!(
                "invalid pwm_enable value '{enable_raw}' for hwmon channel {id}"
            ))
        })?;
        let policy = match enable {
            1 => FanControlPolicy::Manual,
            2 => FanControlPolicy::Auto,
            other => FanControlPolicy::Unknown(other),
        };

        Ok(HwmonReading {
            fan_pct,
            rpm,
            policy,
        })
    }

    /// Commands `pct` (clamped to `0..=100`) on `id`, switching the channel to
    /// manual control first when it is not already in `pwmN_enable = 1` mode.
    ///
    /// # Errors
    ///
    /// Returns [`BackendError`] if the channel is unknown or sysfs writes fail.
    pub fn set_speed(&mut self, id: &str, pct: u8) -> Result<(), BackendError> {
        let channel = self.find_channel(id)?.clone();

        let enable_raw = read_trimmed(&channel.enable_path).map_err(BackendError::Io)?;
        let enable: u8 = enable_raw.parse().map_err(|_| {
            BackendError::Driver(format!(
                "invalid pwm_enable value '{enable_raw}' for hwmon channel {id}"
            ))
        })?;
        if enable != 1 {
            fs::write(&channel.enable_path, "1").map_err(BackendError::Io)?;
        }
        self.modified_channels.insert(id.to_string());

        let pct = pct.min(100);
        let pwm = ((u32::from(pct) * 255 + 50) / 100) as u8;
        fs::write(&channel.pwm_path, pwm.to_string()).map_err(BackendError::Io)?;
        Ok(())
    }

    /// Restores automatic hardware control (`pwmN_enable = 2`) for `id`.
    ///
    /// # Errors
    ///
    /// Returns [`BackendError`] if the channel is unknown or the write fails.
    pub fn restore_auto(&mut self, id: &str) -> Result<(), BackendError> {
        let channel = self.find_channel(id)?.clone();
        fs::write(&channel.enable_path, "2").map_err(BackendError::Io)?;
        self.modified_channels.remove(id);
        Ok(())
    }

    /// Restores automatic hardware control for every channel this backend
    /// switched into manual mode. Errors are logged and do not stop remaining
    /// channels from being restored.
    pub fn restore_all_auto(&mut self) {
        let modified: Vec<String> = self.modified_channels.drain().collect();
        let mut failed = Vec::new();
        for id in modified {
            match self.find_channel(&id).cloned() {
                Ok(channel) => match fs::write(&channel.enable_path, "2") {
                    Ok(()) => {}
                    Err(error) => {
                        eprintln!(
                            "fanctld: hwmon fail-safe: failed to restore automatic control for {id}: {error}"
                        );
                        failed.push(id);
                    }
                },
                Err(_) => {
                    eprintln!(
                        "fanctld: hwmon fail-safe: channel {id} disappeared before auto restore"
                    );
                }
            }
        }
        self.modified_channels.extend(failed);
    }

    fn find_channel(&self, id: &str) -> Result<&HwmonChannel, BackendError> {
        self.channels
            .iter()
            .find(|channel| channel.id == id)
            .ok_or_else(|| BackendError::Driver(format!("unknown hwmon channel: {id}")))
    }
}

impl Drop for HwmonBackend {
    /// Fail-safe cleanup: always restores automatic hardware control for every
    /// channel this backend put into manual mode.
    fn drop(&mut self) {
        self.restore_all_auto();
    }
}

fn is_pwm_chip(chip: &str) -> bool {
    matches!(chip, "nct6686" | "nct6687" | "nct6775")
        || chip.starts_with("nct679")
        || chip.starts_with("it87")
}

fn discover_pwm_channels(
    dir: &Path,
    chip: &str,
    saved_channel_ids: &HashSet<String>,
    channels: &mut Vec<HwmonChannel>,
) {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    for entry in read_dir.filter_map(Result::ok) {
        let file_name = entry.file_name().to_string_lossy().into_owned();
        let Some(rest) = file_name.strip_prefix("pwm") else {
            continue;
        };
        let Ok(pwm_index) = rest.parse::<u8>() else {
            continue;
        };

        let pwm_path = dir.join(format!("pwm{pwm_index}"));
        let enable_path = dir.join(format!("pwm{pwm_index}_enable"));
        if !pwm_path.exists() || !enable_path.exists() {
            continue;
        }
        if !is_writable(&pwm_path) || !is_writable(&enable_path) {
            continue;
        }

        let fan_input_path = dir.join(format!("fan{pwm_index}_input"));
        let fan_input_path = fan_input_path.exists().then_some(fan_input_path);
        let rpm = fan_input_path
            .as_ref()
            .and_then(|path| read_trimmed(path).ok())
            .and_then(|raw| raw.parse::<u32>().ok());
        let pwm_enable = read_trimmed(&enable_path)
            .ok()
            .and_then(|raw| raw.parse::<u8>().ok());

        let id = format!("hwmon:{chip}:pwm{pwm_index}");
        let include = rpm.unwrap_or(0) > 0
            || pwm_enable == Some(2)
            || saved_channel_ids.contains(&id);
        if !include {
            continue;
        }

        channels.push(HwmonChannel {
            id,
            chip: chip.to_string(),
            pwm_index,
            pwm_path,
            enable_path,
            fan_input_path,
        });
    }
}

fn find_coretemp_package_sensor(dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    let mut matches: Vec<(u32, PathBuf)> = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let file_name = entry.file_name().to_string_lossy().into_owned();
        let Some(index_raw) = file_name
            .strip_prefix("temp")
            .and_then(|rest| rest.strip_suffix("_label"))
        else {
            continue;
        };
        let Ok(index) = index_raw.parse::<u32>() else {
            continue;
        };
        let Ok(label) = fs::read_to_string(entry.path()) else {
            continue;
        };
        if label.trim().contains("Package id 0") {
            let input = dir.join(format!("temp{index}_input"));
            if input.exists() {
                matches.push((index, input));
            }
        }
    }
    matches.sort_by_key(|(index, _)| *index);
    if let Some((_, path)) = matches.into_iter().next() {
        return Some(path);
    }
    let fallback = dir.join("temp1_input");
    fallback.exists().then_some(fallback)
}

fn is_writable(path: &Path) -> bool {
    OpenOptions::new().write(true).open(path).is_ok()
}

fn read_trimmed(path: &Path) -> io::Result<String> {
    fs::read_to_string(path).map(|contents| contents.trim().to_string())
}

fn read_cpu_name() -> Option<String> {
    let contents = fs::read_to_string(PROC_CPUINFO_PATH).ok()?;
    parse_cpuinfo_model_name(&contents).map(str::to_string)
}

fn parse_cpuinfo_model_name(contents: &str) -> Option<&str> {
    contents.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        if key.trim() != "model name" {
            return None;
        }
        let value = value.trim();
        (!value.is_empty()).then_some(value)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use fanctl_core::test_support::TempDir;

    fn write_hwmon_file(dir: &Path, relative: &str, contents: &str) {
        let path = dir.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create hwmon dir");
        }
        fs::write(path, contents).expect("write hwmon file");
    }

    /// Builds a simulated `/sys/class/hwmon` tree:
    ///
    /// * `hwmon0` — `k10temp` with `temp1_input = 54200`;
    /// * `hwmon1` — `nct6686` with:
    ///   - `pwm1` (fan1 = 1250 RPM, PWM 128, enable 2)
    ///   - `pwm2` (fan2 = 2600 RPM, PWM 128, enable 2)
    ///   - `pwm3` (fan3 = 0 RPM, PWM 0, enable 0 — must be filtered out)
    ///   - `pwm4` (fan4 = 0 RPM, PWM 0, enable 2 — must be included)
    /// * `hwmon2` — unrelated `nvme` chip (ignored).
    fn fixture() -> TempDir {
        let dir = TempDir::new("hwm");
        let root = dir.path();
        write_hwmon_file(root, "hwmon0/name", "k10temp\n");
        write_hwmon_file(root, "hwmon0/temp1_input", "54200\n");

        write_hwmon_file(root, "hwmon1/name", "nct6686\n");
        write_hwmon_file(root, "hwmon1/pwm1", "128\n");
        write_hwmon_file(root, "hwmon1/pwm1_enable", "2\n");
        write_hwmon_file(root, "hwmon1/fan1_input", "1250\n");
        write_hwmon_file(root, "hwmon1/pwm2", "128\n");
        write_hwmon_file(root, "hwmon1/pwm2_enable", "2\n");
        write_hwmon_file(root, "hwmon1/fan2_input", "2600\n");
        write_hwmon_file(root, "hwmon1/pwm3", "0\n");
        write_hwmon_file(root, "hwmon1/pwm3_enable", "0\n");
        write_hwmon_file(root, "hwmon1/fan3_input", "0\n");
        write_hwmon_file(root, "hwmon1/pwm4", "0\n");
        write_hwmon_file(root, "hwmon1/pwm4_enable", "2\n");
        write_hwmon_file(root, "hwmon1/fan4_input", "0\n");

        write_hwmon_file(root, "hwmon2/name", "nvme\n");
        write_hwmon_file(root, "hwmon2/pwm1", "100\n");
        write_hwmon_file(root, "hwmon2/pwm1_enable", "2\n");
        write_hwmon_file(root, "hwmon2/fan1_input", "900\n");
        dir
    }

    #[test]
    fn discovery_filters_channels_and_reads_k10temp_cpu_temperature() {
        let dir = fixture();
        let backend = HwmonBackend::discover(dir.path(), &HashSet::new());

        let ids: Vec<&str> = backend.channels().iter().map(|c| c.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "hwmon:nct6686:pwm1",
                "hwmon:nct6686:pwm2",
                "hwmon:nct6686:pwm4",
            ]
        );
        assert_eq!(backend.channels()[0].chip, "nct6686");
        assert_eq!(backend.channels()[0].pwm_index, 1);
        assert_eq!(backend.channels()[2].pwm_index, 4);

        assert_eq!(backend.read_cpu_temp(), Some(54.2));
        assert_eq!(backend.cpu_name(), read_cpu_name());
    }

    #[test]
    fn saved_channel_ids_are_included_even_when_stopped_and_manual() {
        let dir = fixture();
        let saved: HashSet<String> = ["hwmon:nct6686:pwm3".to_string()].into_iter().collect();
        let backend = HwmonBackend::discover(dir.path(), &saved);
        let ids: Vec<&str> = backend.channels().iter().map(|c| c.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "hwmon:nct6686:pwm1",
                "hwmon:nct6686:pwm2",
                "hwmon:nct6686:pwm3",
                "hwmon:nct6686:pwm4",
            ]
        );
        let reading = backend.read_channel("hwmon:nct6686:pwm3").unwrap();
        assert_eq!(reading.fan_pct, 0);
        assert_eq!(reading.rpm, Some(0));
        assert_eq!(reading.policy, FanControlPolicy::Unknown(0));
    }

    #[test]
    fn read_channel_reports_pwm_percentage_rpm_and_policy() {
        let dir = fixture();
        let backend = HwmonBackend::discover(dir.path(), &HashSet::new());

        let pwm1 = backend.read_channel("hwmon:nct6686:pwm1").unwrap();
        assert_eq!(
            pwm1,
            HwmonReading {
                fan_pct: 50,
                rpm: Some(1250),
                policy: FanControlPolicy::Auto,
            }
        );
        let pwm2 = backend.read_channel("hwmon:nct6686:pwm2").unwrap();
        assert_eq!(pwm2.fan_pct, 50);
        assert_eq!(pwm2.rpm, Some(2600));
        assert_eq!(pwm2.policy, FanControlPolicy::Auto);
        let pwm4 = backend.read_channel("hwmon:nct6686:pwm4").unwrap();
        assert_eq!(pwm4.fan_pct, 0);
        assert_eq!(pwm4.rpm, Some(0));

        // Policy mapping for manual, auto, and unknown enable values, plus PWM
        // scaling at the endpoints.
        write_hwmon_file(dir.path(), "hwmon1/pwm1_enable", "1\n");
        assert_eq!(
            backend.read_channel("hwmon:nct6686:pwm1").unwrap().policy,
            FanControlPolicy::Manual
        );
        write_hwmon_file(dir.path(), "hwmon1/pwm1_enable", "7\n");
        assert_eq!(
            backend.read_channel("hwmon:nct6686:pwm1").unwrap().policy,
            FanControlPolicy::Unknown(7)
        );
        write_hwmon_file(dir.path(), "hwmon1/pwm1", "255\n");
        write_hwmon_file(dir.path(), "hwmon1/pwm1_enable", "2\n");
        assert_eq!(
            backend.read_channel("hwmon:nct6686:pwm1").unwrap().fan_pct,
            100
        );
        write_hwmon_file(dir.path(), "hwmon1/pwm1", "0\n");
        assert_eq!(
            backend.read_channel("hwmon:nct6686:pwm1").unwrap().fan_pct,
            0
        );

        assert!(backend.read_channel("hwmon:nope:pwm9").is_err());
    }

    #[test]
    fn set_speed_writes_enable_and_scaled_pwm_and_clamps_percentage() {
        let dir = fixture();
        let mut backend = HwmonBackend::discover(dir.path(), &HashSet::new());
        let id = "hwmon:nct6686:pwm1";

        backend.set_speed(id, 50).unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("hwmon1/pwm1_enable")).unwrap(),
            "1"
        );
        // round(50 * 255 / 100) = round(127.5) = 128
        assert_eq!(
            fs::read_to_string(dir.path().join("hwmon1/pwm1")).unwrap(),
            "128"
        );

        backend.set_speed(id, 100).unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("hwmon1/pwm1")).unwrap(),
            "255"
        );

        backend.set_speed(id, 250).unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("hwmon1/pwm1")).unwrap(),
            "255"
        );

        backend.set_speed(id, 0).unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("hwmon1/pwm1")).unwrap(),
            "0"
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("hwmon1/pwm1_enable")).unwrap(),
            "1"
        );
        assert!(backend.set_speed("hwmon:missing:pwm1", 50).is_err());
    }

    #[test]
    fn restore_auto_and_restore_all_auto_write_enable_two() {
        let dir = fixture();
        let mut backend = HwmonBackend::discover(dir.path(), &HashSet::new());
        let pwm1 = "hwmon:nct6686:pwm1";
        let pwm2 = "hwmon:nct6686:pwm2";

        backend.set_speed(pwm1, 80).unwrap();
        backend.set_speed(pwm2, 90).unwrap();
        assert_eq!(backend.modified_channels.len(), 2);

        backend.restore_auto(pwm1).unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("hwmon1/pwm1_enable")).unwrap(),
            "2"
        );
        assert!(!backend.modified_channels.contains(pwm1));
        assert!(backend.modified_channels.contains(pwm2));
        assert!(backend.restore_auto("hwmon:missing:pwm1").is_err());

        // Re-enter manual on pwm1 and exercise full restore.
        backend.set_speed(pwm1, 60).unwrap();
        backend.restore_all_auto();
        assert_eq!(
            fs::read_to_string(dir.path().join("hwmon1/pwm1_enable")).unwrap(),
            "2"
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("hwmon1/pwm2_enable")).unwrap(),
            "2"
        );
        assert!(backend.modified_channels.is_empty());
    }

    #[test]
    fn drop_restores_every_modified_channel_to_auto() {
        let dir = fixture();
        {
            let mut backend = HwmonBackend::discover(dir.path(), &HashSet::new());
            backend.set_speed("hwmon:nct6686:pwm1", 75).unwrap();
            backend.set_speed("hwmon:nct6686:pwm2", 65).unwrap();
            assert_eq!(
                fs::read_to_string(dir.path().join("hwmon1/pwm1_enable")).unwrap(),
                "1"
            );
            assert_eq!(
                fs::read_to_string(dir.path().join("hwmon1/pwm2_enable")).unwrap(),
                "1"
            );
        }
        assert_eq!(
            fs::read_to_string(dir.path().join("hwmon1/pwm1_enable")).unwrap(),
            "2"
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("hwmon1/pwm2_enable")).unwrap(),
            "2"
        );
        // The untouched channel stays in automatic mode as well.
        assert_eq!(
            fs::read_to_string(dir.path().join("hwmon1/pwm4_enable")).unwrap(),
            "2\n"
        );
    }

    #[test]
    fn coretemp_package_label_is_discovered_with_temp1_fallback() {
        let dir = TempDir::new("hwm");
        let root = dir.path();
        write_hwmon_file(root, "hwmon0/name", "coretemp\n");
        write_hwmon_file(root, "hwmon0/temp1_label", "Package id 0\n");
        write_hwmon_file(root, "hwmon0/temp1_input", "61250\n");
        write_hwmon_file(root, "hwmon0/temp2_label", "Core 0\n");
        write_hwmon_file(root, "hwmon0/temp2_input", "50000\n");

        let backend = HwmonBackend::discover(root, &HashSet::new());
        assert_eq!(backend.read_cpu_temp(), Some(61.25));

        // A numbering layout where Package id 0 is not temp1 still works.
        let dir2 = TempDir::new("hwm");
        let root2 = dir2.path();
        write_hwmon_file(root2, "hwmon0/name", "coretemp\n");
        write_hwmon_file(root2, "hwmon0/temp1_label", "Core 0\n");
        write_hwmon_file(root2, "hwmon0/temp1_input", "50000\n");
        write_hwmon_file(root2, "hwmon0/temp5_label", "Package id 0\n");
        write_hwmon_file(root2, "hwmon0/temp5_input", "63000\n");
        let backend2 = HwmonBackend::discover(root2, &HashSet::new());
        assert_eq!(backend2.read_cpu_temp(), Some(63.0));

        // No package label falls back to temp1_input.
        let dir3 = TempDir::new("hwm");
        let root3 = dir3.path();
        write_hwmon_file(root3, "hwmon0/name", "coretemp\n");
        write_hwmon_file(root3, "hwmon0/temp1_input", "58000\n");
        let backend3 = HwmonBackend::discover(root3, &HashSet::new());
        assert_eq!(backend3.read_cpu_temp(), Some(58.0));
    }

    #[test]
    fn unsupported_chips_and_missing_sensors_are_ignored_gracefully() {
        let dir = TempDir::new("hwm");
        let root = dir.path();
        write_hwmon_file(root, "hwmon0/name", "amdgpu\n");
        write_hwmon_file(root, "hwmon0/pwm1", "100\n");
        write_hwmon_file(root, "hwmon0/pwm1_enable", "2\n");
        write_hwmon_file(root, "hwmon0/fan1_input", "1200\n");

        let backend = HwmonBackend::discover(root, &HashSet::new());
        assert!(backend.channels().is_empty());
        assert_eq!(backend.read_cpu_temp(), None);

        // A completely missing sysfs root also yields an empty usable backend.
        let missing = dir.join("does-not-exist");
        let backend = HwmonBackend::discover(&missing, &HashSet::new());
        assert!(backend.channels().is_empty());
        assert_eq!(backend.read_cpu_temp(), None);
    }

    #[test]
    fn supported_chip_names_include_nct679_and_it87_prefixes() {
        let dir = TempDir::new("hwm");
        let root = dir.path();
        for (hwmon, chip, pwm, rpm) in [
            ("hwmon0", "nct6798d", 1, 900),
            ("hwmon1", "it8728", 2, 1000),
            ("hwmon2", "nct6775", 1, 800),
            ("hwmon3", "nct6687", 1, 700),
        ] {
            write_hwmon_file(root, &format!("{hwmon}/name"), &format!("{chip}\n"));
            write_hwmon_file(root, &format!("{hwmon}/pwm{pwm}"), "128\n");
            write_hwmon_file(root, &format!("{hwmon}/pwm{pwm}_enable"), "1\n");
            write_hwmon_file(root, &format!("{hwmon}/fan{pwm}_input"), &format!("{rpm}\n"));
        }
        let backend = HwmonBackend::discover(root, &HashSet::new());
        let ids: Vec<&str> = backend.channels().iter().map(|c| c.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "hwmon:it8728:pwm2",
                "hwmon:nct6687:pwm1",
                "hwmon:nct6775:pwm1",
                "hwmon:nct6798d:pwm1",
            ]
        );
    }

    #[test]
    fn parse_cpuinfo_model_name_and_set_cpu_name_work() {
        let cpuinfo = "processor\t: 0\nmodel\t\t: 23\nmodel name\t: AMD Ryzen 7 7800X3D\n\n";
        assert_eq!(
            parse_cpuinfo_model_name(cpuinfo),
            Some("AMD Ryzen 7 7800X3D")
        );
        assert_eq!(parse_cpuinfo_model_name("processor\t: 0\n"), None);

        let dir = fixture();
        let mut backend = HwmonBackend::discover(dir.path(), &HashSet::new());
        assert_eq!(backend.cpu_name(), read_cpu_name());
        backend.set_cpu_name(Some("AMD Ryzen 7 7800X3D".to_string()));
        assert_eq!(backend.cpu_name(), Some("AMD Ryzen 7 7800X3D".to_string()));
        backend.set_cpu_name(None);
        assert_eq!(backend.cpu_name(), None);
    }
}
