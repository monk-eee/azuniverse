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

use crate::panics::Reported;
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

/// Lines that are missing from the log.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct DroppedLines {
    /// When the first one was dropped, as `tracing` writes the time.
    pub since: String,
    /// How many, including the errors.
    pub lines: u64,
    /// How many of them were errors.
    pub errors: u64,
    /// Why writing failed, such as a full disk. Without it, nobody read the log
    /// fast enough. Errors have room of their own then, so they are dropped last.
    pub failure: Option<String>,
}

impl DroppedLines {
    fn new(lines: u64, errors: u64, failure: Option<String>) -> Self {
        let mut since = String::new();
        let _ = SystemTime.format_time(&mut Writer::new(&mut since));
        Self {
            since,
            lines,
            errors,
            failure,
        }
    }
}

impl fmt::Display for DroppedLines {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "dropped {} log lines", self.lines)?;
        if self.errors > 0 {
            write!(f, ", {} of them errors,", self.errors)?;
        }
        match &self.failure {
            Some(failure) => write!(f, " because writing failed: {failure}"),
            None => f.write_str(" because the log was not read or written fast enough"),
        }
    }
}

enum Entry {
    Line {
        text: Vec<u8>,
        error: bool,
    },
    /// Stands where the dropped lines would have been.
    Dropped(DroppedLines),
}

impl Entry {
    fn cost(&self) -> usize {
        let text = match self {
            Self::Line { text, .. } => text.len(),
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
    /// Entries ever queued and ever processed, so that a drain knows what it
    /// waits for.
    queued: u64,
    written: u64,
    /// Position of the most recent drain warning, or zero if none was queued.
    drain_warning: u64,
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
        let entry = Entry::Line {
            text: line.to_vec(),
            error,
        };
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
            self.push(Entry::Dropped(DroppedLines::new(1, u64::from(error), None)));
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

    fn write_entries(&self, mut log: Log<impl Write, impl Fn(&DroppedLines) -> String>) {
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
                log.write(entry);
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

/// What happened to the output, for whoever can still be told.
enum Report<'a> {
    Failing(&'a io::Error),
    /// Lines are written again, and this many are missing.
    Works(u64),
}

/// The log as its thread sees it.
struct Log<W, N> {
    output: W,
    notice: N,
    report: fn(Report<'_>),
    /// Lines that could not be written and are not mentioned in the log yet.
    failed: Option<DroppedLines>,
    /// Lines lost since writing started to fail, if it still does.
    failing: Option<u64>,
    /// The last write stopped in the middle of a line.
    cut: bool,
}

impl<W: Write, N: Fn(&DroppedLines) -> String> Log<W, N> {
    fn write(&mut self, entry: Entry) {
        let (text, lines, errors) = match entry {
            Entry::Line { text, error } => (text, 1, u64::from(error)),
            Entry::Dropped(dropped) => (
                (self.notice)(&dropped).into_bytes(),
                dropped.lines,
                dropped.errors,
            ),
        };
        let written = self.mention_failed().and_then(|()| self.put(&text));
        match written {
            Ok(()) => {
                if let Some(missing) = self.failing.take() {
                    (self.report)(Report::Works(missing));
                }
            }
            Err(error) => {
                if self.failing.is_none() {
                    (self.report)(Report::Failing(&error));
                }
                *self.failing.get_or_insert_default() += lines;
                let failure = Some(error.to_string());
                match &mut self.failed {
                    Some(failed) => {
                        failed.lines += lines;
                        failed.errors += errors;
                        failed.failure = failure;
                    }
                    None => self.failed = Some(DroppedLines::new(lines, errors, failure)),
                }
            }
        }
    }

    fn mention_failed(&mut self) -> io::Result<()> {
        if let Some(failed) = &self.failed {
            let notice = (self.notice)(failed);
            self.put(notice.as_bytes())?;
            self.failed = None;
        }
        Ok(())
    }

    /// Like `write_all`, but ends a line that an earlier failure cut short.
    fn put(&mut self, text: &[u8]) -> io::Result<()> {
        if self.cut {
            self.output.write_all(b"\n")?;
            self.cut = false;
        }
        let mut rest = text;
        while !rest.is_empty() {
            match self.output.write(rest) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(written) => {
                    rest = &rest[written..];
                    self.cut = !rest.is_empty();
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        self.output.flush()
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
/// and another 256 KiB of errors. What doesn't fit or can't be written is
/// dropped and counted, and a notice stands where the lines would have been.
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
        Self::with(output, notice, |_| {}, WAITING_BYTES, GATHER)
    }

    /// Like [`Self::start`], for a log that isn't standard error. It says there
    /// once that writing fails, and again when it works.
    ///
    /// # Errors
    ///
    /// Returns the error if the thread can't be started.
    pub fn start_file(
        file: std::fs::File,
        notice: impl Fn(&DroppedLines) -> String + Send + 'static,
    ) -> io::Result<Self> {
        let report = |report: Report<'_>| match report {
            Report::Failing(error) => crate::print_error(format_args!(
                "could not write to the log file: {error}. Log lines are missing until this works again."
            )),
            Report::Works(missing) => crate::print_error(format_args!(
                "the log file can be written again; {missing} lines are missing"
            )),
        };
        Self::with(file, notice, report, WAITING_BYTES, GATHER)
    }

    fn with(
        output: impl Write + Send + 'static,
        notice: impl Fn(&DroppedLines) -> String + Send + 'static,
        report: fn(Report<'_>),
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
        let log = Log {
            output,
            notice,
            report,
            failed: None,
            failing: None,
            cut: false,
        };
        // Not part of the runtime, because it may block for ever.
        std::thread::Builder::new()
            .name("log".into())
            .spawn(move || shared.write_entries(log))?;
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

    /// Waits up to a second for the writer to process everything queued so far.
    ///
    /// Success means the writer finished its output attempts; it does not
    /// guarantee delivery of lines dropped under pressure or on I/O failure.
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::TimedOut`] if entries are still pending when
    /// the wait expires. The writer keeps working after a timeout.
    pub fn drain(&self) -> io::Result<()> {
        self.wait_for_pending(Some(DRAIN_LIMIT))
    }

    fn wait_for_pending(&self, limit: Option<Duration>) -> io::Result<()> {
        let shared = &self.handle.0;
        let mut queue = shared.lock();
        let last = queue.queued;
        if queue.written == last {
            return Ok(());
        }
        queue.draining += 1;
        shared.wake_writer(queue);
        let pending = |queue: &mut Queue| queue.written < last;
        let queue = shared.lock();
        let mut queue = match limit {
            Some(limit) => {
                shared
                    .changed
                    .wait_timeout_while(queue, limit, pending)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0
            }
            None => shared
                .changed
                .wait_while(queue, pending)
                .unwrap_or_else(PoisonError::into_inner),
        };
        queue.draining -= 1;
        if pending(&mut queue) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "timed out draining the log; some log lines may be missing",
            ));
        }
        Ok(())
    }

    pub(crate) fn report_drain_timeout(&self, error: &io::Error) {
        // Writing directly to a potentially blocked stderr would undo the
        // deadline. Keep space for one warning even when the queue is full.
        let shared = &self.handle.0;
        let mut queue = shared.lock();
        if queue.written < queue.drain_warning {
            return;
        }
        queue.push(Entry::Line {
            text: format!("{error}\n").into_bytes(),
            error: true,
        });
        queue.drain_warning = queue.queued;
        shared.wake_writer(queue);
    }

    fn drain_after_panic(&self) {
        if let Err(error) = self.drain() {
            self.report_drain_timeout(&error);
        }
    }

    /// Reports panics here instead of straight to standard error, where a panic
    /// would wait for the reader too. This replaces the process's panic hook.
    ///
    /// A panicking thread waits until its message is written, for up to a
    /// second: a second panic during cleanup, for example, ends the process at
    /// once on any thread.
    pub fn catch_panics(&self) {
        let log = self.for_errors();
        crate::panics::hook_is_set();
        std::panic::set_hook(Box::new(move |panic| {
            match crate::panics::report_guarded(panic) {
                Reported::No => {}
                Reported::Guarded => return,
                Reported::MaybeLast => return log.drain_after_panic(),
            }
            let thread = std::thread::current();
            let name = thread.name().unwrap_or("<unnamed>");
            let trace = Backtrace::capture();
            let text = if trace.status() == BacktraceStatus::Captured {
                format!("\nthread '{name}' {panic}\n{trace}\n")
            } else {
                format!("\nthread '{name}' {panic}\n")
            };
            let _ = log.clone().write_all(text.as_bytes());
            log.drain_after_panic();
            // After these, Rust writes one more line straight to standard error
            // before it aborts, and that could wait for ever.
            if crate::panics::aborts(panic) {
                std::process::abort();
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
