use crate::{db, email, processor};
use anyhow::Result;
use rusqlite::Connection;
use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_cron_scheduler::{Job, JobScheduler};
use tracing::{error, info};
use crate::db::category_db;
use crate::db::feed_db;

const RSS: &'static str = "rss";
const READ_IT_LATER: &'static str = "read_it_later";

pub async fn init_scheduler(db_conn: Arc<Mutex<Connection>>) -> Result<JobScheduler> {
    let sched = JobScheduler::new().await?;

    let cleanup_db = db_conn.clone();
    let cleanup_job = Job::new_async("0 0 * * * *", move |_uuid, _l| {
        let db = cleanup_db.clone();
        Box::pin(async move {
            info!("Running cleanup task...");
            if let Err(e) = cleanup_old_files(db).await {
                error!("Cleanup failed: {}", e);
            }
        })
    })?;
    sched.add(cleanup_job).await?;

    let schedules = {
        let conn = db_conn
            .lock()
            .map_err(|_| anyhow::anyhow!("DB lock failed"))?;
        db::get_schedules(&conn)?
    };

    for schedule in schedules {
        if schedule.active {
            let db_clone = db_conn.clone();
            let job_type = schedule.schedule_type.clone();
            let category_ids = schedule.category_ids.clone();
            let override_to_email = schedule.override_to_email.clone();
            let fetch_since_hours_override = schedule.fetch_since_hours_override;
            info!("Adding schedule: {}", schedule.cron_expression);

            match Job::new_async(schedule.cron_expression.as_str(), move |_uuid, _l| {
                let db = db_clone.clone();
                let job_type = job_type.clone();
                let category_ids = category_ids.clone();
                let override_to_email = override_to_email.clone();
                Box::pin(async move {
                    info!("Running scheduled generation for type: {}", job_type);
                    if job_type == RSS {
                        if let Err(e) = run_scheduled_generation(
                            db,
                            category_ids,
                            override_to_email,
                            fetch_since_hours_override,
                        ).await
                        {
                            error!("Scheduled generation (RSS) failed: {}", e);
                        }
                    } else if job_type == READ_IT_LATER {
                        if let Err(e) = run_read_it_later_generation(db, override_to_email).await {
                            error!("Scheduled generation (Read It Later) failed: {}", e);
                        }
                    } else {
                        error!("Unknown schedule type: {}", job_type);
                    }
                })
            }) {
                Ok(job) => {
                    sched.add(job).await?;
                }
                Err(e) => error!(
                    "Failed to create job for schedule {}: {}",
                    schedule.cron_expression, e
                ),
            }
        }
    }

    sched.start().await?;
    Ok(sched)
}

async fn run_scheduled_generation(
    db: Arc<Mutex<Connection>>,
    category_ids: Vec<i64>,
    override_to_email: Option<String>,
    fetch_since_hours_override: Option<i32>,
) -> Result<()> {
    let (feeds, cover_text_context) = {
        let conn = db.lock().map_err(|_| anyhow::anyhow!("DB lock failed"))?;
        let cover_text_context = schedule_category_context(&conn, &category_ids)?;
        if category_ids.is_empty() {
            (feed_db::get_feeds(&conn)?, cover_text_context)
        } else {
            let mut deduped_feeds = Vec::new();
            let mut seen_feed_ids = HashSet::new();

            for category_id in &category_ids {
                for feed in feed_db::get_feeds_by_category(&conn, *category_id)? {
                    let feed_id = feed.id.unwrap_or_default();
                    if seen_feed_ids.insert(feed_id) {
                        deduped_feeds.push(feed);
                    }
                }
            }

            deduped_feeds.sort_by_key(|feed| feed.position);
            (deduped_feeds, cover_text_context)
        }
    };

    if feeds.is_empty() {
        info!("No feeds to generate.");
        return Ok(());
    }

    let filename = processor::generate_and_save(
        feeds,
        &db,
        crate::util::EPUB_OUTPUT_DIR,
        fetch_since_hours_override,
        Some(cover_text_context),
    ).await?;
    info!("Scheduled generation completed: {}", filename);
    email::check_and_send_email(db, &filename, override_to_email.as_deref()).await?;

    Ok(())
}

async fn run_read_it_later_generation(
    db: Arc<Mutex<Connection>>,
    override_to_email: Option<String>,
) -> Result<()> {
    let (articles, image_timeout, cover_text) = {
        let conn = db.lock().map_err(|_| anyhow::anyhow!("DB lock failed"))?;
        let articles = db::get_read_it_later_articles(&conn, true)?;
        let config = db::get_general_config(&conn)?;
        let cover_text = processor::cover_text_config_from_general_config(
            &config,
            Some(processor::READ_IT_LATER_COVER_TEXT_CONTEXT.to_string()),
        );

        (articles, config.image_timeout_seconds, cover_text)
    };

    if articles.is_empty() {
        info!("No unread articles to deliver.");
        return Ok(());
    }
    let article_ids: Vec<i64> = articles.iter().filter_map(|a| a.id).collect();

    let filename = processor::generate_read_it_later_epub(
        articles,
        crate::util::EPUB_OUTPUT_DIR,
        image_timeout,
        cover_text,
    )
    .await?;
    info!("Read It Later generation completed: {}", filename);

    if !article_ids.is_empty() {
        match db.lock() {
            Ok(conn) => {
                if let Err(e) = db::mark_articles_as_read(&conn, &article_ids) {
                    error!("Failed to mark articles as read: {}", e);
                } else {
                    info!("Marked {} articles as read", article_ids.len());
                }
            }
            Err(_) => error!("Failed to lock DB to mark articles as read"),
        }
    }

    email::check_and_send_email(db, &filename, override_to_email.as_deref()).await?;
    Ok(())
}

fn schedule_category_context(conn: &Connection, category_ids: &[i64]) -> Result<String> {
    if category_ids.is_empty() {
        return Ok("All categories".to_string());
    }

    let names = category_db::get_category_names_by_ids(conn, category_ids)?;
    if names.is_empty() {
        Ok("All categories".to_string())
    } else {
        Ok(names.join(", "))
    }
}

pub async fn cleanup_old_files(db: Arc<Mutex<Connection>>) -> Result<()> {
    cleanup_old_files_in_dir(db, crate::util::EPUB_OUTPUT_DIR).await
}

async fn cleanup_old_files_in_dir(db: Arc<Mutex<Connection>>, output_dir: &str) -> Result<()> {
    let cleanup_after_hours = {
        let conn = db.lock().map_err(|_| anyhow::anyhow!("DB lock failed"))?;
        let config = crate::db::get_general_config(&conn)?;
        config.cleanup_after_hours.max(0) as u64
    };

    if !Path::new(output_dir).exists() {
        return Ok(());
    }

    let mut entries = tokio::fs::read_dir(output_dir).await?;
    while let Some(entry) = entries.next_entry().await? {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("epub") {
            continue;
        }

        let metadata = entry.metadata().await?;
        if metadata.is_file() {
            if let Ok(modified) = metadata.modified() {
                if modified.elapsed().unwrap_or_default() > Duration::from_secs(cleanup_after_hours * 3600) {
                    info!("Deleting old file: {:?}", path);
                    tokio::fs::remove_file(path).await?;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::schema_init;
    use crate::models::GeneralConfig;
    use std::time::SystemTime;
    use tempfile::TempDir;

    #[test]
    fn test_schedule_category_context() {
        let conn = schema_init::init_db(":memory:").unwrap();
        let cat1 = category_db::add_category(&conn, "Tech").unwrap();
        let cat2 = category_db::add_category(&conn, "Science").unwrap();

        assert_eq!(schedule_category_context(&conn, &[]).unwrap(), "All categories");
        assert_eq!(
            schedule_category_context(&conn, &[cat1, cat2]).unwrap(),
            "Tech, Science"
        );
        assert_eq!(
            schedule_category_context(&conn, &[9999]).unwrap(),
            "All categories"
        );
    }

    #[tokio::test]
    async fn test_cleanup_old_files_in_dir() {
        let conn = schema_init::init_db(":memory:").unwrap();
        db::update_general_config(
            &conn,
            &GeneralConfig {
                cleanup_after_hours: 1,
                ..Default::default()
            },
        )
        .unwrap();
        let db_arc = Arc::new(Mutex::new(conn));

        // Missing directory returns Ok(())
        assert!(cleanup_old_files_in_dir(db_arc.clone(), "/nonexistent_dir_rpub_test")
            .await
            .is_ok());

        let dir = TempDir::new().unwrap();
        let old_epub = dir.path().join("old.epub");
        let fresh_epub = dir.path().join("fresh.epub");
        let old_txt = dir.path().join("notes.txt");

        let old_time = SystemTime::now() - Duration::from_secs(7200);
        let f_old = std::fs::File::create(&old_epub).unwrap();
        f_old.set_modified(old_time).unwrap();
        std::fs::File::create(&fresh_epub).unwrap();
        let f_txt = std::fs::File::create(&old_txt).unwrap();
        f_txt.set_modified(old_time).unwrap();

        cleanup_old_files_in_dir(db_arc, dir.path().to_str().unwrap())
            .await
            .unwrap();

        assert!(!old_epub.exists(), "Old epub should be deleted");
        assert!(fresh_epub.exists(), "Fresh epub should be kept");
        assert!(old_txt.exists(), "Non-epub files should be ignored");
    }

    #[tokio::test]
    async fn test_run_scheduled_and_read_it_later_empty_states() {
        let conn = schema_init::init_db(":memory:").unwrap();
        let db_arc = Arc::new(Mutex::new(conn));

        assert!(run_scheduled_generation(db_arc.clone(), vec![], None, None)
            .await
            .is_ok());
        assert!(run_read_it_later_generation(db_arc, None).await.is_ok());
    }

    #[tokio::test]
    async fn test_init_scheduler_handles_valid_inactive_and_invalid_crons() {
        let conn = schema_init::init_db(":memory:").unwrap();
        db::add_schedule(&conn, "0 0 8 * * *", "rss", "UTC", &[], None, None).unwrap();
        db::add_schedule(&conn, "not a cron", "rss", "UTC", &[], None, None).unwrap();
        conn.execute(
            "INSERT INTO schedules (cron_expression, active, schedule_type, timezone, created_at) VALUES ('0 0 9 * * *', 0, 'read_it_later', 'UTC', '2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap();

        let db_arc = Arc::new(Mutex::new(conn));
        let mut sched = init_scheduler(db_arc).await.unwrap();
        sched.shutdown().await.unwrap();
    }
}

