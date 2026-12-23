//! A panic in store work is reported for the request that asked for it.

use azuniverse_runtime::{PanicGuard, set_request_id};
use azuniverse_store::{Location, Migration, PostCommit, Schema, Store, StoreError, StoreOptions};
use std::sync::{Arc, Mutex, PoisonError};

const SCHEMA: Schema = Schema {
    product: "Test",
    store: "Panics",
    migrations: &[Migration::sql(1, "CREATE TABLE notes (text TEXT NOT NULL)")],
};

#[tokio::test]
async fn a_panic_in_store_work_belongs_to_its_request() -> Result<(), Box<dyn std::error::Error>> {
    let reports = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&reports);
    let guard = PanicGuard::new(move |panic| {
        log.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((panic.request_id.clone(), panic.message));
    });
    let store = Store::open(Location::Memory, SCHEMA, StoreOptions::default()).await?;
    let note = "INSERT INTO notes VALUES ('kept')";

    let write = guard.run(async {
        set_request_id("write");
        store
            .write(move |tx| -> Result<(), StoreError> {
                tx.execute(note, [])?;
                panic!("in a write")
            })
            .await
    });
    assert!(matches!(write.await?, Err(StoreError::Panicked)));
    let read = guard.run(async {
        set_request_id("read");
        store
            .read(|_| -> Result<(), StoreError> { panic!("in a read") })
            .await
    });
    assert!(matches!(read.await?, Err(StoreError::Panicked)));
    let after = guard.run(async {
        set_request_id("after");
        let write = store.write_then(
            move |tx| tx.execute(note, []).map(|_| PostCommit::new((), ())),
            |()| panic!("after the commit"),
        );
        write.await
    });
    assert!(matches!(after.await?, Err(StoreError::Panicked)));
    let unguarded = store
        .write(|_| -> Result<(), StoreError> { panic!("for nobody") })
        .await;
    assert!(matches!(unguarded, Err(StoreError::Panicked)));

    let count: i64 = store
        .read(|tx| tx.query_row("SELECT COUNT(*) FROM notes", [], |row| row.get(0)))
        .await??;
    assert_eq!(count, 1, "only the write that was committed");
    assert_eq!(guard.count(), 3);
    let reports = reports.lock().unwrap_or_else(PoisonError::into_inner);
    let seen: Vec<_> = reports
        .iter()
        .map(|(id, message)| (id.as_deref(), *message))
        .collect();
    assert_eq!(
        seen,
        [
            (Some("write"), Some("in a write")),
            (Some("read"), Some("in a read")),
            (Some("after"), Some("after the commit")),
        ]
    );
    Ok(())
}
