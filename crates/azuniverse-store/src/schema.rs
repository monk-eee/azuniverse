use rusqlite::Connection;

use crate::StoreError;

/// One forward-only schema step, keyed by the `PRAGMA user_version` it leaves
/// behind. Versions need not be consecutive.
#[derive(Debug, Clone, Copy)]
pub struct Migration {
    version: u32,
    step: Step,
}

#[derive(Debug, Clone, Copy)]
enum Step {
    Sql(&'static str),
    Function(fn(&rusqlite::Transaction<'_>) -> rusqlite::Result<()>),
}

impl Migration {
    /// A migration that runs a SQL batch.
    pub const fn sql(version: u32, sql: &'static str) -> Self {
        Self {
            version,
            step: Step::Sql(sql),
        }
    }

    /// A migration that runs Rust code, for data rewrites SQL cannot express.
    pub const fn function(
        version: u32,
        apply: fn(&rusqlite::Transaction<'_>) -> rusqlite::Result<()>,
    ) -> Self {
        Self {
            version,
            step: Step::Function(apply),
        }
    }

    /// The `user_version` this migration leaves behind.
    pub const fn version(&self) -> u32 {
        self.version
    }
}

/// A product store's schema: its names for refusal messages and its ordered
/// migrations.
#[derive(Debug, Clone, Copy)]
pub struct Schema {
    /// The product, such as `"Azuifer"`.
    pub product: &'static str,
    /// The store within the product, such as `"Queue"`.
    pub store: &'static str,
    /// Migrations in strictly increasing version order.
    pub migrations: &'static [Migration],
}

impl Schema {
    /// The newest version this build writes; 0 with no migrations.
    pub fn supported(&self) -> i64 {
        self.migrations
            .last()
            .map_or(0, |migration| i64::from(migration.version))
    }

    fn validate(&self) -> Result<(), StoreError> {
        let increasing = self
            .migrations
            .windows(2)
            .all(|pair| matches!(pair, [a, b] if a.version < b.version));
        let positive = self
            .migrations
            .first()
            .is_none_or(|first| first.version > 0);
        if increasing && positive {
            Ok(())
        } else {
            Err(StoreError::InvalidMigrations)
        }
    }

    /// Refuses a database newer than this schema without changing it.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NewerSchema`].
    pub fn require_known(&self, found: i64) -> Result<(), StoreError> {
        let supported = self.supported();
        if found > supported {
            return Err(StoreError::NewerSchema {
                product: self.product,
                store: self.store,
                found,
                supported,
            });
        }
        Ok(())
    }

    /// Applies every migration above the stored version, each in its own
    /// transaction together with its `user_version` stamp.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError`] for invalid migrations, a newer database, or a
    /// failed migration (whose transaction is rolled back).
    pub fn migrate(&self, db: &mut Connection) -> Result<(), StoreError> {
        self.validate()?;
        let current = user_version(db)?;
        self.require_known(current)?;
        for migration in self
            .migrations
            .iter()
            .filter(|migration| i64::from(migration.version) > current)
        {
            let tx = db.transaction()?;
            match migration.step {
                Step::Sql(sql) => tx.execute_batch(sql)?,
                Step::Function(apply) => apply(&tx)?,
            }
            tx.pragma_update(None, "user_version", migration.version)?;
            tx.commit()?;
        }
        Ok(())
    }
}

/// The stored `PRAGMA user_version`.
///
/// # Errors
///
/// Returns the SQLite error.
pub fn user_version(db: &Connection) -> rusqlite::Result<i64> {
    db.pragma_query_value(None, "user_version", |row| row.get(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error;

    type TestResult = Result<(), Box<dyn Error>>;

    const MIGRATIONS: &[Migration] = &[
        Migration::sql(
            1,
            "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT NOT NULL)",
        ),
        Migration::sql(
            3,
            "ALTER TABLE items ADD COLUMN size INTEGER NOT NULL DEFAULT 0",
        ),
        Migration::function(7, |tx| {
            tx.execute(
                "INSERT INTO items (name) VALUES ('created-by-function')",
                [],
            )
            .map(|_| ())
        }),
    ];

    const SCHEMA: Schema = Schema {
        product: "Demo",
        store: "Items",
        migrations: MIGRATIONS,
    };

    fn count(db: &Connection) -> rusqlite::Result<i64> {
        db.query_row("SELECT COUNT(*) FROM items", [], |row| row.get(0))
    }

    #[test]
    fn migrations_apply_once_across_gaps_and_reruns() -> TestResult {
        let mut db = Connection::open_in_memory()?;
        SCHEMA.migrate(&mut db)?;
        assert_eq!(user_version(&db)?, 7);
        assert_eq!(count(&db)?, 1);
        SCHEMA.migrate(&mut db)?;
        assert_eq!(count(&db)?, 1, "a second run applies nothing");
        Ok(())
    }

    #[test]
    fn only_migrations_above_the_stored_version_run() -> TestResult {
        let mut db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT NOT NULL)")?;
        db.pragma_update(None, "user_version", 1)?;
        SCHEMA.migrate(&mut db)?;
        let size: i64 = db.query_row("SELECT size FROM items", [], |row| row.get(0))?;
        assert_eq!((user_version(&db)?, size), (7, 0));
        Ok(())
    }

    #[test]
    fn a_newer_database_is_refused_and_left_alone() -> TestResult {
        let mut db = Connection::open_in_memory()?;
        db.execute_batch("PRAGMA user_version = 99; CREATE TABLE added_later (x)")?;
        let error = SCHEMA.migrate(&mut db).err();
        assert!(matches!(
            error,
            Some(StoreError::NewerSchema {
                found: 99,
                supported: 7,
                ..
            })
        ));
        let message = error.map(|error| error.to_string()).unwrap_or_default();
        assert!(
            message.contains("Items storage was written by a newer Demo"),
            "{message}"
        );
        assert_eq!(user_version(&db)?, 99, "the version is not lowered");
        Ok(())
    }

    #[test]
    fn a_failing_migration_rolls_back_with_its_stamp() -> TestResult {
        const BROKEN: &[Migration] = &[
            Migration::sql(1, "CREATE TABLE ok (x)"),
            Migration::sql(2, "CREATE TABLE half (x); INSERT INTO missing VALUES (1)"),
        ];
        let schema = Schema {
            migrations: BROKEN,
            ..SCHEMA
        };
        let mut db = Connection::open_in_memory()?;
        assert!(matches!(
            schema.migrate(&mut db),
            Err(StoreError::Sqlite(_))
        ));
        assert_eq!(user_version(&db)?, 1);
        let half: i64 = db.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name = 'half'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(half, 0);
        Ok(())
    }

    #[test]
    fn unordered_or_zero_versions_are_rejected_before_any_change() -> TestResult {
        for migrations in [
            &[
                Migration::sql(2, "CREATE TABLE a (x)"),
                Migration::sql(1, "CREATE TABLE b (x)"),
            ][..],
            &[
                Migration::sql(1, "CREATE TABLE a (x)"),
                Migration::sql(1, "CREATE TABLE b (x)"),
            ][..],
            &[Migration::sql(0, "CREATE TABLE a (x)")][..],
        ] {
            let schema = Schema {
                migrations: Box::leak(migrations.to_vec().into_boxed_slice()),
                ..SCHEMA
            };
            let mut db = Connection::open_in_memory()?;
            assert!(matches!(
                schema.migrate(&mut db),
                Err(StoreError::InvalidMigrations)
            ));
            assert_eq!(user_version(&db)?, 0);
        }
        Ok(())
    }
}
