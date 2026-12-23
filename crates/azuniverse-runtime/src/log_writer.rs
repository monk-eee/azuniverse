//! Writes log lines on a thread of their own, so that nobody waits for a slow
//! terminal, a full disk or a pipe that nobody reads.
//!
//! Adapted from Azuifer's `src/log_writer.rs` at
//! `c881e3fa`, with the panic handling of Azforge's `src/log.rs`.

use std::backtrace::{Backtrace, BacktraceStatus};
use std::collections::VecDeque;
use std::fmt;
use std::io::{self, Write};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::time::{FormatTime as _, SystemTime};

/// What may wait: a burst of a few thousand requests while the reader is merely
/// slow. When it is full, lines are dropped and counted until half of it is
/// written, so that a slow reader gets a few long gaps rather than a notice
/// after every line.
const WAITING_BYTES: usize = 1 << 20;
/// How long lines are gathered after some were written. Waking a thread for
/// every line would cost a busy server a noticeable part of each request. An
/// error, or a line after a quiet moment, doesn't wait.
const GATHER: Duration = Duration::from_millis(20);
/// How long a stopping process waits for the last lines to be written.
const DRAIN_LIMIT: Duration = Duration::from_secs(1);

/// Lines that were not written because nobody read the log fast enough.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct DroppedLines {
    /// When the first one was dropped, as `tracing` writes the time.
    pub since: String,
    /// How many, including the errors.
    pub lines: u64,
    /// How many of them were errors. Errors have room of their own, so this
    /// stays at 0 until that is full too.
    pub errors: u64,
}

impl fmt::Display for DroppedLines {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "dropped {} log lines", self.lines)?;
        if self.errors > 0 {
            write!(f, ", {} of them errors,", self.errors)?;
        }
        f.write_str(" because the log was not read or written fast enough")
    }
}

enum Entry {
    Line(Vec<u8>),
    /// Stands where the dropped lines would have been.
    Dropped(DroppedLines),
}

impl Entry {
    fn cost(&self) -> usize {
        let text = match self {
            Self::Line(line) => line.len(),
            Self::Dropped(dropped) => dropped.since.len(),
        };
        text + size_of::<Self>()
    }
}

#[derive(Default, Eq, PartialEq)]
enum Activity {
    #[default]
    Writing,
    /// Waits for more lines, but only for a moment.
    Gathering,
    /// Waits for the next line.
    Idle,
}

#[derive(Default)]
struct Queue {
    waiting: VecDeque<Entry>,
    bytes: usize,
    /// The queue was full, and half of it is not written yet.
    dropping: bool,
    /// Entries ever queued and ever written, so that a drain knows what it
    /// waits for.
    queued: u64,
    written: u64,
    writer: Activity,
    /// How many threads wait in `drain`.
    draining: usize,
    closed: bool,
}

impl Queue {
    fn push(&mut self, entry: Entry) {
        self.bytes += entry.cost();
        self.queued += 1;
        self.waiting.push_back(entry);
    }

    fn add(&mut self, line: &[u8], error: bool, limit: usize) {
        let entry = Entry::Line(line.to_vec());
        let after = self.bytes + entry.cost();
        self.dropping =
            !self.waiting.is_empty() && (after > limit || self.dropping && self.bytes > limit / 2);
        // However noisy the rest is, there is a quarter more for errors.
        if !self.dropping || error && after <= limit + limit / 4 {
            self.push(entry);
        } else if let Some(Entry::Dropped(dropped)) = self.waiting.back_mut() {
            dropped.lines += 1;
            dropped.errors += u64::from(error);
        } else {
            let mut since = String::new();
            let _ = SystemTime.format_time(&mut Writer::new(&mut since));
            self.push(Entry::Dropped(DroppedLines {
                since,
                lines: 1,
                errors: u64::from(error),
            }));
        }
    }
}

struct Shared {
    queue: Mutex<Queue>,
    changed: Condvar,
    limit: usize,
    gather: Duration,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wake_writer(&self, mut queue: MutexGuard<'_, Queue>) {
        queue.writer = Activity::Writing;
        drop(queue);
        self.changed.notify_all();
    }

    fn write_entries(&self, mut output: impl Write, notice: impl Fn(&DroppedLines) -> String) {
        let mut queue = self.lock();
        loop {
            if queue.waiting.is_empty() {
                if queue.closed {
                    return;
                }
                queue.writer = Activity::Idle;
                queue = self
                    .changed
                    .wait_while(queue, |queue| queue.writer == Activity::Idle)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            while let Some(entry) = queue.waiting.pop_front() {
                queue.bytes -= entry.cost();
                drop(queue);
                let text = match entry {
                    Entry::Line(line) => line,
                    Entry::Dropped(dropped) => notice(&dropped).into_bytes(),
                };
                // Nothing useful can be done about a failed write: this is
                // where errors are reported.
                let _ = output.write_all(&text).and_then(|()| output.flush());
                queue = self.lock();
                queue.written += 1;
                if queue.draining > 0 {
                    self.changed.notify_all();
                }
            }
            if !queue.closed {
                queue.writer = Activity::Gathering;
                (queue, _) = self
                    .changed
                    .wait_timeout_while(queue, self.gather, |queue| {
                        queue.writer == Activity::Gathering
                    })
                    .unwrap_or_else(PoisonError::into_inner);
                queue.writer = Activity::Writing;
            }
        }
    }
}

/// Ends the thread once nobody can log any more.
struct Handle(Arc<Shared>);

impl Drop for Handle {
    fn drop(&mut self) {
        let mut queue = self.0.lock();
        queue.closed = true;
        self.0.wake_writer(queue);
    }
}

/// Takes log lines without ever waiting for whoever reads the log.
///
/// A thread of its own writes them, at most 20 ms later. At most 1 MiB waits,
/// and another 256 KiB of errors. What doesn't fit is dropped and counted, and
/// a notice stands where the lines would have been.
///
/// Each call to [`write`](Write::write) must hand over whole lines, so format
/// them first: `writeln!` writes in pieces. Clones share the queue.
///
/// Call [`Self::drain`] before the process ends.
#[derive(Clone)]
pub struct LogWriter {
    handle: Arc<Handle>,
    error: bool,
}

impl fmt::Debug for LogWriter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LogWriter").finish_non_exhaustive()
    }
}

impl LogWriter {
    /// Starts the thread that writes to `output`. `notice` words the line for
    /// dropped ones, including its line break.
    ///
    /// # Errors
    ///
    /// Returns the error if the thread can't be started.
    pub fn start(
        output: impl Write + Send + 'static,
        notice: impl Fn(&DroppedLines) -> String + Send + 'static,
    ) -> io::Result<Self> {
        Self::with(output, notice, WAITING_BYTES, GATHER)
    }

    fn with(
        output: impl Write + Send + 'static,
        notice: impl Fn(&DroppedLines) -> String + Send + 'static,
        limit: usize,
        gather: Duration,
    ) -> io::Result<Self> {
        let shared = Arc::new(Shared {
            queue: Mutex::default(),
            changed: Condvar::new(),
            limit,
            gather,
        });
        let handle = Handle(Arc::clone(&shared));
        // Not part of the runtime, because it may block for ever.
        std::thread::Builder::new()
            .name("log".into())
            .spawn(move || shared.write_entries(output, notice))?;
        Ok(Self {
            handle: Arc::new(handle),
            error: false,
        })
    }

    /// The same log for errors, which are written at once and may use the room
    /// kept for them. With `tracing`, this happens by itself.
    #[must_use]
    pub fn for_errors(&self) -> Self {
        Self {
            error: true,
            ..self.clone()
        }
    }

    /// Waits until everything logged so far is written, for up to a second.
    pub fn drain(&self) {
        let shared = &self.handle.0;
        let mut queue = shared.lock();
        let last = queue.queued;
        if queue.written == last {
            return;
        }
        queue.draining += 1;
        shared.wake_writer(queue);
        let (mut queue, _) = shared
            .changed
            .wait_timeout_while(shared.lock(), DRAIN_LIMIT, |queue| queue.written < last)
            .unwrap_or_else(PoisonError::into_inner);
        queue.draining -= 1;
    }

    /// Reports panics here instead of straight to standard error, where a panic
    /// would wait for the reader too. This replaces the process's panic hook.
    pub fn catch_panics(&self) {
        let log = self.for_errors();
        std::panic::set_hook(Box::new(move |panic| {
            let thread = std::thread::current();
            let name = thread.name().unwrap_or("<unnamed>");
            let trace = Backtrace::capture();
            let text = if trace.status() == BacktraceStatus::Captured {
                format!("\nthread '{name}' {panic}\n{trace}\n")
            } else {
                format!("\nthread '{name}' {panic}\n")
            };
            let _ = log.clone().write_all(text.as_bytes());
            // These end the process without returning to `main`.
            if name == "main" || cfg!(panic = "abort") {
                log.drain();
            }
        }));
    }
}

impl Write for LogWriter {
    fn write(&mut self, lines: &[u8]) -> io::Result<usize> {
        let shared = &self.handle.0;
        let mut queue = shared.lock();
        queue.add(lines, self.error, shared.limit);
        let wake = match queue.writer {
            Activity::Writing => false,
            _ if self.error => true,
            // Early enough that a burst drops nothing.
            Activity::Gathering => queue.bytes > shared.limit / 2,
            Activity::Idle => true,
        };
        if wake {
            shared.wake_writer(queue);
        }
        Ok(lines.len())
    }

    /// Does nothing, because it must not wait. See [`Self::drain`].
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl MakeWriter<'_> for LogWriter {
    type Writer = Self;

    fn make_writer(&self) -> Self {
        self.clone()
    }

    /// An error may be the last thing a process says.
    fn make_writer_for(&self, event: &tracing_core::Metadata<'_>) -> Self {
        if *event.level() == tracing_core::Level::ERROR {
            self.for_errors()
        } else {
            self.clone()
        }
    }
}

#[cfg(test)]
#[path = "log_writer_tests.rs"]
mod tests;
