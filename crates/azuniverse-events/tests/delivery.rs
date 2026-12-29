#![allow(clippy::unwrap_used)]

use std::{
    fs,
    future::{Future, poll_fn},
    net::SocketAddr,
    path::{Path, PathBuf},
    pin::pin,
    sync::Arc,
    task::Poll,
    time::{Duration, UNIX_EPOCH},
};

use azuniverse_clock::{TestClock, tick};
use azuniverse_events::{
    CloudEvent, CloudEventsVersion, DeadLetterError, DeadLetterStore, DeliveryFailure, Event,
    EventGridEvent, EventPublisher, HttpPublisher, PublishError, PublishOptions,
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    task::JoinHandle,
    time::timeout,
};

const BUDGET: Duration = Duration::from_secs(10);
const SENTINEL: &str = "synthetic-credential-never-written-to-disk";

fn directory(dir: &tempfile::TempDir) -> PathBuf {
    dir.path().canonicalize().unwrap()
}

fn grid() -> Event {
    Event::EventGrid(EventGridEvent {
        id: "local-id".into(),
        event_type: "example.created".into(),
        subject: "/example".into(),
        event_time: "2026-01-01T00:00:00Z".into(),
        data_version: "1".into(),
        metadata_version: "1".into(),
        data: json!({"nested": {"access_token": SENTINEL}}),
    })
}

fn cloud() -> Event {
    Event::CloudEvents(CloudEvent {
        spec_version: CloudEventsVersion::V1,
        id: "local-id".into(),
        source: "/example".into(),
        event_type: "example.created".into(),
        subject: Some("example".into()),
        time: Some("2026-01-01T00:00:00Z".into()),
        data_content_type: Some("application/json".into()),
        data: Some(json!({"ok": true})),
    })
}

async fn receiver(statuses: &[u16]) -> (SocketAddr, JoinHandle<Vec<(String, Value)>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let statuses = statuses.to_vec();
    let task = tokio::spawn(async move {
        timeout(BUDGET, async move {
            let mut requests = Vec::new();
            for status in statuses {
                let (stream, _) = listener.accept().await.unwrap();
                let mut stream = BufReader::new(stream);
                let mut line = String::new();
                stream.read_line(&mut line).await.unwrap();
                assert_eq!(line, "POST /events HTTP/1.1\r\n");
                let mut content_type = None;
                let mut length = 0;
                loop {
                    line.clear();
                    assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                    let (name, value) = line.split_once(':').unwrap();
                    match name.to_ascii_lowercase().as_str() {
                        "content-type" => content_type = Some(value.trim().to_owned()),
                        "content-length" => length = value.trim().parse::<usize>().unwrap(),
                        _ => (),
                    }
                }
                assert!((1..=1024 * 1024).contains(&length));
                let mut body = vec![0; length];
                stream.read_exact(&mut body).await.unwrap();
                requests.push((
                    content_type.unwrap(),
                    serde_json::from_slice(&body).unwrap(),
                ));
                let response = format!(
                    "HTTP/1.1 {status} Test\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                stream.write_all(response.as_bytes()).await.unwrap();
                stream.shutdown().await.unwrap();
            }
            requests
        })
        .await
        .unwrap()
    });
    (address, task)
}

/// Timers for retries against a real loopback socket, which answers in host time.
#[expect(
    clippy::disallowed_methods,
    reason = "delivery tests drive real sockets, so retry timers run on host time"
)]
fn host_timers() -> tick::Clock {
    tick::Clock::new_tokio()
}

fn publisher(
    address: SocketAddr,
    options: PublishOptions,
    store: DeadLetterStore,
) -> HttpPublisher {
    HttpPublisher::new(
        &format!("http://{address}/events"),
        host_timers(),
        Arc::new(TestClock::frozen(UNIX_EPOCH + Duration::from_millis(42))),
        options,
        store,
    )
    .unwrap()
}

fn zero_backoff(retries: u32) -> PublishOptions {
    PublishOptions {
        retries,
        initial_backoff: Duration::ZERO,
        max_backoff: Duration::ZERO,
        ..PublishOptions::default()
    }
}

fn read_record(directory: &Path) -> Vec<u8> {
    fs::read(directory.join("0.json")).unwrap()
}

#[tokio::test]
async fn delivers_both_wire_schemas_and_retries_the_same_post_on_429_and_503() {
    let dir = tempfile::tempdir().unwrap();
    let path = directory(&dir);
    let (address, received) = receiver(&[429, 503, 204, 200]).await;
    let publisher = publisher(
        address,
        zero_backoff(2),
        DeadLetterStore::open(&path, 4).unwrap(),
    );
    publisher.publish(&grid()).await.unwrap();
    publisher.publish(&cloud()).await.unwrap();

    let requests = received.await.unwrap();
    let expected_grid = json!([{
        "id": "local-id", "eventType": "example.created", "subject": "/example",
        "eventTime": "2026-01-01T00:00:00Z", "dataVersion": "1", "metadataVersion": "1",
        "data": {"nested": {"access_token": SENTINEL}}
    }]);
    for (content_type, body) in &requests[..3] {
        assert_eq!(content_type, "application/json");
        assert_eq!(body, &expected_grid);
    }
    assert_eq!(
        requests[3],
        (
            "application/cloudevents+json".into(),
            json!({
                "specversion": "1.0", "id": "local-id", "source": "/example",
                "type": "example.created", "subject": "example", "time": "2026-01-01T00:00:00Z",
                "datacontenttype": "application/json", "data": {"ok": true}
            })
        )
    );
    assert_eq!(fs::read_dir(path).unwrap().count(), 1);
}

#[tokio::test]
async fn exhausted_retries_store_only_safe_metadata_and_full_store_preserves_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = directory(&dir);
    let (address, received) = receiver(&[503, 503, 503]).await;
    let first = publisher(
        address,
        zero_backoff(2),
        DeadLetterStore::open(&path, 1).unwrap(),
    );
    assert!(matches!(
        first.publish(&grid()).await,
        Err(PublishError::DeadLettered {
            failure: DeliveryFailure::Status(503),
            slot: 0
        })
    ));
    assert_eq!(received.await.unwrap().len(), 3);
    let record = read_record(&path);
    assert_eq!(
        serde_json::from_slice::<Value>(&record).unwrap(),
        json!({"version": 1, "schema": "event_grid", "failed_at_unix_ms": 42,
               "failure": "http_status", "status": 503})
    );
    assert_eq!(fs::read_dir(&path).unwrap().count(), 2);

    let reopened = DeadLetterStore::open(&path, 1).unwrap();
    let (address, received) = receiver(&[404, 200]).await;
    let second = publisher(address, zero_backoff(2), reopened);
    assert!(matches!(
        second.publish(&cloud()).await,
        Err(PublishError::DeadLetter {
            failure: DeliveryFailure::Status(404),
            source: DeadLetterError::Full
        })
    ));
    second.publish(&cloud()).await.unwrap();
    assert_eq!(received.await.unwrap().len(), 2);
    assert_eq!(read_record(&path), record);
}

#[tokio::test]
async fn cooperating_writers_share_the_cap_and_recover_an_interrupted_stage() {
    let dir = tempfile::tempdir().unwrap();
    let path = directory(&dir);
    fs::write(path.join(".pending"), b"{").unwrap();
    let (address, received) = receiver(&[503, 503]).await;
    let left = publisher(
        address,
        PublishOptions::default(),
        DeadLetterStore::open(&path, 1).unwrap(),
    );
    let right = publisher(
        address,
        PublishOptions::default(),
        DeadLetterStore::open(&path, 1).unwrap(),
    );
    let event = grid();
    let (left, right) = tokio::join!(left.publish(&event), right.publish(&event));
    let outcomes = [left, right];
    assert_eq!(
        outcomes
            .iter()
            .filter(|result| matches!(
                result,
                Err(PublishError::DeadLettered {
                    failure: DeliveryFailure::Status(503),
                    slot: 0
                })
            ))
            .count(),
        1
    );
    assert_eq!(
        outcomes
            .iter()
            .filter(|result| matches!(
                result,
                Err(PublishError::DeadLetter {
                    failure: DeliveryFailure::Status(503),
                    source: DeadLetterError::Full
                })
            ))
            .count(),
        1
    );
    assert_eq!(received.await.unwrap().len(), 2);
    assert_eq!(fs::read_dir(&path).unwrap().count(), 2);
    assert!(!path.join(".pending").exists());
    assert_eq!(
        serde_json::from_slice::<Value>(&read_record(&path)).unwrap()["status"],
        503
    );
}

#[tokio::test]
async fn payload_limit_rejects_one_byte_over_without_sending_or_archiving() {
    let dir = tempfile::tempdir().unwrap();
    let path = directory(&dir);
    let (address, received) = receiver(&[200]).await;
    let event = grid();
    let Event::EventGrid(envelope) = &event else {
        unreachable!()
    };
    let length = serde_json::to_vec(&[envelope]).unwrap().len();
    let store = DeadLetterStore::open(&path, 1).unwrap();
    let small_options = PublishOptions {
        max_payload_bytes: length - 1,
        ..PublishOptions::default()
    };
    let exact_options = PublishOptions {
        max_payload_bytes: length,
        ..small_options
    };
    let too_small = publisher(address, small_options, store.clone());
    assert!(matches!(
        too_small.publish(&event).await,
        Err(PublishError::TooLarge)
    ));
    publisher(address, exact_options, store)
        .publish(&event)
        .await
        .unwrap();
    assert_eq!(received.await.unwrap().len(), 1);
    assert_eq!(fs::read_dir(path).unwrap().count(), 1);
}

#[tokio::test]
async fn controlled_clock_times_out_at_the_deadline_not_before() {
    let dir = tempfile::tempdir().unwrap();
    let path = directory(&dir);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let control = tick::ClockControl::new_at(UNIX_EPOCH);
    let deadline = Duration::from_millis(3_500);
    let attempt = Duration::from_secs(3);
    let publisher = HttpPublisher::new(
        &format!("http://{}/events", listener.local_addr().unwrap()),
        control.to_clock(),
        Arc::new(TestClock::controlled(&control)),
        PublishOptions {
            attempt_timeout: attempt,
            total_timeout: deadline,
            retries: 1,
            initial_backoff: attempt,
            max_backoff: attempt,
            ..PublishOptions::default()
        },
        DeadLetterStore::open(&path, 1).unwrap(),
    )
    .unwrap();
    let event = grid();
    let mut delivery = pin!(publisher.publish(&event));
    let (socket, _) = timeout(BUDGET, async {
        tokio::select! {
            result = &mut delivery => panic!("delivery resolved early: {result:?}"),
            connection = listener.accept() => connection.unwrap(),
        }
    })
    .await
    .unwrap();
    control.advance_millis(3_499);
    assert!(poll_fn(|cx| Poll::Ready(delivery.as_mut().poll(cx).is_pending())).await);
    assert!(!path.join("0.json").exists());
    control.advance_millis(1);
    assert!(matches!(
        timeout(BUDGET, &mut delivery).await.unwrap(),
        Err(PublishError::DeadLettered {
            failure: DeliveryFailure::Timeout,
            slot: 0
        })
    ));
    drop(socket);
    let record: Value = serde_json::from_slice(&read_record(&path)).unwrap();
    assert_eq!(record["failed_at_unix_ms"], 3_500);
}

#[test]
fn refuses_oversized_records() {
    let dir = tempfile::tempdir().unwrap();
    let path = directory(&dir);
    fs::write(path.join("0.json"), vec![b'x'; 257]).unwrap();
    assert!(matches!(
        DeadLetterStore::open(&path, 1),
        Err(DeadLetterError::TooLarge)
    ));
}

#[cfg(unix)]
#[test]
fn refuses_linked_directories_and_record_slots() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let path = directory(&dir);
    let target = path.join("real");
    fs::create_dir(&target).unwrap();
    let alias = path.join("alias");
    symlink(&target, &alias).unwrap();
    assert!(matches!(
        DeadLetterStore::open(alias, 1),
        Err(DeadLetterError::UnsafePath)
    ));
    let marker = path.join("outside");
    fs::write(&marker, b"untouched").unwrap();
    symlink(&marker, target.join("0.json")).unwrap();
    assert!(matches!(
        DeadLetterStore::open(&target, 1),
        Err(DeadLetterError::UnsafePath)
    ));
    assert_eq!(fs::read(marker).unwrap(), b"untouched");
}

#[test]
fn cloud_events_version_and_explicit_null_round_trip() {
    let mut json =
        json!({"specversion":"1.0","id":"local","source":"/example","type":"example","data":null});
    let event: CloudEvent = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(serde_json::to_value(event).unwrap(), json);
    json["specversion"] = json!("0.3");
    assert!(serde_json::from_value::<CloudEvent>(json).is_err());
}
