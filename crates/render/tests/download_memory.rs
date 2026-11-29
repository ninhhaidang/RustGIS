//! The memory a downloaded picture or document takes: neither a second copy of the picture's
//! pixels nor a file past its room is built before the limit refuses it. A test binary of its
//! own, as the peak it reads is the whole process's.
#![cfg(target_os = "linux")]

use rustgis_data::capped::Limit;
use rustgis_render::{Pixmap, pdf, png};

/// The pixels along a side of the picture: 16 MiB of them.
const SIDE: u32 = 2048;
/// The pages of the document, each the picture.
const PAGES: usize = 4;
/// The room each file is held to.
const ROOM: usize = 1 << 20;
/// The most the peak may grow while a file is refused: half the picture's pixels.
const MOST: u64 = 8 << 20;

/// The most memory this process has held since the peak was last reset, in bytes.
fn peak_bytes() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find_map(|l| l.strip_prefix("VmHWM:")).unwrap();
    line.trim().trim_end_matches("kB").trim().parse::<u64>().unwrap() * 1024
}

/// How far `run` takes the peak past what is held as it starts.
fn growth(run: impl FnOnce()) -> u64 {
    // Linux sets the peak back to what is held now.
    std::fs::write("/proc/self/clear_refs", "5").unwrap();
    let before = peak_bytes();
    run();
    peak_bytes().saturating_sub(before)
}

#[test]
fn a_picture_or_document_past_its_room_is_not_built_for_it() {
    // Opaque noise, which hardly compresses.
    let mut picture = Pixmap::new(SIDE, SIDE).unwrap();
    let mut state = 7u32;
    for (i, byte) in picture.data_mut().iter_mut().enumerate() {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *byte = if i % 4 == 3 { 255 } else { (state >> 24) as u8 };
    }
    let mut over = Vec::new();
    let grew = growth(|| {
        let limit = Limit::new(ROOM);
        assert!(png::within(&picture, &limit).is_err() && limit.passed());
    });
    if grew >= MOST {
        over.push(format!("a PNG: the peak grew {} MiB", grew >> 20));
    }

    let pages: Vec<pdf::Page> = (0..PAGES).map(|_| pdf::Page::new(&picture, 210.0, 297.0)).collect();
    drop(picture);
    assert!(pages.iter().map(pdf::Page::len).sum::<usize>() > 4 * MOST as usize);
    let grew = growth(|| {
        let limit = Limit::new(ROOM);
        assert!(pdf::write_within(&pages, "Large", &limit).is_err() && limit.passed());
    });
    if grew >= MOST {
        over.push(format!("a PDF: the peak grew {} MiB", grew >> 20));
    }
    assert!(over.is_empty(), "{over:#?}");
}
