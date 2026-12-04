//! Installs the Oxidizer allocator through this crate's re-export, exactly as a
//! product `main.rs` would, under the workspace's `unsafe_code = "forbid"`.

azuniverse_runtime::rallocator::rallocator!(backend = dynamic, default = system);

#[test]
fn the_reexported_allocator_serves_allocations() {
    let values: Vec<u64> = (0..10_000).collect();
    let text = values
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(",");
    assert_eq!(values.iter().sum::<u64>(), 49_995_000);
    assert!(text.len() > 40_000);
    let reallocated: Vec<u8> = Vec::with_capacity(1)
        .into_iter()
        .chain(text.bytes())
        .collect();
    assert_eq!(reallocated.len(), text.len());
}
