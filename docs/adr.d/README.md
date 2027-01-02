# Architecture decision records

The [specification](../specs/azuniverse.md) describes the target.
An ADR records a bounded choice, alternatives, consequences and falsifiable
verification criteria. Start with the [template](template.md).

## Status

A decision remains **Proposed** until reviewed and its implementing change
merges, then becomes **Accepted**. A later replacement marks the earlier
record **Superseded by ADR-NNNN**. **Rejected** and **Deprecated** retain
decisions and their history. Status is not proof that all verification
criteria have been met; record missing evidence explicitly.

Number records consecutively from 0001, with no gaps or duplicate numbers.
Keep each status identical here and in the record. The
[docs audit](../../scripts/audit-docs.py) checks this relationship.
Coordinate number reservations when branches proceed in parallel.

| Record | Status |
| --- | --- |
| [ADR-0001: Adopt Azuifer repository conventions](0001-adopt-azuifer-conventions.md) | Accepted |
| [ADR-0002: Extract a service-independent platform without changing products](0002-extract-service-independent-platform.md) | Accepted |
| [ADR-0003: Introduce the Cargo workspace and extract the clock crate](0003-workspace-and-clock-crate.md) | Accepted |
| [ADR-0004: Extract the shared runtime crate](0004-runtime-crate.md) | Accepted |
| [ADR-0005: Extract the seed loading and payload crate](0005-seed-crate.md) | Accepted |
| [ADR-0006: Extract guarded SQLite storage and add a writer thread with a WAL reader pool](0006-store-crate.md) | Accepted |
| [ADR-0007: Extract bearer validation and add a local issuer for the identity crate](0007-identity-crate.md) | Accepted |
| [ADR-0008: Adopt the Microsoft Oxidizer platform stack verified by Azuifer v0.4.0](0008-adopt-microsoft-oxidizer-platform.md) | Accepted |
| [ADR-0009: Add service-independent event delivery](0009-events-crate.md) | Accepted |
| [ADR-0010: Add the optional `azuniverse` host binary](0010-host-binary.md) | Accepted |
| [ADR-0011: Harden 0.2.0 platform contracts for Azuifer and Azcipher adoption](0011-v020-downstream-adoption-contracts.md) | Accepted |
| [ADR-0012: Lightweight Modern Azuniverse UI — Full-Family Resource Explorers & Control Plane](0012-modern-lightweight-azuniverse-ui.md) | Accepted |
| [ADR-0013: Live Authenticated Storage Explorer, Queue Visibility & Universal Host Registration](0013-live-storage-explorer-and-queue-visibility.md) | Accepted |
| [ADR-0014: Run GitHub and Azure Repos locally with Azforge](0014-azforge.md) | Accepted |
| [ADR-0015: Serve the Workbench from an official container image](0015-workbench-container.md) | Accepted |
| [ADR-0016: Stream explorer transfers, page previews and measure Workbench startup](0016-stream-explorer-transfers.md) | Accepted |
| [ADR-0017: Check Host and Origin on every admin listener](0017-check-host-and-origin-on-admin-listeners.md) | Accepted |
| [ADR-0018: Give the admin listener its own address](0018-give-the-admin-listener-its-own-address.md) | Accepted |
| [ADR-0019: Let a product survive a panic in a single request](0019-survive-panics-in-single-requests.md) | Accepted |
| [ADR-0020: Share one set of test clock routes](0020-share-one-set-of-test-clock-routes.md) | Accepted |
| [ADR-0021: Keep keys and databases private to the user](0021-keep-keys-and-databases-private.md) | Accepted |
| [ADR-0022: Adopt ranked principles for the Azuniverse family](0022-adopt-family-principles.md) | Accepted |
| [ADR-0023: Enforce injected time, randomness and configuration with Clippy](0023-enforce-injected-time-randomness-and-configuration.md) | Accepted |
| [ADR-0024: Name every operation, refuse unsupported ones by name, and generate coverage ledgers](0024-name-operations-and-generate-coverage-ledgers.md) | Accepted |
| [ADR-0025: Give store entries versions and conditional writes](0025-store-entry-versions-and-conditional-writes.md) | Accepted |
| [ADR-0026: Select local leaves by server name](0026-select-local-leaves-by-server-name.md) | Accepted |
| [ADR-0027: Share one directory through Microsoft Graph](0027-share-one-directory-through-graph.md) | Accepted |
| [ADR-0028: Replay documented commands against the workspace build](0028-replay-documented-commands.md) | Accepted |
| [ADR-0029: Report every change when a seed is imported from outside the machine](0029-import-report-and-id-map.md) | Accepted |
| ADR-0030: Family documentation | Reserved |
| [ADR-0031: Authenticate the admin API](0031-authenticate-the-admin-api.md) | Accepted |
| [ADR-0032: Replay documented commands in every product](0032-replay-documented-commands-in-every-product.md) | Accepted |
| [ADR-0033: Issue product certificates from the host CA](0033-issue-product-certificates-from-the-host-ca.md) | Proposed |
