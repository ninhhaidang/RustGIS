//! The memory cap of a complete chunked feature read. The setting is process-wide, like the
//! thread count, and a read takes its budget once as it starts.

use crate::memory;
use crate::process_setting::{ProcessSetting, SettingWrite};

/// The largest setting in MiB. In the browser leave room in WebAssembly memory for decoding,
/// drawing and the rest of the project by keeping the existing 1 GiB ceiling.
pub const MOST_MIB: u32 = if cfg!(target_arch = "wasm32") { 1024 } else { (usize::MAX >> 20) as u32 };

/// Zero selects Automatic.
static CAP_MIB: ProcessSetting = ProcessSetting::new();

/// The configured cap in MiB, or Automatic.
pub fn setting() -> Option<u32> {
    CAP_MIB.get()
}

/// Sets the cap for the next whole read. An invalid setting leaves the cap as it was.
pub fn set(cap_mib: Option<u32>) -> Result<(), String> {
    write_setting(cap_mib, None).map(|_| ())
}

/// Sets the cap and returns a receipt for startup rollback. If a generation is supplied,
/// a later write (including one with the same value) leaves the setting alone.
pub fn write_setting(cap_mib: Option<u32>, expected: Option<u64>) -> Result<Option<SettingWrite>, String> {
    if cap_mib.is_some_and(|n| !valid(n)) {
        return Err(range_error());
    }
    Ok(CAP_MIB.write(cap_mib, expected))
}

/// Reads the cap from a command parameter.
pub fn parse(value: &serde_json::Value) -> Result<Option<u32>, String> {
    if value.is_null() {
        return Ok(None);
    }
    // JSON integers wider than u64 can arrive as floating-point values.
    if value.as_f64().is_some_and(|n| !(1.0..=f64::from(MOST_MIB)).contains(&n)) {
        return Err(range_error());
    }
    value.as_u64().and_then(|n| u32::try_from(n).ok()).map(Some).ok_or_else(|| "mib must be a whole number or null".into())
}

fn range_error() -> String {
    format!("expected a whole number from 1 to {MOST_MIB} MiB")
}

/// Whether this platform accepts the explicit cap in MiB.
pub fn valid(cap_mib: u32) -> bool {
    (1..=MOST_MIB).contains(&cap_mib)
}

/// The feature bytes a whole read may hold now.
pub fn bytes() -> u64 {
    let ceiling = setting().map_or(super::MAX_READ_BYTES, |n| u64::from(n) << 20);
    let fallback = ceiling.min(super::MAX_READ_BYTES);
    if memory::physical().is_none() {
        return fallback;
    }
    let ceiling = usize::try_from(ceiling).unwrap_or(usize::MAX);
    memory::planned((256 << 20).min(ceiling), ceiling, 1) as u64
}
