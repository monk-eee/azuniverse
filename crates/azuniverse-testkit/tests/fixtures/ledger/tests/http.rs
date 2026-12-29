// Fixture: tests that a product marks with the operations they send.

// covers: demo-vault GetSecret
#[test]
fn reads_a_secret() {}

/// Reads an old version.
// covers: demo-vault GetSecret
// covers: demo-vault GetSecrets
#[tokio::test(flavor = "multi_thread")]
async fn reads_an_old_version_and_lists() {}

// covers: other-service ListThings
#[test]
fn belongs_to_another_ledger() {}