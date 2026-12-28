//! A small, bounded set of clients of one database server, shared by the layers read from it
//! (desktop only).
//!
//! A layer takes a client for one statement or one transaction and gives it back: layers of the
//! same server read side by side, up to the pool's size, instead of waiting in line behind the
//! slowest one. A client is only made when none is free and the pool has room. When the server
//! refuses one beyond those open (its connection limit, a moment's failure), the reads wait for
//! the clients there are, and no other is tried for [`HOLD_BACK`] while one of them is out (once
//! every client has come back and none is free, the next read connects again).

use crate::Result;
use std::sync::{Condvar, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

/// The most clients a read-only pool holds, whatever the thread count: each is a connection the
/// server counts against its limit.
pub const MOST_CLIENTS: usize = 4;

/// How often a read waiting for a free client looks at Cancel.
const WAIT_STEP: Duration = Duration::from_millis(100);

/// How long after a refused connection the pool keeps to the clients it has.
pub const HOLD_BACK: Duration = Duration::from_secs(30);

/// A client that can tell when its connection has closed.
pub trait Client {
    fn is_closed(&self) -> bool;
}

/// The clients not in use, how many are out (in use, or being connected), and until when no
/// other is made after one was refused.
pub(super) struct Slots<C> {
    idle: Vec<C>,
    out: usize,
    held_back: Option<Instant>,
}

/// A bounded pool of clients.
pub struct Pool<C> {
    slots: Mutex<Slots<C>>,
    freed: Condvar,
    most: usize,
}

impl<C: Client> Pool<C> {
    /// A pool of at most `most` clients (at least one), starting with `first` when given.
    pub fn new(most: usize, first: Option<C>) -> Self {
        Pool {
            slots: Mutex::new(Slots { idle: first.into_iter().collect(), out: 0, held_back: None }),
            freed: Condvar::new(),
            most: most.max(1),
        }
    }

    /// The size for a pool of read-only clients: the thread count, at most [`MOST_CLIENTS`].
    pub fn read_size() -> usize {
        crate::threads::max().clamp(1, MOST_CLIENTS)
    }

    /// The most clients it holds.
    pub(super) fn most(&self) -> usize {
        self.most
    }

    /// How many clients are currently leased or being connected.
    #[cfg(test)]
    pub(super) fn out(&self) -> usize {
        self.lock().out
    }

    /// The pool's own lock (a test holds it to show it isn't waited for).
    pub(super) fn lock(&self) -> MutexGuard<'_, Slots<C>> {
        self.slots.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether it has a client that may still be open: one in use (or being connected) counts,
    /// without waiting for the pool's lock.
    pub fn has_open(&self) -> bool {
        let open = |s: &Slots<C>| s.out > 0 || s.idle.iter().any(|c| !c.is_closed());
        match self.slots.try_lock() {
            Ok(s) => open(&s),
            // Another thread is taking or giving back a client: it has one.
            Err(TryLockError::WouldBlock) => true,
            Err(TryLockError::Poisoned(e)) => open(&e.into_inner()),
        }
    }

    /// Takes a client: a free one, else a new one from `connect` while the pool has room, else
    /// the next one given back. Waiting looks at Cancel ([`crate::progress::check`]). A refused
    /// `connect` is the error only when the pool has no other client; otherwise the read waits
    /// for one of those, and the pool makes no other for [`HOLD_BACK`].
    pub fn take(&self, connect: impl Fn() -> Result<C>) -> Result<Lease<'_, C>> {
        let mut slots = self.lock();
        loop {
            // A client whose connection closed while it was idle (an idle timeout, a server
            // restart) isn't handed out: its slot is free for a new one.
            slots.idle.retain(|c| !c.is_closed());
            if let Some(client) = slots.idle.pop() {
                slots.out += 1;
                return Ok(Lease { pool: self, client: Some(client), counted: true });
            }
            let held = slots.held_back.is_some_and(|until| Instant::now() < until) && slots.out > 0;
            if slots.out < self.most && !held {
                slots.out += 1;
                drop(slots);
                // Gives the slot back however connecting ends, a panic included.
                let mut lease = Lease { pool: self, client: None, counted: true };
                // Connecting can take as long as its timeout: other layers don't wait for it.
                match connect() {
                    Ok(client) => {
                        lease.client = Some(client);
                        return Ok(lease);
                    }
                    Err(e) => {
                        // The slot is given back and the hold-back set at once, so no other read
                        // connects in between.
                        slots = self.lock();
                        lease.counted = false;
                        slots.out = slots.out.saturating_sub(1);
                        if slots.out == 0 && slots.idle.is_empty() {
                            drop(slots);
                            self.freed.notify_one();
                            return Err(e);
                        }
                        slots.held_back = Some(Instant::now() + HOLD_BACK);
                        continue;
                    }
                }
            }
            let waited = match self.freed.wait_timeout(slots, WAIT_STEP) {
                Ok((guard, _)) => guard,
                Err(poisoned) => poisoned.into_inner().0,
            };
            // Cancel is looked at without the pool's lock held.
            drop(waited);
            crate::progress::check()?;
            slots = self.lock();
        }
    }
}

/// A client taken from a [`Pool`], given back when dropped: kept for the next read while its
/// connection is open, else its slot freed. `client` is `None` after one that closed is let go.
pub struct Lease<'a, C: Client> {
    pool: &'a Pool<C>,
    pub(super) client: Option<C>,
    /// Whether it still holds its slot in `out` (a refused connect gives it back itself).
    counted: bool,
}

impl<C: Client> Drop for Lease<'_, C> {
    fn drop(&mut self) {
        if !self.counted {
            return;
        }
        let mut slots = self.pool.lock();
        slots.out = slots.out.saturating_sub(1);
        if let Some(c) = self.client.take().filter(|c| !c.is_closed()) {
            slots.idle.push(c);
        }
        drop(slots);
        self.pool.freed.notify_one();
    }
}

/// The next connection to a fake server's `listener`, if one comes within `timeout`.
#[cfg(test)]
pub(super) fn accepted_within(listener: &std::net::TcpListener, timeout: Duration) -> Option<std::net::TcpStream> {
    listener.set_nonblocking(true).ok()?;
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false).ok()?;
                stream.set_read_timeout(Some(timeout)).ok()?;
                return Some(stream);
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(5)); // test-wait: poll nonblocking accept until deadline
            }
            Err(_) => return None,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// A client whose connection closes when told.
    struct Fake {
        n: usize,
        closed: Arc<AtomicBool>,
    }

    impl Client for Fake {
        fn is_closed(&self) -> bool {
            self.closed.load(Ordering::Acquire)
        }
    }

    /// A `connect` that counts what it made, and refuses once `refuse_from` were made.
    struct Server {
        made: AtomicUsize,
        refuse_from: usize,
        closed: Arc<AtomicBool>,
    }

    impl Server {
        fn new(refuse_from: usize) -> Self {
            Server { made: AtomicUsize::new(0), refuse_from, closed: Arc::new(AtomicBool::new(false)) }
        }

        fn connect(&self) -> Result<Fake> {
            let n = self.made.load(Ordering::Acquire);
            if n >= self.refuse_from {
                return Err(crate::DataError::Format("too many connections".into()));
            }
            self.made.store(n + 1, Ordering::Release);
            Ok(Fake { n, closed: self.closed.clone() })
        }

        fn made(&self) -> usize {
            self.made.load(Ordering::Acquire)
        }
    }

    #[test]
    fn a_client_given_back_is_taken_again() {
        let server = Server::new(usize::MAX);
        let pool = Pool::new(3, None);
        for _ in 0..5 {
            let lease = pool.take(|| server.connect()).unwrap();
            assert_eq!(lease.client.as_ref().map(|c| c.n), Some(0));
        }
        assert_eq!(server.made(), 1);
    }

    #[test]
    fn the_first_client_is_used_before_connecting() {
        let server = Server::new(usize::MAX);
        let pool = Pool::new(2, Some(Fake { n: 99, closed: server.closed.clone() }));
        assert_eq!(pool.take(|| server.connect()).unwrap().client.as_ref().map(|c| c.n), Some(99));
        assert_eq!(server.made(), 0);
    }

    #[test]
    fn clients_side_by_side_up_to_the_size_then_wait() {
        let server = Server::new(usize::MAX);
        let pool = Pool::new(2, None);
        let a = pool.take(|| server.connect()).unwrap();
        let b = pool.take(|| server.connect()).unwrap();
        assert_eq!(server.made(), 2);
        assert!(pool.has_open());
        let taken = AtomicBool::new(false);
        std::thread::scope(|s| {
            let waiter = std::thread::Builder::new()
                .spawn_scoped(s, || {
                    let c = pool.take(|| server.connect()).unwrap();
                    taken.store(true, Ordering::Release);
                    c.client.as_ref().map(|c| c.n)
                })
                .unwrap();
            std::thread::sleep(Duration::from_millis(300)); // test-wait: nothing signals a thread that is rightly still blocked
            assert!(!taken.load(Ordering::Acquire), "a third client was handed out by a pool of two");
            drop(a);
            assert_eq!(waiter.join().unwrap(), Some(0));
        });
        drop(b);
        // Never more than two were made.
        assert_eq!(server.made(), 2);
    }

    #[test]
    fn a_closed_client_is_replaced() {
        let server = Server::new(usize::MAX);
        // Closed while idle (an idle timeout): not handed out, and its slot connects again.
        let pool = Pool::new(1, Some(Fake { n: 99, closed: Arc::new(AtomicBool::new(true)) }));
        assert!(!pool.has_open());
        assert_eq!(pool.take(|| server.connect()).unwrap().client.as_ref().map(|c| c.n), Some(0));
        // Let go after it closed in use: the slot is free for a new one.
        let mut lease = pool.take(|| server.connect()).unwrap();
        lease.client = None;
        drop(lease);
        assert_eq!(pool.take(|| server.connect()).unwrap().client.as_ref().map(|c| c.n), Some(1));
        assert_eq!(server.made(), 2);
    }

    #[test]
    fn a_refused_extra_client_waits_for_the_clients_there_are() {
        let server = Server::new(1);
        let pool = Pool::new(4, None);
        let a = pool.take(|| server.connect()).unwrap();
        let (refused, told) = std::sync::mpsc::channel();
        let connect = || {
            let r = server.connect();
            if r.is_err() {
                let _ = refused.send(());
            }
            r
        };
        std::thread::scope(|s| {
            let waiter =
                std::thread::Builder::new().spawn_scoped(s, || pool.take(connect).map(|c| c.client.as_ref().map(|c| c.n))).unwrap();
            // Refused a second client, it waits for the first rather than failing.
            told.recv().unwrap();
            drop(a);
            assert_eq!(waiter.join().unwrap().unwrap(), Some(0));
        });
        // Held back: a read while the one client is out waits for it instead of connecting again,
        // and stops waiting at Cancel.
        let _a = pool.take(|| server.connect()).unwrap();
        assert!(pool.lock().held_back.is_some_and(|until| Instant::now() < until));
        let tries = AtomicUsize::new(0);
        let probe = Arc::new(crate::progress::tests::Counted { cancel: AtomicBool::new(true), ..Default::default() });
        let waited = {
            let _cancel = crate::progress::install(Some(probe));
            pool.take(|| {
                tries.fetch_add(1, Ordering::AcqRel);
                server.connect()
            })
            .err()
        };
        assert!(matches!(waited, Some(crate::DataError::Cancelled)));
        assert_eq!(tries.load(Ordering::Acquire), 0);
        assert_eq!(server.made(), 1);
    }

    #[test]
    fn a_refused_only_client_is_the_error() {
        let server = Server::new(0);
        let pool: Pool<Fake> = Pool::new(4, None);
        let e = pool.take(|| server.connect()).err().map(|e| e.to_string());
        assert!(e.is_some_and(|e| e.contains("too many connections")));
        assert!(!pool.has_open());
    }
}
