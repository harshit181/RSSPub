use rusqlite::{Connection, Error};

fn has_column(conn: &Connection, table: &str, column: &str) -> bool {
    conn.query_row(
        &format!(
            "SELECT count(*) FROM pragma_table_info('{}') WHERE name=?1",
            table
        ),
        [column],
        |row| row.get::<_, i32>(0),
    )
    .unwrap_or(0)
        > 0
}

pub fn migrate_general_config_cleanup_after_hours(conn: &Connection) -> Result<(), Error> {
    if !has_column(conn, "general_config", "cleanup_after_hours") {
        conn.execute(
            "ALTER TABLE general_config ADD COLUMN cleanup_after_hours INTEGER NOT NULL DEFAULT 48",
            [],
        )?;
    }

    Ok(())
}

pub fn migrate_general_config_user_agent(conn: &Connection) -> Result<(), Error> {
    if !has_column(conn, "general_config", "user_agent") {
        conn.execute(
            "ALTER TABLE general_config ADD COLUMN user_agent TEXT",
            [],
        )?;
    }

    Ok(())
}

pub fn migrate_general_config_rss_title(conn: &Connection) -> Result<(), Error> {
    if !has_column(conn, "general_config", "rss_title") {
        conn.execute(
            "ALTER TABLE general_config ADD COLUMN rss_title TEXT NOT NULL DEFAULT 'RSS Digest'",
            [],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::schema_init;
    use tempfile::NamedTempFile;

    #[test]
    fn test_has_column_and_migrations_on_legacy_table() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute(
            "CREATE TABLE general_config (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                fetch_since_hours INTEGER NOT NULL DEFAULT 24,
                image_timeout_seconds INTEGER NOT NULL DEFAULT 45
            )",
            [],
        )
        .unwrap();

        assert!(has_column(&conn, "general_config", "fetch_since_hours"));
        assert!(!has_column(&conn, "general_config", "cleanup_after_hours"));
        assert!(!has_column(&conn, "general_config", "user_agent"));

        migrate_general_config_cleanup_after_hours(&conn).unwrap();
        assert!(has_column(&conn, "general_config", "cleanup_after_hours"));
        // Idempotent second call
        migrate_general_config_cleanup_after_hours(&conn).unwrap();

        migrate_general_config_user_agent(&conn).unwrap();
        assert!(has_column(&conn, "general_config", "user_agent"));
        // Idempotent second call
        migrate_general_config_user_agent(&conn).unwrap();
    }

    #[test]
    fn test_init_db_upgrades_legacy_db_and_is_idempotent() {
        let temp = NamedTempFile::new().unwrap();
        let path = temp.path().to_str().unwrap();

        {
            let conn = Connection::open(path).unwrap();
            conn.execute(
                "CREATE TABLE schedules (
                    id INTEGER PRIMARY KEY,
                    cron_expression TEXT NOT NULL,
                    active BOOLEAN NOT NULL DEFAULT 1,
                    timezone TEXT NOT NULL DEFAULT 'UTC',
                    created_at TEXT NOT NULL
                )",
                [],
            )
            .unwrap();
            conn.execute(
                "CREATE TABLE general_config (
                    id INTEGER PRIMARY KEY CHECK (id = 1),
                    fetch_since_hours INTEGER NOT NULL DEFAULT 24,
                    image_timeout_seconds INTEGER NOT NULL DEFAULT 45
                )",
                [],
            )
            .unwrap();
        }

        let conn = schema_init::init_db(path).unwrap();
        assert!(has_column(&conn, "schedules", "schedule_type"));
        assert!(has_column(&conn, "general_config", "cleanup_after_hours"));
        assert!(has_column(&conn, "general_config", "user_agent"));
        assert!(has_column(&conn, "general_config", "rss_title"));
        assert_eq!(crate::db::get_rss_title(&conn).unwrap(), "RSS Digest");
        crate::db::update_rss_title(&conn, "Daily Dispatch").unwrap();
        drop(conn);

        // Re-running init_db on already initialized DB should succeed
        let conn = schema_init::init_db(path).unwrap();
        assert_eq!(crate::db::get_rss_title(&conn).unwrap(), "Daily Dispatch");
    }
}
