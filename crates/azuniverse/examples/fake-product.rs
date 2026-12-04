//! A stand-in product for `azuniverse up` tests. It needs no network access
//! beyond loopback and no other binaries.
//!
//! It records its arguments and every admin request it receives in the file
//! named by `FAKE_PRODUCT_LOG`, registers with the host named by
//! `AZUNIVERSE_ADMIN_URL`, and exits cleanly when standard input closes.
//! `FAKE_PRODUCT_EXIT_CODE` makes it exit immediately with that code instead.

use std::{
    env,
    fs::OpenOptions,
    io::{self, BufRead as _, BufReader, Read as _, Write as _},
    net::{TcpListener, TcpStream},
    process::ExitCode,
    sync::{Arc, Mutex},
    thread,
};

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("fake-product: {error}");
            ExitCode::from(2)
        }
    }
}

fn run() -> io::Result<ExitCode> {
    let log = Arc::new(Mutex::new(
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(env::var("FAKE_PRODUCT_LOG").map_err(io::Error::other)?)?,
    ));
    let write = |line: String| -> io::Result<()> {
        let mut file = log
            .lock()
            .map_err(|_| io::Error::other("log lock poisoned"))?;
        writeln!(file, "{line}")?;
        file.flush()
    };
    write(format!(
        "args {}",
        env::args().skip(1).collect::<Vec<_>>().join(" ")
    ))?;
    if let Ok(code) = env::var("FAKE_PRODUCT_EXIT_CODE") {
        let code = code.parse::<u8>().map_err(io::Error::other)?;
        write(format!("exit {code}"))?;
        return Ok(ExitCode::from(code));
    }

    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let admin_url = format!("http://{}", listener.local_addr()?);
    let server_log = Arc::clone(&log);
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            if let Ok(line) = answer(stream)
                && let Ok(mut file) = server_log.lock()
            {
                let _ = writeln!(file, "request {line}");
                let _ = file.flush();
            }
        }
    });

    let host = env::var("AZUNIVERSE_ADMIN_URL").map_err(io::Error::other)?;
    let body = format!(r#"{{"name":"fake-product","admin_url":"{admin_url}"}}"#);
    let status = post(&host, "/discovery/register", &body)?;
    write(format!("registered {status}"))?;

    io::copy(&mut io::stdin().lock(), &mut io::sink())?;
    write("stopped".to_owned())?;
    Ok(ExitCode::SUCCESS)
}

/// Reads a request head and answers `200 {}`; returns the request line.
fn answer(stream: TcpStream) -> io::Result<String> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;
    let mut length = 0;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 || header == "\r\n" {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    let mut stream = stream;
    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")?;
    Ok(request_line.trim_end().to_owned())
}

fn post(base: &str, path: &str, body: &str) -> io::Result<String> {
    let authority = base.trim_start_matches("http://");
    let mut stream = TcpStream::connect(authority)?;
    write!(
        stream,
        "POST {path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\nx-azuniverse-ui: 1\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )?;
    let mut reply = String::new();
    stream.read_to_string(&mut reply)?;
    Ok(reply.lines().next().unwrap_or_default().to_owned())
}
