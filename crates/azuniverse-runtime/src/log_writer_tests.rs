use super::*;
use std::sync::mpsc::{Receiver, channel};
use std::time::Instant;

/// Holds up every write until `wait` returns.
struct Output<W> {
    wait: W,
    written: Arc<Mutex<Vec<u8>>>,
}

impl<W: FnMut()> Write for Output<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        (self.wait)();
        self.written
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn start(
    wait: impl FnMut() + Send + 'static,
    limit: usize,
    gather: Duration,
) -> io::Result<(LogWriter, impl Fn() -> String)> {
    let written = Arc::new(Mutex::new(Vec::new()));
    let output = Output {
        wait,
        written: Arc::clone(&written),
    };
    let notice = |dropped: &DroppedLines| format!("{dropped}\n");
    let log = LogWriter::with(output, notice, |_| {}, limit, gather)?;
    Ok((log, move || {
        String::from_utf8_lossy(&written.lock().unwrap_or_else(PoisonError::into_inner))
            .into_owned()
    }))
}

fn until_released(permits: Receiver<()>) -> impl FnMut() + Send {
    move || {
        let _ = permits.recv();
    }
}

fn line(number: usize) -> String {
    format!("line {number:04}\n")
}

/// Room for `count` lines of this size.
fn room_for(count: usize) -> usize {
    let line = Entry::Line {
        text: line(0).into_bytes(),
        error: false,
    };
    count * line.cost()
}

#[expect(
    clippy::disallowed_methods,
    reason = "waits on a real writer thread, so the deadline is host time"
)]
fn soon(condition: impl Fn() -> bool) {
    let started = Instant::now();
    while !condition() {
        assert!(started.elapsed() < Duration::from_secs(30));
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The lines that were kept, and how many lines and errors the notices add up
/// to.
fn kept_and_dropped(text: &str) -> (Vec<&str>, usize, usize) {
    let number = |text: &str| -> usize {
        text.split(' ')
            .next()
            .and_then(|number| number.parse().ok())
            .unwrap_or_default()
    };
    let (mut kept, mut lines, mut errors) = (Vec::new(), 0, 0);
    for line in text.lines() {
        match line.strip_prefix("dropped ") {
            Some(notice) => {
                lines += number(notice);
                errors += notice
                    .split_once("lines, ")
                    .map_or(0, |(_, rest)| number(rest));
            }
            None => kept.push(line),
        }
    }
    (kept, lines, errors)
}

#[test]
fn a_blocked_output_drops_lines_and_says_so_where_they_are_missing() -> io::Result<()> {
    let (permit, permits) = channel();
    let (mut log, read) = start(until_released(permits), room_for(4), GATHER)?;
    for number in 0..100 {
        log.write_all(line(number).as_bytes())?;
    }
    // From here on every write succeeds at once.
    drop(permit);
    log.drain();
    log.write_all(b"later\n")?;
    log.drain();
    let text = read();
    let (kept, dropped, errors) = kept_and_dropped(&text);
    // The writer may have taken one line before the queue filled up.
    assert!((5..=6).contains(&kept.len()), "{text}");
    assert_eq!((dropped, errors), (101 - kept.len(), 0), "{text}");
    assert_eq!(kept.last(), Some(&"later"), "{text}");
    assert!(
        text.lines()
            .nth(kept.len() - 1)
            .is_some_and(|line| line.starts_with("dropped ")),
        "{text}"
    );
    Ok(())
}

#[test]
fn errors_fit_when_nothing_else_does_and_are_counted_when_they_do_not() -> io::Result<()> {
    let (permit, permits) = channel();
    let limit = room_for(40);
    let (mut log, read) = start(until_released(permits), limit, GATHER)?;
    let mut errors = log.for_errors();
    for number in 0..100 {
        log.write_all(line(number).as_bytes())?;
    }
    errors.write_all(b"error 0\n")?;
    log.write_all(line(100).as_bytes())?;
    for number in 1..100 {
        errors.write_all(format!("error {number}\n").as_bytes())?;
    }
    let held = {
        let queue = log.handle.0.lock();
        assert_eq!(
            queue.bytes,
            queue.waiting.iter().map(Entry::cost).sum::<usize>()
        );
        queue.bytes
    };
    let notice = 200;
    assert!(held <= limit + limit / 4 + notice, "{held}");
    drop(permit);
    log.drain();
    let text = read();
    let (kept, dropped, dropped_errors) = kept_and_dropped(&text);
    let kept_errors = kept
        .iter()
        .filter(|line| line.starts_with("error "))
        .count();
    assert!(kept.contains(&"error 0"), "{text}");
    assert!(kept_errors > 3 && dropped_errors > 0, "{text}");
    assert_eq!(kept_errors + dropped_errors, 100, "{text}");
    assert_eq!(kept.len() + dropped, 201, "{text}");
    Ok(())
}

#[test]
fn a_drain_writes_a_full_queue_to_a_slow_output() -> io::Result<()> {
    let slow = || std::thread::sleep(Duration::from_millis(2));
    let (mut log, read) = start(slow, room_for(20), GATHER)?;
    for number in 0..100 {
        log.write_all(line(number).as_bytes())?;
    }
    log.drain();
    let text = read();
    let (kept, dropped, _) = kept_and_dropped(&text);
    assert!(kept.len() >= 20 && dropped > 0, "{text}");
    assert_eq!(kept.len() + dropped, 100, "{text}");
    Ok(())
}

#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "checks a drain limit that the writer measures in host time"
)]
fn a_drain_gives_up_on_a_blocked_output() -> io::Result<()> {
    let (_permit, permits) = channel();
    let (mut log, read) = start(until_released(permits), room_for(4), GATHER)?;
    log.write_all(line(0).as_bytes())?;
    let started = Instant::now();
    log.drain();
    assert!(started.elapsed() >= DRAIN_LIMIT);
    assert!(started.elapsed() < 10 * DRAIN_LIMIT);
    assert_eq!(read(), "");
    Ok(())
}

#[test]
fn only_the_first_line_a_drain_a_filling_queue_and_the_end_wake_the_writer() -> io::Result<()> {
    let hour = Duration::from_secs(3600);
    let (mut log, read) = start(|| {}, room_for(8), hour)?;
    log.write_all(line(0).as_bytes())?;
    soon(|| read() == line(0));
    // Once this returns, the writer gathers.
    log.drain();
    log.write_all(line(1).as_bytes())?;
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(read(), line(0));
    log.drain();
    assert_eq!(read(), line(0) + &line(1));

    for number in 2..7 {
        log.write_all(line(number).as_bytes())?;
    }
    soon(|| read().ends_with(&line(6)));
    log.drain();
    log.write_all(line(7).as_bytes())?;
    drop(log);
    soon(|| read() == (0..8).map(line).collect::<String>());
    Ok(())
}

#[test]
fn an_error_is_written_at_once_with_the_lines_before_it() -> io::Result<()> {
    let (log, read) = start(|| {}, WAITING_BYTES, Duration::from_secs(3600))?;
    let subscriber = tracing_subscriber::fmt()
        .with_writer(log.clone())
        .with_ansi(false)
        .finish();
    tracing::subscriber::with_default(subscriber, || {
        tracing::info!("first");
        soon(|| read().contains("first"));
        log.drain();
        tracing::info!("second");
        std::thread::sleep(Duration::from_millis(50));
        assert!(!read().contains("second"), "{}", read());
        tracing::error!("third");
        soon(|| read().ends_with("third\n"));
    });
    assert!(read().contains("second"), "{}", read());
    Ok(())
}

#[test]
fn gathered_lines_are_written_without_another_line_or_a_drain() -> io::Result<()> {
    let (mut log, read) = start(|| {}, WAITING_BYTES, GATHER)?;
    for number in 0..3 {
        log.write_all(line(number).as_bytes())?;
        soon(|| read().ends_with(&line(number)));
    }
    Ok(())
}

/// Takes `room` more bytes and then fails, like a full disk.
struct Disk {
    room: Arc<Mutex<usize>>,
    written: Arc<Mutex<Vec<u8>>>,
}

impl Write for Disk {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let mut room = self.room.lock().unwrap_or_else(PoisonError::into_inner);
        let fits = data.len().min(*room);
        if fits == 0 {
            return Err(io::ErrorKind::StorageFull.into());
        }
        *room -= fits;
        self.written
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(&data[..fits]);
        Ok(fits)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn failed_writes_are_counted_and_reported_once_until_they_work_again() -> io::Result<()> {
    static REPORTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let report = |report: Report<'_>| {
        let text = match report {
            Report::Failing(error) => format!("failing: {:?}", error.kind()),
            Report::Works(missing) => format!("works, {missing} missing"),
        };
        REPORTS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(text);
    };
    let (room, written) = (Arc::new(Mutex::new(14)), Arc::default());
    let disk = Disk {
        room: Arc::clone(&room),
        written: Arc::clone(&written),
    };
    let notice = |dropped: &DroppedLines| format!("{dropped}\n");
    let mut log = LogWriter::with(disk, notice, report, WAITING_BYTES, GATHER)?;
    let more_room = |bytes: usize| {
        *room.lock().unwrap_or_else(PoisonError::into_inner) = bytes;
    };

    for number in 0..5 {
        log.write_all(line(number).as_bytes())?;
    }
    log.for_errors().write_all(b"an error\n")?;
    log.drain();
    // Enough for the notice, but not for the line after it.
    let failure = io::Error::from(io::ErrorKind::StorageFull);
    let first =
        format!("dropped 5 log lines, 1 of them errors, because writing failed: {failure}\n");
    more_room(1 + first.len());
    log.write_all(line(5).as_bytes())?;
    log.drain();
    more_room(usize::MAX);
    log.write_all(line(6).as_bytes())?;
    log.write_all(line(7).as_bytes())?;
    log.drain();

    let text = String::from_utf8_lossy(&written.lock().unwrap_or_else(PoisonError::into_inner))
        .into_owned();
    // The disk was full in the middle of the second line.
    let second = format!("dropped 1 log lines because writing failed: {failure}\n");
    let expected = [&line(0), "line\n", &first, &second, &line(6), &line(7)].concat();
    assert_eq!(text, expected);
    let reports = REPORTS.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(*reports, ["failing: StorageFull", "works, 6 missing"]);
    Ok(())
}
