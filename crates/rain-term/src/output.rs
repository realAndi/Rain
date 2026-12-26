//! Carries output from the thread that reads the pty to the one that draws.
//!
//! macOS hands out pty data about a kilobyte at a time. Everything that has
//! arrived is gathered in one buffer, so a flood of output is handled in large
//! pieces while a single keystroke's echo still goes through at once.

use std::{
    io::Read,
    sync::{Arc, Condvar, Mutex, MutexGuard},
    time::Duration,
};

use flume::{Receiver, RecvTimeoutError, Sender, bounded};

/// Reading stops while this much waits, so Ctrl-C takes effect at once
/// instead of after a long backlog.
const FULL: usize = 1024 * 1024;

#[derive(Default)]
struct Shared {
    buffer: Mutex<Vec<u8>>,
    taken: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Vec<u8>> {
        self.buffer.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn take(&self) -> Option<Vec<u8>> {
        let bytes = std::mem::take(&mut *self.lock());
        self.taken.notify_one();
        (!bytes.is_empty()).then_some(bytes)
    }
}

/// The receiving end. Dropping it stops the reader.
pub struct Output {
    shared: Arc<Shared>,
    signal: Receiver<()>,
}

impl Output {
    /// Waits for output. `None` means the program has exited.
    pub async fn next(&self) -> Option<Vec<u8>> {
        loop {
            if let Some(bytes) = self.shared.take() {
                return Some(bytes);
            }
            if self.signal.recv_async().await.is_err() {
                return self.shared.take();
            }
        }
    }

    /// Output that has already arrived.
    pub fn ready(&self) -> Option<Vec<u8>> {
        self.shared.take()
    }

    /// Like `next`, for code that isn't async.
    pub fn next_timeout(&self, limit: Duration) -> Result<Vec<u8>, RecvTimeoutError> {
        loop {
            if let Some(bytes) = self.shared.take() {
                return Ok(bytes);
            }
            match self.signal.recv_timeout(limit) {
                Ok(()) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return self.shared.take().ok_or(RecvTimeoutError::Disconnected);
                }
                Err(error) => return Err(error),
            }
        }
    }
}

/// Reads until the end on a thread of its own, then runs `finished`.
pub fn read(
    mut reader: impl Read + Send + 'static,
    finished: impl FnOnce() + Send + 'static,
) -> std::io::Result<Output> {
    let shared = Arc::new(Shared::default());
    let (sender, signal) = bounded(1);
    let output = Output { shared: shared.clone(), signal };
    std::thread::Builder::new().name("pty-read".into()).spawn(move || {
        pump(&mut reader, &shared, &sender);
        // Lets the other end see that this was all.
        drop(sender);
        finished();
    })?;
    Ok(output)
}

fn pump(reader: &mut impl Read, shared: &Shared, signal: &Sender<()>) {
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let count = match reader.read(&mut chunk) {
            Ok(0) => return,
            Ok(count) => count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return,
        };
        let mut buffer = shared.lock();
        buffer.extend_from_slice(&chunk[..count]);
        // A signal that is still waiting covers this data too.
        if let Err(flume::TrySendError::Disconnected(())) = signal.try_send(()) {
            return;
        }
        while buffer.len() >= FULL {
            let waited = shared.taken.wait_timeout(buffer, Duration::from_millis(200));
            buffer = waited.unwrap_or_else(|poisoned| poisoned.into_inner()).0;
            if signal.is_disconnected() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Gives out small pieces, as a pty does.
    struct Pieces(usize);

    impl Read for Pieces {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            let count = self.0.min(1000).min(buffer.len());
            for (at, byte) in buffer[..count].iter_mut().enumerate() {
                *byte = ((self.0 - at) % 251) as u8;
            }
            self.0 -= count;
            Ok(count)
        }
    }

    #[test]
    fn everything_arrives_in_order() {
        let total = 5_000_000;
        let output = read(Pieces(total), || {}).unwrap();
        let mut left = total;
        while let Ok(bytes) = output.next_timeout(Duration::from_secs(5)) {
            assert!(bytes.len() <= FULL + 64 * 1024, "the buffer is bounded");
            for byte in bytes {
                assert_eq!(byte, (left % 251) as u8);
                left -= 1;
            }
        }
        assert_eq!(left, 0);
    }

    #[test]
    fn dropping_the_output_stops_the_reader() {
        let (finished, done) = bounded(1);
        let output = read(std::io::repeat(b'y'), move || finished.send(()).unwrap()).unwrap();
        drop(output);
        done.recv_timeout(Duration::from_secs(5)).unwrap();
    }
}
