//! One-off hosted Linux measurement. Print only CPU lists and reader counts.
use azuniverse_runtime::{boot, exec};
use azuniverse_store::{Location, Schema, Store, StoreOptions};
use std::{fs, io, thread, time::Duration};

fn here(label: &str) {
    println!(
        "affinity {label}: {:?}, {:?}",
        super::allowed_cpus(),
        thread::available_parallelism()
    );
}

pub fn watchers(pid: u32) -> io::Result<()> {
    for entry in fs::read_dir(format!("/proc/{pid}/task"))? {
        let path = entry?.path();
        let name = fs::read_to_string(path.join("comm")).unwrap_or_default();
        if name.trim() == "stdin-shutdown" {
            let status = fs::read_to_string(path.join("status"))?;
            println!(
                "affinity stdin-shutdown: {:?}",
                status.lines().find(|s| s.starts_with("Cpus_allowed_list:"))
            );
        }
    }
    Ok(())
}

pub fn report() {
    here("caller");
    let result = boot::block_on(|_| async {
        here("root");
        exec::spawn(async { here("spawn") }).await.ok()?;
        exec::spawn_balanced(async { here("balanced") })
            .await
            .ok()?;
        thread::spawn(|| here("raw thread")).join().ok()?;
        exec::spawn_blocking(|| here("blocking")).await.ok()?;
        for explicit in [true, false] {
            let schema = Schema {
                product: "Demo",
                store: "Items",
                migrations: &[],
            };
            let opts = StoreOptions::default();
            let store = if explicit {
                Store::open_with(Location::Memory, schema, opts, exec::spawner()).await
            } else {
                Store::open(Location::Memory, schema, opts).await
            }
            .ok()?;
            println!(
                "affinity store explicit={explicit} readers={}",
                store.reader_count()
            );
            store
                .read(|_| {
                    here("reader");
                    Ok::<_, ()>(())
                })
                .await
                .ok()?
                .ok()?;
            store
                .write(|_| {
                    here("writer");
                    Ok::<_, ()>(())
                })
                .await
                .ok()?
                .ok()?;
            store.close().await.ok()?;
        }
        let wait = Duration::from_secs(10);
        azuniverse_bench::measure_startup(wait, || async {
            here("bench startup");
            Ok::<_, ()>(())
        })
        .await
        .ok()?;
        let config = azuniverse_bench::RunConfig {
            concurrency: 1,
            max_iterations: 1,
            warmup_per_worker: 0,
            max_duration: wait,
        };
        azuniverse_bench::run(config, |_| async {
            here("bench workload");
            Ok::<_, ()>(())
        })
        .await
        .ok()?;
        Some(())
    });
    println!("affinity probe result: {result:?}");
}
