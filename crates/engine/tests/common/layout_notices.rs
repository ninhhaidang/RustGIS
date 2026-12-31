//! Notice filters shared by layout tests.

use super::Session;

/// What a legend says about its box since `mark`, its notices only.
pub fn legend_said(s: &Session, mark: u64) -> Vec<String> {
    s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|n| n.starts_with("the legend")).collect()
}
