//! Process-wide settings with a write generation for conditional startup rollback.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

/// The previous setting, its generation and the generation of the new write.
pub type SettingWrite = (Option<u32>, u64, u64);

pub(crate) struct ProcessSetting {
    value: AtomicU32,
    generation: Mutex<u64>,
}

impl ProcessSetting {
    pub(crate) const fn new() -> Self {
        Self { value: AtomicU32::new(0), generation: Mutex::new(0) }
    }

    pub(crate) fn get(&self) -> Option<u32> {
        Some(self.value.load(Ordering::Relaxed)).filter(|&value| value != 0)
    }

    /// Serialize the generation check with the write. Accessors that only need the setting
    /// read the atomic value, without taking the writer lock.
    pub(crate) fn write(&self, value: Option<u32>, expected: Option<u64>) -> Option<SettingWrite> {
        let mut generation = self.generation.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let before = *generation;
        if expected.is_some_and(|expected| expected != before) {
            return None;
        }
        let previous = self.get();
        self.value.store(value.unwrap_or(0), Ordering::Relaxed);
        *generation = before.wrapping_add(1);
        Some((previous, before, *generation))
    }
}
