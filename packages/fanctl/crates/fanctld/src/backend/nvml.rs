//! Dynamically loaded NVIDIA Management Library (NVML) backend.
//!
//! There is intentionally **no compile-time** dependency on CUDA or NVML: the
//! shared library is opened at runtime with [`libloading`], and only stable C
//! ABI symbols are resolved.
//!
//! Fail-safe behavior: [`NvmlBackend::drop`] restores automatic fan control on
//! every fan and calls `nvmlShutdown` before the library is unloaded, so a
//! panic, early return, or clean daemon shutdown never leaves fans stuck in
//! manual mode.

use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use std::path::Path;

use fanctl_core::FanControlPolicy;
use libloading::Library;

use super::{BackendError, GpuBackend, GpuTelemetry};

/// Preferred NVML library path on NixOS (exposed by the NVIDIA driver).
pub const NVIDIA_ML_NIX_PATH: &str = "/run/opengl-driver/lib/libnvidia-ml.so.1";

/// Fallback soname resolved through the dynamic linker search path.
pub const NVIDIA_ML_SONAME: &str = "libnvidia-ml.so.1";

/// `nvmlReturn_t` success value.
const NVML_SUCCESS: c_int = 0;
/// `NVML_TEMPERATURE_GPU` sensor index.
const NVML_TEMPERATURE_GPU: c_int = 0;
/// `NVML_FAN_POLICY_AUTO`.
const FAN_POLICY_AUTO: c_int = 0;
/// `NVML_FAN_POLICY_MANUAL`.
const FAN_POLICY_MANUAL: c_int = 1;
/// Buffer size for `nvmlDeviceGetName` (NVML recommends at least 96 bytes).
const DEVICE_NAME_BUFFER_LEN: usize = 128;

type NvmlReturn = c_int;
/// Opaque `nvmlDevice_t` handle. Stored as a `usize` so the backend is `Send`.
type DeviceHandle = *mut c_void;

type InitFn = unsafe extern "C" fn() -> NvmlReturn;
type ShutdownFn = unsafe extern "C" fn() -> NvmlReturn;
type GetHandleByIndexFn = unsafe extern "C" fn(c_uint, *mut DeviceHandle) -> NvmlReturn;
type GetNameFn = unsafe extern "C" fn(DeviceHandle, *mut c_char, c_uint) -> NvmlReturn;
type GetNumFansFn = unsafe extern "C" fn(DeviceHandle, *mut c_uint) -> NvmlReturn;
type GetTemperatureFn = unsafe extern "C" fn(DeviceHandle, c_int, *mut c_uint) -> NvmlReturn;
type GetFanSpeedFn = unsafe extern "C" fn(DeviceHandle, c_uint, *mut c_uint) -> NvmlReturn;
type GetPowerUsageFn = unsafe extern "C" fn(DeviceHandle, *mut c_uint) -> NvmlReturn;
type GetPerformanceStateFn = unsafe extern "C" fn(DeviceHandle, *mut c_int) -> NvmlReturn;
type GetFanControlPolicyFn = unsafe extern "C" fn(DeviceHandle, c_uint, *mut c_int) -> NvmlReturn;
type SetFanControlPolicyFn = unsafe extern "C" fn(DeviceHandle, c_uint, c_int) -> NvmlReturn;
type SetFanSpeedFn = unsafe extern "C" fn(DeviceHandle, c_uint, c_uint) -> NvmlReturn;
type SetDefaultFanSpeedFn = unsafe extern "C" fn(DeviceHandle, c_uint) -> NvmlReturn;

/// Resolved NVML function pointers. All of these are plain `Copy` function
/// pointers; the owning [`Library`] is kept alive separately in
/// [`NvmlBackend::_lib`].
#[derive(Clone, Copy)]
struct NvmlFns {
    init: InitFn,
    shutdown: ShutdownFn,
    get_handle_by_index: GetHandleByIndexFn,
    get_name: GetNameFn,
    get_num_fans: GetNumFansFn,
    get_temperature: GetTemperatureFn,
    get_fan_speed: GetFanSpeedFn,
    get_power_usage: GetPowerUsageFn,
    get_performance_state: GetPerformanceStateFn,
    get_fan_policy: GetFanControlPolicyFn,
    /// Optional: not present in every driver release, so failures to set the
    /// policy are ignored and the speed call alone is used.
    set_fan_policy: Option<SetFanControlPolicyFn>,
    set_fan_speed: SetFanSpeedFn,
    set_default_fan_speed: SetDefaultFanSpeedFn,
}

impl NvmlFns {
    /// Resolves every required symbol plus the optional policy setter.
    ///
    /// # Safety
    ///
    /// The returned function pointers are only valid while `library` stays
    /// loaded.
    unsafe fn load(library: &Library) -> Result<Self, BackendError> {
        // SAFETY: `library` is a live libloading handle and the symbol names
        // are NUL-terminated byte strings matching NVML's documented C ABI.
        unsafe fn required<T: Copy>(library: &Library, name: &[u8]) -> Result<T, BackendError> {
            // SAFETY: caller guarantees `library` is loaded; the symbol type
            // `T` is the exact C signature of the named NVML function.
            unsafe { library.get::<T>(name) }
                .map(|symbol| *symbol)
                .map_err(|error| {
                    BackendError::Driver(format!(
                        "missing NVML symbol {}: {error}",
                        String::from_utf8_lossy(&name[..name.len().saturating_sub(1)])
                    ))
                })
        }

        // SAFETY: all symbol signatures below mirror `nvml.h`.
        unsafe {
            let set_fan_policy = library
                .get::<SetFanControlPolicyFn>(b"nvmlDeviceSetFanControlPolicy\0")
                .ok()
                .map(|symbol| *symbol);

            Ok(Self {
                init: required::<InitFn>(library, b"nvmlInit_v2\0")?,
                shutdown: required::<ShutdownFn>(library, b"nvmlShutdown\0")?,
                get_handle_by_index: required::<GetHandleByIndexFn>(
                    library,
                    b"nvmlDeviceGetHandleByIndex_v2\0",
                )?,
                get_name: required::<GetNameFn>(library, b"nvmlDeviceGetName\0")?,
                get_num_fans: required::<GetNumFansFn>(library, b"nvmlDeviceGetNumFans\0")?,
                get_temperature: required::<GetTemperatureFn>(
                    library,
                    b"nvmlDeviceGetTemperature\0",
                )?,
                get_fan_speed: required::<GetFanSpeedFn>(library, b"nvmlDeviceGetFanSpeed_v2\0")?,
                get_power_usage: required::<GetPowerUsageFn>(
                    library,
                    b"nvmlDeviceGetPowerUsage\0",
                )?,
                get_performance_state: required::<GetPerformanceStateFn>(
                    library,
                    b"nvmlDeviceGetPerformanceState\0",
                )?,
                get_fan_policy: required::<GetFanControlPolicyFn>(
                    library,
                    b"nvmlDeviceGetFanControlPolicy_v2\0",
                )?,
                set_fan_policy,
                set_fan_speed: required::<SetFanSpeedFn>(library, b"nvmlDeviceSetFanSpeed_v2\0")?,
                set_default_fan_speed: required::<SetDefaultFanSpeedFn>(
                    library,
                    b"nvmlDeviceSetDefaultFanSpeed_v2\0",
                )?,
            })
        }
    }
}

/// NVML-backed [`GpuBackend`] controlling GPU index 0.
pub struct NvmlBackend {
    /// Keeps the dynamic library mapped for as long as function pointers are
    /// stored in `fns`; dropped after `Drop::drop` runs.
    _lib: Library,
    fns: NvmlFns,
    /// Opaque `nvmlDevice_t` for GPU index 0.
    device: usize,
    initialized: bool,
    gpu_name: String,
    num_fans: u32,
}

impl NvmlBackend {
    /// Loads NVML (preferring the NixOS driver path), initializes it, and
    /// opens GPU index 0.
    ///
    /// # Errors
    ///
    /// Returns [`BackendError::Driver`] if the library cannot be loaded, a
    /// required symbol is missing, `nvmlInit_v2` fails, or the device cannot be
    /// queried.
    pub fn new() -> Result<Self, BackendError> {
        Self::load_from_paths(&[Path::new(NVIDIA_ML_NIX_PATH), Path::new(NVIDIA_ML_SONAME)])
    }

    /// Like [`NvmlBackend::new`], but tries the given library paths in order.
    ///
    /// # Errors
    ///
    /// Returns [`BackendError::Driver`] if none of the paths yields a usable
    /// NVML library and device.
    pub fn load_from_paths(paths: &[&Path]) -> Result<Self, BackendError> {
        let mut failures = Vec::new();
        for path in paths {
            match Self::load_from_path(path) {
                Ok(backend) => return Ok(backend),
                Err(error) => failures.push(format!("{}: {error}", path.display())),
            }
        }
        if failures.is_empty() {
            return Err(BackendError::Driver(
                "no NVML library paths were provided".to_string(),
            ));
        }
        Err(BackendError::Driver(format!(
            "failed to initialize NVML ({})",
            failures.join("; ")
        )))
    }

    fn load_from_path(path: &Path) -> Result<Self, BackendError> {
        // SAFETY: loading an arbitrary shared library is inherently unsafe; we
        // only call the documented NVML C entry points resolved below.
        let library = unsafe { Library::new(path) }
            .map_err(|error| BackendError::Driver(format!("failed to load library: {error}")))?;
        // SAFETY: `library` stays alive in this stack frame while loading.
        let fns = unsafe { NvmlFns::load(&library) }?;

        // SAFETY: `nvmlInit_v2` takes no arguments and is safe to call once
        // before other NVML calls.
        let rc = unsafe { (fns.init)() };
        if rc != NVML_SUCCESS {
            return Err(BackendError::Driver(format!(
                "nvmlInit_v2 failed with error {rc}"
            )));
        }

        // From here on, make sure a failure still calls `nvmlShutdown`.
        match Self::init_device(library, fns) {
            Ok(backend) => Ok(backend),
            Err(error) => {
                // SAFETY: NVML was initialized above and is shut down exactly
                // once here because no `NvmlBackend` was constructed.
                unsafe {
                    let _ = (fns.shutdown)();
                }
                Err(error)
            }
        }
    }

    fn init_device(library: Library, fns: NvmlFns) -> Result<Self, BackendError> {
        let mut raw_device: DeviceHandle = std::ptr::null_mut();
        // SAFETY: GPU index 0 is queried into a valid local out-pointer.
        let rc = unsafe { (fns.get_handle_by_index)(0, &mut raw_device) };
        if rc != NVML_SUCCESS || raw_device.is_null() {
            return Err(BackendError::Driver(format!(
                "nvmlDeviceGetHandleByIndex_v2(0) failed with error {rc}"
            )));
        }

        let mut name_buffer = [0 as c_char; DEVICE_NAME_BUFFER_LEN];
        // SAFETY: the buffer is valid for `DEVICE_NAME_BUFFER_LEN` bytes.
        let rc = unsafe {
            (fns.get_name)(
                raw_device,
                name_buffer.as_mut_ptr(),
                DEVICE_NAME_BUFFER_LEN as c_uint,
            )
        };
        if rc != NVML_SUCCESS {
            return Err(BackendError::Driver(format!(
                "nvmlDeviceGetName failed with error {rc}"
            )));
        }
        // SAFETY: NVML NUL-terminates the name inside the buffer; the buffer is
        // zero-initialized so it is always terminated.
        let gpu_name = unsafe { CStr::from_ptr(name_buffer.as_ptr()) }
            .to_string_lossy()
            .trim()
            .to_string();

        let mut reported_fans: c_uint = 0;
        // SAFETY: valid device handle and out-pointer.
        let rc = unsafe { (fns.get_num_fans)(raw_device, &mut reported_fans) };
        if rc != NVML_SUCCESS {
            return Err(BackendError::Driver(format!(
                "nvmlDeviceGetNumFans failed with error {rc}"
            )));
        }
        // Some drivers report 0 fans for single-fan or virtualized devices even
        // though fan 0 is controllable; treat that as one fan.
        let num_fans = reported_fans.max(1);

        Ok(Self {
            _lib: library,
            fns,
            device: raw_device as usize,
            initialized: true,
            gpu_name,
            num_fans,
        })
    }

    fn device_handle(&self) -> DeviceHandle {
        self.device as DeviceHandle
    }

    fn check_initialized(&self, operation: &str) -> Result<(), BackendError> {
        if self.initialized {
            Ok(())
        } else {
            Err(BackendError::Driver(format!(
                "NVML backend is not initialized ({operation})"
            )))
        }
    }
}

impl std::fmt::Debug for NvmlBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NvmlBackend")
            .field("gpu_name", &self.gpu_name)
            .field("num_fans", &self.num_fans)
            .field("initialized", &self.initialized)
            .finish()
    }
}

impl GpuBackend for NvmlBackend {
    fn gpu_name(&self) -> String {
        self.gpu_name.clone()
    }

    fn num_fans(&self) -> u32 {
        self.num_fans
    }

    fn read_telemetry(&mut self) -> Result<GpuTelemetry, BackendError> {
        self.check_initialized("read_telemetry")?;
        let device = self.device_handle();
        let fns = self.fns;

        let mut temp_c: c_uint = 0;
        // SAFETY: valid device handle, valid sensor constant, valid out-pointer.
        let rc = unsafe { (fns.get_temperature)(device, NVML_TEMPERATURE_GPU, &mut temp_c) };
        if rc != NVML_SUCCESS {
            return Err(BackendError::Driver(format!(
                "nvmlDeviceGetTemperature failed with error {rc}"
            )));
        }

        let mut fan_speeds_pct = Vec::with_capacity(self.num_fans as usize);
        for fan in 0..self.num_fans {
            let mut speed: c_uint = 0;
            // SAFETY: valid device handle and out-pointer; `fan` is in range
            // according to `nvmlDeviceGetNumFans`.
            let rc = unsafe { (fns.get_fan_speed)(device, fan, &mut speed) };
            if rc != NVML_SUCCESS {
                return Err(BackendError::Driver(format!(
                    "nvmlDeviceGetFanSpeed_v2(fan {fan}) failed with error {rc}"
                )));
            }
            fan_speeds_pct.push(speed.min(100) as u8);
        }

        let mut power_mw: c_uint = 0;
        // SAFETY: valid device handle and out-pointer; result is milliwatts.
        let rc = unsafe { (fns.get_power_usage)(device, &mut power_mw) };
        if rc != NVML_SUCCESS {
            return Err(BackendError::Driver(format!(
                "nvmlDeviceGetPowerUsage failed with error {rc}"
            )));
        }

        let mut pstate: c_int = 0;
        // SAFETY: valid device handle and out-pointer.
        let rc = unsafe { (fns.get_performance_state)(device, &mut pstate) };
        if rc != NVML_SUCCESS {
            return Err(BackendError::Driver(format!(
                "nvmlDeviceGetPerformanceState failed with error {rc}"
            )));
        }

        // Policy is informational: if it cannot be read, report the NVML error
        // code as an unknown policy instead of failing the whole telemetry poll
        // (which would stop fan control entirely).
        let mut policy_raw: c_int = 0;
        // SAFETY: valid device handle and out-pointer.
        let policy_rc = unsafe { (fns.get_fan_policy)(device, 0, &mut policy_raw) };
        let policy = if policy_rc == NVML_SUCCESS {
            match policy_raw {
                FAN_POLICY_AUTO => FanControlPolicy::Auto,
                FAN_POLICY_MANUAL => FanControlPolicy::Manual,
                other => FanControlPolicy::Unknown(other as u32),
            }
        } else {
            FanControlPolicy::Unknown(policy_rc as u32)
        };

        Ok(GpuTelemetry {
            temp_c: temp_c as f32,
            fan_speeds_pct,
            power_w: power_mw as f32 / 1000.0,
            pstate: pstate.max(0) as u32,
            policy,
        })
    }

    fn set_fan_speed(&mut self, speed_pct: u8) -> Result<(), BackendError> {
        self.check_initialized("set_fan_speed")?;
        let device = self.device_handle();
        let fns = self.fns;
        let speed = c_uint::from(speed_pct.min(100));
        let mut first_error: Option<BackendError> = None;

        for fan in 0..self.num_fans {
            // Best-effort: select manual policy first so the driver accepts the
            // explicit speed. Ignored if the symbol is unavailable or the
            // policy is implied by the speed call itself.
            if let Some(set_fan_policy) = fns.set_fan_policy {
                // SAFETY: valid device handle; `fan` is in range.
                let _ = unsafe { set_fan_policy(device, fan, FAN_POLICY_MANUAL) };
            }
            // SAFETY: valid device handle; `fan` is in range and `speed` is
            // clamped to 0..=100.
            let rc = unsafe { (fns.set_fan_speed)(device, fan, speed) };
            if rc != NVML_SUCCESS && first_error.is_none() {
                first_error = Some(BackendError::Driver(format!(
                    "nvmlDeviceSetFanSpeed_v2(fan {fan}, {speed}%) failed with error {rc}"
                )));
            }
        }

        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn restore_auto(&mut self) -> Result<(), BackendError> {
        if !self.initialized {
            return Ok(());
        }
        let device = self.device_handle();
        let fns = self.fns;
        let mut first_error: Option<BackendError> = None;

        for fan in 0..self.num_fans {
            // SAFETY: valid device handle; `fan` is in range. Every fan is
            // attempted even if an earlier one failed.
            let rc = unsafe { (fns.set_default_fan_speed)(device, fan) };
            if rc != NVML_SUCCESS && first_error.is_none() {
                first_error = Some(BackendError::Driver(format!(
                    "nvmlDeviceSetDefaultFanSpeed_v2(fan {fan}) failed with error {rc}"
                )));
            }
            // Best-effort: put the driver policy back to automatic too.
            if let Some(set_fan_policy) = fns.set_fan_policy {
                // SAFETY: valid device handle; `fan` is in range.
                let _ = unsafe { set_fan_policy(device, fan, FAN_POLICY_AUTO) };
            }
        }

        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

impl Drop for NvmlBackend {
    /// Fail-safe cleanup: ALWAYS restores automatic fan control on every fan
    /// and calls `nvmlShutdown` before the library is unloaded.
    fn drop(&mut self) {
        if !self.initialized {
            return;
        }
        if let Err(error) = self.restore_auto() {
            eprintln!("fanctld: NVML fail-safe: failed to restore automatic fan control: {error}");
        }
        // SAFETY: NVML was initialized in `load_from_path` and is shut down
        // exactly once here; `_lib` is still loaded until after this method
        // returns.
        let rc = unsafe { (self.fns.shutdown)() };
        if rc != NVML_SUCCESS {
            eprintln!("fanctld: nvmlShutdown failed with error {rc}");
        }
        self.initialized = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_library_is_reported_as_driver_error() {
        let error = NvmlBackend::load_from_paths(&[Path::new(
            "/definitely/not/a/real/path/libnvidia-ml.so.1",
        )])
        .expect_err("missing library must fail");
        let message = error.to_string();
        assert!(message.contains("failed to initialize NVML"), "{message}");
        assert!(message.contains("libnvidia-ml.so.1"), "{message}");
    }

    #[test]
    fn empty_search_path_is_rejected() {
        let error = NvmlBackend::load_from_paths(&[]).expect_err("no paths must fail");
        assert!(error.to_string().contains("no NVML library paths"));
    }

    #[test]
    fn default_paths_are_the_documented_ones() {
        assert_eq!(
            NVIDIA_ML_NIX_PATH,
            "/run/opengl-driver/lib/libnvidia-ml.so.1"
        );
        assert_eq!(NVIDIA_ML_SONAME, "libnvidia-ml.so.1");
    }

    #[test]
    fn non_library_file_is_reported_as_driver_error() {
        // Point the loader at a file that exists but is not a shared library so
        // the dlopen failure path is exercised without touching real hardware.
        let error = NvmlBackend::load_from_paths(&[Path::new("/etc/hosts")])
            .expect_err("non-library file must fail");
        assert!(error.to_string().contains("failed to initialize NVML"));
    }
}
