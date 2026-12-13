use jiff::Timestamp;
use rusqlite::{params, Connection};
use crate::models::{Category, CategoryPosition};

pub fn add_category(conn: &Connection, name: &str) -> rusqlite::Result<i64> {
    let next_position: i64 = conn
        .query_row("SELECT COALESCE(MAX(position), -1) + 1 FROM categories", [], |row| row.get(0))
        .unwrap_or(0);

    conn.execute(
        "INSERT INTO categories (name, position, created_at) VALUES (?1, ?2, ?3)",
        params![name, next_position, Timestamp::now().to_string()],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn update_category(conn: &Connection, id: i64, name: &str) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE categories SET name = ?1 WHERE id = ?2",
        params![name, id],
    )?;
    Ok(())
}

pub fn get_categories(conn: &Connection) -> rusqlite::Result<Vec<Category>> {
    let mut stmt = conn.prepare("SELECT id, name, position FROM categories ORDER BY position ASC")?;
    let iter = stmt.query_map([], |row| {
        Ok(Category {
            id: Some(row.get(0)?),
            name: row.get(1)?,
            position: row.get(2)?,
        })
    })?;

    let mut cats = Vec::new();
    for curr in iter { cats.push(curr?); }
    Ok(cats)
}

pub fn get_category_names_by_ids(conn: &Connection, ids: &[i64]) -> rusqlite::Result<Vec<String>> {
    let mut names = Vec::new();
    let mut stmt = conn.prepare("SELECT name FROM categories WHERE id = ?1")?;
    for id in ids {
        if let Ok(name) = stmt.query_row(params![id], |row| row.get(0)) {
            names.push(name);
        }
    }
    Ok(names)
}

pub fn reorder_categories(conn: &Connection, positions: &Vec<CategoryPosition>) -> rusqlite::Result<()> {
    let mut stmt = conn.prepare("UPDATE categories SET position = ?1 WHERE id = ?2")?;
    for x in positions {
        stmt.execute(params![x.position, x.id])?;
    }
    Ok(())
}

pub fn delete_category(conn: &Connection, id: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM categories WHERE id = ?1", params![id])?;
    Ok(())
}

pub fn update_feed_category(conn: &Connection, feed_id: i64, category_id: Option<i64>) -> rusqlite::Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute("DELETE FROM feed_category WHERE feed_id = ?1", params![feed_id])?;
    if let Some(cat_id) = category_id {
        tx.execute("INSERT INTO feed_category (feed_id, category_id) VALUES (?1, ?2)", params![feed_id, cat_id])?;
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{feed_db, schema_init};

    #[test]
    fn test_category_crud_reorder_and_names() {
        let conn = schema_init::init_db(":memory:").unwrap();

        let id1 = add_category(&conn, "Tech").unwrap();
        let id2 = add_category(&conn, "Science").unwrap();
        let id3 = add_category(&conn, "World").unwrap();

        // Duplicate name fails due to UNIQUE constraint
        assert!(add_category(&conn, "Tech").is_err());

        let cats = get_categories(&conn).unwrap();
        assert_eq!(cats.len(), 3);
        assert_eq!(cats[0].name, "Tech");
        assert_eq!(cats[0].position, 0);
        assert_eq!(cats[1].name, "Science");
        assert_eq!(cats[1].position, 1);
        assert_eq!(cats[2].name, "World");
        assert_eq!(cats[2].position, 2);

        update_category(&conn, id2, "Popular Science").unwrap();
        let names = get_category_names_by_ids(&conn, &[id3, 9999, id2]).unwrap();
        assert_eq!(names, vec!["World", "Popular Science"]);
        assert!(get_category_names_by_ids(&conn, &[]).unwrap().is_empty());

        reorder_categories(
            &conn,
            &vec![
                CategoryPosition { id: id3, position: 0 },
                CategoryPosition { id: id1, position: 1 },
                CategoryPosition { id: id2, position: 2 },
            ],
        )
        .unwrap();
        let reordered = get_categories(&conn).unwrap();
        assert_eq!(reordered.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), vec!["World", "Tech", "Popular Science"]);

        delete_category(&conn, id1).unwrap();
        assert_eq!(get_categories(&conn).unwrap().len(), 2);
    }

    #[test]
    fn test_update_feed_category_assign_reassign_and_clear() {
        let conn = schema_init::init_db(":memory:").unwrap();
        let cat1 = add_category(&conn, "News").unwrap();
        let cat2 = add_category(&conn, "Tech").unwrap();
        let feed_id = feed_db::add_feed(&conn, "https://example.com/rss", Some("Example"), 0).unwrap();

        update_feed_category(&conn, feed_id, Some(cat1)).unwrap();
        assert_eq!(feed_db::get_feeds(&conn).unwrap()[0].category_id, Some(cat1));

        update_feed_category(&conn, feed_id, Some(cat2)).unwrap();
        let feeds = feed_db::get_feeds(&conn).unwrap();
        assert_eq!(feeds[0].category_id, Some(cat2));
        assert_eq!(feeds[0].category.as_deref(), Some("2.Tech"));

        update_feed_category(&conn, feed_id, None).unwrap();
        let feeds = feed_db::get_feeds(&conn).unwrap();
        assert_eq!(feeds[0].category_id, None);
        assert_eq!(feeds[0].category, None);
    }
}