//! Cooperative cancellation, so Ctrl+C stops a harvest instead of killing it.
//!
//! A harvest is a long sequence of subprocess calls and queued writes, and the
//! queue holds up to 200 of the latter. A default Ctrl+C terminates the process
//! outright, which takes that queue with it: whatever was buffered is lost,
//! the in-flight yt-dlp child dies with it, and an interrupted v3 run leaves
//! a resume token that points past pages which were never written. None of
//! that is recoverable by re-running, and none of it is what pressing Ctrl+C
//! should mean for a process that is 40 minutes into a job.
//!
//! So the first Ctrl+C asks for cancellation and the run winds itself down:
//! no new yt-dlp call starts, the one in flight is dropped (the child is
//! killed, because it is spawned `kill_on_drop`), the queue is drained, and the
//! run reports what it did not finish. The second Ctrl+C gives up on the
//! graceful path and exits, because a process that cannot be interrupted is
//! exactly the failure mode this module exists to prevent.

use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use tokio::sync::watch;

/// Set once a cancellation has been requested. Checked at the points where the
/// run can still stop cleanly.
static CANCELLED: AtomicBool = AtomicBool::new(false);

/// How many signals have arrived. The first asks, the second insists.
static SIGNALS: AtomicU8 = AtomicU8::new(0);

/// Exit code for a run stopped by Ctrl+C.
///
/// 130 is the shell convention for "terminated by SIGINT", and the run really
/// was - it just got to clean up first. Anything non-zero keeps a scripted
/// harvest from reporting success it did not achieve.
pub const EXIT_CODE_INTERRUPTED: i32 = 130;

/// Wakes anyone awaiting [`cancelled`].
///
/// A watch channel rather than a `Notify`, because `Notify` drops a
/// notification sent between the flag check and the wait - exactly the window
/// a Ctrl+C lands in, and one that would hang the run it was meant to stop.
static WAKE: LazyLock<watch::Sender<bool>> = LazyLock::new(|| {
    let (tx, _) = watch::channel(false);
    tx
});

/// Whether a cancellation has been requested.
///
/// Cheap enough to call per video, which is the whole point: the alternative is
/// a poll interval long enough to be noticed by the person watching.
pub fn is_cancelled() -> bool {
    CANCELLED.load(Ordering::Relaxed)
}

/// Resolves as soon as a cancellation has been requested, immediately if one
/// already has.
///
/// Used to abandon an in-flight subprocess call rather than waiting out its
/// timeout - up to 120s of a person watching a terminal that will not respond.
pub async fn cancelled() {
    let mut rx = WAKE.subscribe();
    if *rx.borrow_and_update() {
        return;
    }
    // The sender is held for the life of the process, so this only returns
    // when the value actually changes.
    let _ = rx.changed().await;
}

/// One registration for Ctrl+C, reused for every signal.
///
/// The per-platform constructors are the ones that hand back a listener rather
/// than a single future, which is what makes looping without a registration
/// gap possible. `tokio::signal::ctrl_c()` is the cross-platform one-shot form:
/// it re-registers on every call, so two signals in quick succession can be
/// coalesced into one - a Ctrl+C that appears never to have happened.
enum Interrupt {
    #[cfg(windows)]
    Windows(tokio::signal::windows::CtrlC),
    #[cfg(unix)]
    Unix(tokio::signal::unix::Signal),
}

impl Interrupt {
    fn new() -> std::io::Result<Self> {
        #[cfg(windows)]
        {
            Ok(Self::Windows(tokio::signal::windows::ctrl_c()?))
        }
        #[cfg(unix)]
        {
            Ok(Self::Unix(tokio::signal::unix::signal(
                tokio::signal::unix::SignalKind::interrupt(),
            )?))
        }
    }

    async fn recv(&mut self) {
        match self {
            #[cfg(windows)]
            Self::Windows(ctrl_c) => {
                ctrl_c.recv().await;
            }
            #[cfg(unix)]
            Self::Unix(signal) => {
                signal.recv().await;
            }
        }
    }
}

/// Installs the Ctrl+C listener. Returns immediately.
///
/// The returned handle is not needed: the listener runs for the life of the
/// process, and cancelling is the one thing it must outlive.
pub fn install() {
    tokio::spawn(async move {
        // One listener, looped on. Creating a fresh registration per signal
        // would leave a window between registrations in which the next one is
        // missed.
        let mut ctrl_c = match Interrupt::new() {
            Ok(ctrl_c) => ctrl_c,
            Err(e) => {
                // No handler could be installed, so nothing will ever set the
                // flag. Carrying on is better than exiting: the harvest then
                // behaves exactly as it did before this module existed.
                eprintln!("[cancel] could not listen for Ctrl+C ({e}); it will not stop a harvest");
                return;
            }
        };

        loop {
            ctrl_c.recv().await;

            if SIGNALS.fetch_add(1, Ordering::Relaxed) == 0 {
                CANCELLED.store(true, Ordering::SeqCst);
                let _ = WAKE.send(true);
                eprintln!(
                    "[cancel] stopping after the current step - press Ctrl+C again to quit now"
                );
            } else {
                eprintln!("[cancel] second Ctrl+C - exiting now, queued writes are lost");
                // The queue is deliberately abandoned: a second Ctrl+C is a
                // refusal to wait, and a slow drain would honour nothing.
                std::process::exit(EXIT_CODE_INTERRUPTED);
            }
        }
    });
}
