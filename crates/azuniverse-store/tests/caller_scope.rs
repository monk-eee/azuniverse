//! Store work runs on behalf of whoever asked for it. The setting is for the whole process,
//! so this has a test binary of its own.

use azuniverse_store::{
    CallerScope, Location, Migration, PostCommit, Schema, Store, StoreError, StoreOptions,
    set_caller_scope,
};
use std::cell::Cell;
use std::sync::{Arc, Mutex, PoisonError};

const SCHEMA: Schema = Schema {
    product: "Test",
    store: "Scope",
    migrations: &[Migration::sql(1, "CREATE TABLE notes (text TEXT NOT NULL)")],
};

thread_local! {
    static CALLER: Cell<Option<&'static str>> = const { Cell::new(None) };
}

struct Leave;

impl Drop for Leave {
    fn drop(&mut self) {
        CALLER.set(None);
    }
}

fn capture() -> CallerScope {
    let caller = CALLER.get();
    Box::new(move |work| {
        let _leave = Leave;
        CALLER.set(caller);
        work();
    })
}

#[tokio::test]
async fn store_work_runs_for_its_caller_even_if_it_panics() -> Result<(), Box<dyn std::error::Error>>
{
    set_caller_scope(capture);
    let store = Store::open(Location::Memory, SCHEMA, StoreOptions::default()).await?;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let note = |what: &'static str| {
        let seen = Arc::clone(&seen);
        move || {
            seen.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((what, CALLER.get()));
        }
    };

    CALLER.set(Some("first"));
    let (write, after) = (note("write"), note("after the commit"));
    store
        .write_then(
            move |tx| {
                write();
                tx.execute("INSERT INTO notes VALUES ('kept')", [])
                    .map(|_| PostCommit::new((), ()))
            },
            move |()| after(),
        )
        .await??;
    CALLER.set(Some("second"));
    let write = note("panicking write");
    let panicked = store
        .write(move |tx| -> Result<(), StoreError> {
            write();
            tx.execute("DELETE FROM notes", [])?;
            std::panic::resume_unwind(Box::new("halfway"))
        })
        .await;
    assert!(matches!(panicked, Err(StoreError::Panicked)));
    CALLER.set(None);
    let write = note("write for nobody");
    store
        .write(move |_| {
            write();
            Ok::<_, StoreError>(())
        })
        .await??;
    CALLER.set(Some("third"));
    let read = note("read");
    let count: i64 = store
        .read(move |tx| {
            read();
            tx.query_row("SELECT COUNT(*) FROM notes", [], |row| row.get(0))
        })
        .await??;
    assert_eq!(count, 1, "the panicking write was rolled back");
    assert_eq!(
        *seen.lock().unwrap_or_else(PoisonError::into_inner),
        [
            ("write", Some("first")),
            ("after the commit", Some("first")),
            ("panicking write", Some("second")),
            ("write for nobody", None),
            ("read", Some("third")),
        ]
    );
    Ok(())
}
