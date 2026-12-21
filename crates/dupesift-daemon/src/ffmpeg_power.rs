use std::process::Child;

// EcoQoS is a Windows process policy; on Linux the observer does nothing, so these are
// Windows-only (Linux clippy -D dead-code failed on them).
#[cfg(windows)]
const ECO_QOS_ENV: &str = "DUPESIFT_FFMPEG_ECO_QOS";

pub(crate) fn register() {
    dupesift_parser::fallback::set_ffmpeg_child_spawned_observer(ffmpeg_child_spawned);
}

#[cfg(any(windows, test))]
fn requested(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|value| value == "1" || value.eq_ignore_ascii_case("true"))
}

fn ffmpeg_child_spawned(child: &Child) {
    #[cfg(not(windows))]
    let _ = child;

    #[cfg(windows)]
    if requested(std::env::var_os(ECO_QOS_ENV).as_deref()) {
        match enable_execution_speed_throttling(child) {
            Ok(()) => tracing::debug!(
                pid = child.id(),
                policy = "ProcessPowerThrottling.EXECUTION_SPEED",
                "FFmpeg EcoQoS enabled"
            ),
            Err(error) => tracing::warn!(
                pid = child.id(),
                error = %error,
                "could not enable FFmpeg EcoQoS"
            ),
        }
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn enable_execution_speed_throttling(child: &Child) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Threading::{
        PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        PROCESS_POWER_THROTTLING_STATE, ProcessPowerThrottling, SetProcessInformation,
    };

    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
    };
    let bytes = u32::try_from(std::mem::size_of_val(&state)).expect("state fits in u32");
    let ok = unsafe {
        SetProcessInformation(
            child.as_raw_handle(),
            ProcessPowerThrottling,
            (&raw const state).cast(),
            bytes,
        )
    };
    if ok == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::requested;
    use std::ffi::OsStr;

    #[test]
    fn eco_qos_is_opt_in_only() {
        assert!(!requested(None));
        assert!(!requested(Some(OsStr::new(""))));
        assert!(!requested(Some(OsStr::new("0"))));
        assert!(requested(Some(OsStr::new("1"))));
        assert!(requested(Some(OsStr::new("TRUE"))));
    }
}
