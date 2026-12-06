//! The memory cap of a complete chunked feature read. The setting is process-wide, like the
//! thread count, and a read takes its budget once as it starts.

use std::sync::atomic::{AtomicU32, Ordering};

use crate::memory;

/// The largest setting in MiB. In the browser leave room in WebAssembly memory for decoding,
/// drawing and the rest of the project by keeping the existing 1 GiB ceiling.
pub const MOST_MIB: u32 = if cfg!(target_arch = "wasm32") { 1024 } else { (usize::MAX >> 20) as u32 };

/// Zero selects Automatic.
static CAP_MIB: AtomicU32 = AtomicU32::new(0);

/// The configured cap in MiB, or Automatic.
pub fn setting() -> Option<u32> {
    Some(CAP_MIB.load(Ordering::Relaxed)).filter(|n| *n > 0)
}

/// Sets the cap for the next whole read. An invalid setting leaves the cap as it was.
pub fn set(cap_mib: Option<u32>) -> Result<(), String> {
    let setting = cap_mib.unwrap_or(0);
    if cap_mib.is_some() && !valid(setting) {
        return Err(format!("expected a whole number from 1 to {MOST_MIB} MiB"));
    }
    CAP_MIB.store(setting, Ordering::Relaxed);
    Ok(())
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
