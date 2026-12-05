use rustgis_assistant::framing::{Error, Oversize, read_message};
use std::cell::{Cell, RefCell};
use std::future::Future;
use std::io::Write;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// How many replies can wait for a client that has stopped reading before the server waits too.
const REPLIES_HELD: usize = 16;
/// And how many bytes of them (a map snapshot alone can run to megabytes); a larger reply waits
/// until it is the only one queued.
const BYTES_HELD: u32 = 32 << 20;
/// How long, after the save, the replies still queued may take to reach the client.
const DRAIN: Duration = Duration::from_secs(5);
/// How long a reply may wait for room before the server takes the client as stalled, saves and
/// stops (it can't otherwise see the client's end of input, queued behind the unread requests).
const STALL: Duration = Duration::from_secs(30);

/// The server's input and output when it must save on the way out: `read` waits for framed stdin
/// or a stop, and `write` hands each reply to a writer thread, so a client that stops reading
/// can't hold the server in a write where it never sees the stop. A stop is a shutdown signal,
/// or the writer ending because a reply couldn't be written (the client hung up); after one,
/// `read` reports end of input and `write` fails, so the server saves and exits. The replies held
/// for a client that stops reading are bounded in number and bytes; past either the server waits
/// for room or a stop, for up to `STALL`. After the save, `finish` lets the writer deliver the
/// replies still queued, for up to `DRAIN`, unless a shutdown signal came first or comes
/// meanwhile, and says on stderr how many replies were never delivered. A stop that comes while a
/// request runs takes effect when it returns (the project isn't saved half changed); its reply is
/// then refused and counted. Both threads may still be
/// blocked when the main thread exits, so they are detached.
#[expect(clippy::type_complexity, reason = "three closures that share one runtime and one set of signal streams")]
pub(super) fn interruptible_io() -> Result<(impl FnMut() -> Result<Option<String>, Error>, impl FnMut(&str) -> bool, impl FnOnce()), String>
{
    let setup_error = |error| format!("mcp --save: could not set up shutdown handling: {error}");
    let runtime = tokio::runtime::Builder::new_current_thread().enable_io().enable_time().build().map_err(setup_error)?;
    let signals = {
        let _enter = runtime.enter();
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            [signal(SignalKind::terminate()).map_err(setup_error)?, signal(SignalKind::interrupt()).map_err(setup_error)?]
        }
        #[cfg(windows)]
        {
            [tokio::signal::windows::ctrl_c().map_err(setup_error)?]
        }
    };
    let (send, mut receive) = tokio::sync::mpsc::channel(1);
    let (reply, mut replies) = tokio::sync::mpsc::channel::<(String, OwnedSemaphorePermit)>(REPLIES_HELD);
    let bytes = Arc::new(Semaphore::new(usize::try_from(BYTES_HELD).unwrap_or(usize::MAX)));
    // Closed when the writer thread ends: every queued reply written, or the client gone.
    let (writing, mut written) = tokio::sync::oneshot::channel::<()>();
    let delivered = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&delivered);
    std::thread::Builder::new()
        .name("mcp-stdout".into())
        .spawn(move || {
            let _writing = writing;
            // Each reply's share of the byte budget is given back once it is written. stdout is
            // locked per reply, so a stray write elsewhere waits a reply, not the writer's life.
            while let Some((reply, _bytes)) = replies.blocking_recv() {
                let mut stdout = std::io::stdout().lock();
                if writeln!(stdout, "{reply}").and_then(|()| stdout.flush()).is_err() {
                    break;
                }
                counted.fetch_add(1, Ordering::Relaxed);
            }
        })
        .map_err(setup_error)?;
    std::thread::Builder::new()
        .name("mcp-stdin".into())
        .spawn(move || {
            let mut stdin = std::io::stdin().lock();
            loop {
                let message = read_message(&mut stdin, Oversize::Skip);
                let eof = matches!(message, Ok(None));
                if send.blocking_send(message).is_err() || eof {
                    break;
                }
            }
        })
        .map_err(setup_error)?;

    let runtime = Rc::new(runtime);
    let signals = Rc::new(RefCell::new(signals));
    let signalled = Rc::new(Cell::new(false));
    // A shutdown signal has arrived (it takes priority over queued input and pending replies).
    let stop_signal = {
        let (signals, signalled) = (Rc::clone(&signals), Rc::clone(&signalled));
        move |cx: &mut Context<'_>| {
            if signals.borrow_mut().iter_mut().any(|signal| signal.poll_recv(cx).is_ready()) {
                signalled.set(true);
            }
            signalled.get()
        }
    };
    // The writer thread has ended: remembered, since a finished receiver isn't polled again.
    let writer_ended = Rc::new(Cell::new(false));
    let written = Rc::new(RefCell::new(move |cx: &mut Context<'_>| Pin::new(&mut written).poll(cx).is_ready()));
    let writer_gone = {
        let writer_ended = Rc::clone(&writer_ended);
        move |cx: &mut Context<'_>| {
            if !writer_ended.get() && (written.borrow_mut())(cx) {
                writer_ended.set(true);
            }
            writer_ended.get()
        }
    };
    let stopped = {
        let (stop_signal, writer_gone) = (stop_signal.clone(), writer_gone.clone());
        move |cx: &mut Context<'_>| stop_signal(cx) || writer_gone(cx)
    };
    let reply = Rc::new(RefCell::new(Some(reply)));
    let (sent, refused) = (Rc::new(Cell::new(0_usize)), Rc::new(Cell::new(0_usize)));
    let write = {
        let (runtime, stopped, reply, sent, refused) =
            (Rc::clone(&runtime), stopped.clone(), Rc::clone(&reply), Rc::clone(&sent), Rc::clone(&refused));
        move |line: &str| {
            let Some(sender) = reply.borrow().clone() else { return false };
            let size = u32::try_from(line.len()).unwrap_or(u32::MAX).clamp(1, BYTES_HELD);
            let handed = runtime.block_on(async {
                // Built inside the runtime: its timer needs one.
                tokio::time::timeout(STALL, async {
                    let Some(Ok(share)) = until_stopped(&stopped, Arc::clone(&bytes).acquire_many_owned(size)).await else {
                        return false;
                    };
                    let Some(Ok(room)) = until_stopped(&stopped, sender.reserve()).await else { return false };
                    room.send((line.to_string(), share));
                    true
                })
                .await
            });
            match handed {
                Ok(true) => {
                    sent.set(sent.get() + 1);
                    true
                }
                Ok(false) => {
                    // Refused because of a stop: counted with the replies never delivered.
                    refused.set(refused.get() + 1);
                    false
                }
                Err(_) => {
                    refused.set(refused.get() + 1);
                    eprintln!("rustgis-cli: the client hasn't read a reply in {} s; stopping", STALL.as_secs());
                    false
                }
            }
        }
    };
    let read = {
        let (runtime, stopped) = (Rc::clone(&runtime), stopped.clone());
        move || {
            runtime.block_on(std::future::poll_fn(|cx| {
                // The session stays on the calling thread.
                if stopped(cx) {
                    return Poll::Ready(Ok(None));
                }
                receive.poll_recv(cx).map(|message| message.unwrap_or(Ok(None)))
            }))
        }
    };
    let finish = move || {
        // No more replies: the writer ends once it has written those queued.
        drop(reply.borrow_mut().take());
        if !signalled.get() {
            let ended = std::future::poll_fn(|cx| if writer_gone(cx) { Poll::Ready(()) } else { Poll::Pending });
            runtime.block_on(async {
                let _ = tokio::time::timeout(DRAIN, until_stopped(&stop_signal, ended)).await;
            });
        }
        let lost = sent.get().saturating_sub(delivered.load(Ordering::Relaxed)) + refused.get();
        if lost > 0 {
            eprintln!("rustgis-cli: {lost} replies were not delivered");
        }
    };
    Ok((read, write, finish))
}

/// `work`, unless a stop comes first (`None`).
async fn until_stopped<T>(stopped: &impl Fn(&mut Context<'_>) -> bool, work: impl Future<Output = T>) -> Option<T> {
    let mut work = std::pin::pin!(work);
    std::future::poll_fn(|cx| if stopped(cx) { Poll::Ready(None) } else { work.as_mut().poll(cx).map(Some) }).await
}
