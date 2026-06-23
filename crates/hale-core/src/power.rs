//! Is the computer running on battery? Unknown counts as "no": a desktop has no battery.
#[cfg(target_os = "macos")]
pub fn on_battery() -> bool {
    std::process::Command::new("/usr/bin/pmset").args(["-g", "batt"]).output().map(|o| String::from_utf8_lossy(&o.stdout).contains("'Battery Power'")).unwrap_or(false)
}
#[cfg(windows)]
pub fn on_battery() -> bool {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    // SAFETY: the struct is plain data, filled in by the call.
    unsafe {
        let mut s: SYSTEM_POWER_STATUS = std::mem::zeroed();
        GetSystemPowerStatus(&mut s) != 0 && s.ACLineStatus == 0
    }
}
#[cfg(not(any(target_os = "macos", windows)))]
pub fn on_battery() -> bool {
    false
}
