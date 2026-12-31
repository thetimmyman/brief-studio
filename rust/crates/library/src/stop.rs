//! Ctrl+C, and the system's request to stop.

use std::io::{self, Write};
use std::process;
use std::sync::mpsc;
use std::thread;

use studio::runner::request_stop;

/// What shells report for a program stopped with Ctrl+C.
pub const STOPPED_EXIT_CODE: u8 = 130;

#[cfg(unix)]
struct StopSignals {
    interrupt: tokio::signal::unix::Signal,
    terminate: tokio::signal::unix::Signal,
}

#[cfg(unix)]
impl StopSignals {
    fn listen() -> io::Result<Self> {
        use tokio::signal::unix::{SignalKind, signal};
        Ok(Self {
            interrupt: signal(SignalKind::interrupt())?,
            terminate: signal(SignalKind::terminate())?,
        })
    }

    async fn next(&mut self) {
        tokio::select! {
            _ = self.interrupt.recv() => {}
            _ = self.terminate.recv() => {}
        }
    }
}

#[cfg(windows)]
struct StopSignals(tokio::signal::windows::CtrlC);

#[cfg(windows)]
impl StopSignals {
    fn listen() -> io::Result<Self> {
        Ok(Self(tokio::signal::windows::ctrl_c()?))
    }

    async fn next(&mut self) {
        let _ = self.0.recv().await;
    }
}

/// The first request ends the running external program and lets the work in progress
/// remove its temporary files. The second one ends this program at once.
pub fn watch_for_stop() -> io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let (ready_tx, ready_rx) = mpsc::channel();
    thread::spawn(move || {
        runtime.block_on(async {
            let mut signals = match StopSignals::listen() {
                Ok(signals) => signals,
                Err(err) => {
                    let _ = ready_tx.send(Err(err));
                    return;
                }
            };
            let _ = ready_tx.send(Ok(()));
            signals.next().await;
            request_stop();
            // The terminal can be gone. That is no reason to skip the clean end.
            let _ = writeln!(io::stderr(), "Stopping. Press Ctrl+C again to stop now.");
            signals.next().await;
            process::exit(i32::from(STOPPED_EXIT_CODE));
        });
    });
    ready_rx.recv().unwrap_or(Ok(()))
}
