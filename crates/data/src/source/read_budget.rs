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

/// The least a whole read gets on the desktop while the memory is known, unless a smaller cap is set.
const FLOOR: u64 = 256 << 20;

/// The feature bytes a whole read may hold now.
///
/// Automatic plans as other limits do ([`memory::planned`]): a quarter of the memory, from 256 MiB
/// up to [`super::MAX_READ_BYTES`], or that ceiling when the memory isn't known. A cap the user set
/// is honored up to [`memory::room`]: three-quarters of the memory less what RustGIS holds, and no
/// more than what is free less a margin, as an edit's copy is (#2431). The quarter left over is
/// for drawing and the window. [`lowered`] says when that is less than the cap. With the memory
/// unknown, the cap holds up to [`super::MAX_READ_BYTES`], the most Automatic gives there. Either
/// way a cap of 256 MiB or less is never lowered.
pub fn bytes() -> u64 {
    match setting() {
        None if memory::physical().is_none() => super::MAX_READ_BYTES,
        None => {
            let ceiling = usize::try_from(super::MAX_READ_BYTES).unwrap_or(usize::MAX);
            memory::planned(FLOOR as usize, ceiling, 1) as u64
        }
        Some(mib) => explicit(u64::from(mib) << 20, memory::room_now()),
    }
}

/// A whole read's budget, held while it runs ([`reserve`]).
pub struct Reserved {
    bytes: u64,
    cap: Option<u64>,
    _holding: Option<memory::Holding>,
}

impl Reserved {
    /// The feature bytes the read may hold.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// The cap set when the read started, in bytes; `None` for Automatic.
    pub fn cap(&self) -> Option<u64> {
        self.cap
    }
}

/// [`bytes`] for a whole read starting now, kept until the read ends. A set cap reserves its room
/// meanwhile, so a second read with a set cap starting before this one ends plans for what is
/// left, not for the same three-quarters (Automatic's quarter already leaves room for a second).
pub fn reserve() -> Reserved {
    if let Some(bytes) = TEST_BYTES.with(std::cell::Cell::get) {
        return Reserved { bytes, cap: None, _holding: None };
    }
    let Some(mib) = setting() else { return Reserved { bytes: bytes(), cap: None, _holding: None } };
    let cap = u64::from(mib) << 20;
    match memory::Holding::reserve_room(|room| explicit(cap, Some(room))) {
        Some((holding, bytes)) => Reserved { bytes, cap: Some(cap), _holding: Some(holding) },
        None => Reserved { bytes: explicit(cap, None), cap: Some(cap), _holding: None },
    }
}

thread_local! {
    /// The budget [`reserve`] gives on this thread in a test ([`with_bytes_for_test`]).
    static TEST_BYTES: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Runs `f` with [`reserve`] giving `bytes` on this thread, as a smaller computer would. For tests,
/// here and in the crates above.
#[doc(hidden)]
pub fn with_bytes_for_test<T>(bytes: u64, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<u64>);
    impl Drop for Restore {
        fn drop(&mut self) {
            TEST_BYTES.with(|b| b.set(self.0));
        }
    }
    let _restore = Restore(TEST_BYTES.with(|b| b.replace(Some(bytes))));
    f()
}

/// A set cap of `cap` bytes with `room` bytes to plan for (`None`: memory not known).
fn explicit(cap: u64, room: Option<u64>) -> u64 {
    match room {
        Some(room) => cap.min(room.max(FLOOR.min(cap))),
        None => cap.min(super::MAX_READ_BYTES),
    }
}

/// The cap set and the smaller budget the memory allows now, when a set cap can't be given in
/// full; `None` for Automatic or a cap given in full.
pub fn lowered() -> Option<(u64, u64)> {
    let cap = u64::from(setting()?) << 20;
    let budget = bytes();
    (budget < cap).then_some((cap, budget))
}

/// What to tell the user when a set cap can't be given in full ([`lowered`]).
pub fn lowered_note() -> Option<String> {
    lowered().map(|(cap, budget)| note(cap, budget, memory::physical().is_some()))
}

fn note(cap: u64, budget: u64, known: bool) -> String {
    let why = if known {
        "three-quarters of its memory less what RustGIS holds, and no more than is free"
    } else {
        "the most RustGIS plans for when it can't tell how much memory the computer has"
    };
    format!(
        "The whole-read memory cap of {} MiB is more than this computer can give now, so whole reads get {} MiB: {why}.",
        cap >> 20,
        budget >> 20
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1 << 20;

    #[test]
    fn a_set_cap_is_honored_up_to_the_room() {
        // A 3 GiB computer holding nothing has 2,304 MiB of room: a 3,072 MiB cap gets that,
        // not the quarter (768 MiB) Automatic plans for.
        assert_eq!(explicit(3072 * MIB, Some(2304 * MIB)), 2304 * MIB);
        assert_eq!(explicit(1024 * MIB, Some(2304 * MIB)), 1024 * MIB, "a cap within the room holds");
        assert_eq!(explicit(3072 * MIB, None), 3072 * MIB, "memory not known: the cap");
        assert_eq!(explicit(8192 * MIB, None), super::super::MAX_READ_BYTES, "up to the 4 GiB fallback");
        assert_eq!(explicit(3072 * MIB, Some(0)), FLOOR, "no room left: the floor");
        assert_eq!(explicit(MIB, Some(0)), MIB, "a cap below the floor holds");
    }

    #[test]
    fn the_note_names_the_cap_and_the_budget() {
        let text = note(3072 * MIB, 2304 * MIB + 5, true);
        assert!(text.contains("cap of 3072 MiB") && text.contains("get 2304 MiB") && text.contains("three-quarters"), "{text}");
        assert!(note(8192 * MIB, 4096 * MIB, false).contains("can't tell how much memory"));
    }
}
