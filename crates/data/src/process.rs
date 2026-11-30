//! Reading what a program started on the desktop prints, within a limit.

/// The most of a program's standard output, and of its standard error, that is kept.
pub const PIPE_LIMIT: u64 = 64 << 20;

/// What ends a program's messages cut at their limit ([`marked_cut`]).
pub const CUT: &[u8] = b"\n(cut)";

/// `text` kept to `limit` bytes and ended with [`CUT`] when `cut`: for messages that are only
/// shown, so a cut is said rather than refused.
pub fn marked_cut(mut text: Vec<u8>, cut: bool, limit: u64) -> Vec<u8> {
    if cut {
        text.truncate(usize::try_from(limit).unwrap_or(usize::MAX).saturating_sub(CUT.len()));
        text.extend_from_slice(CUT);
    }
    text
}

/// Reads `pipe` to its end on a thread of its own, keeping its first `limit` bytes and reading
/// the rest into the void, so a program that prints without end can't fill the memory, and
/// can't block on a full pipe either. The thread answers the bytes kept and whether any were
/// left out (or a read failed partway); a thread the system refuses is the error.
pub fn drain_bounded(
    mut pipe: impl std::io::Read + Send + 'static,
    limit: u64,
) -> std::io::Result<std::thread::JoinHandle<(Vec<u8>, bool)>> {
    use std::io::Read as _;
    std::thread::Builder::new().spawn(move || {
        let mut buf = Vec::new();
        let read = pipe.by_ref().take(limit).read_to_end(&mut buf);
        let rest = std::io::copy(&mut pipe, &mut std::io::sink());
        // A pipe that fails partway counts as cut: what was kept may not be all it held.
        (buf, read.is_err() || !matches!(rest, Ok(0)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Exactly the limit is kept whole and said uncut; one byte more is cut to the limit and said.
    #[test]
    fn a_pipe_is_kept_to_its_limit_and_says_when_cut() {
        let (kept, cut) = drain_bounded(std::io::Cursor::new(vec![7u8; 10]), 10).unwrap().join().unwrap();
        assert_eq!((kept.len(), cut), (10, false));
        let (kept, cut) = drain_bounded(std::io::Cursor::new(vec![7u8; 11]), 10).unwrap().join().unwrap();
        assert_eq!((kept.len(), cut), (10, true));
        assert_eq!(marked_cut(kept.clone(), false, 10), kept);
        let marked = marked_cut(kept, true, 10);
        assert!(marked.len() == 10 && marked.ends_with(CUT), "{marked:?}");
    }
}
