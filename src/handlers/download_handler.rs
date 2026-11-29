use std::sync::Arc;
use axum::body::Body;
use axum::Json;
use axum::http::{header, StatusCode};
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use tracing::info;
use crate::models::{AppState, GenerateRequest};
use crate::{email, processor, util};
use crate::db::feed_db;

const RSS_DIGEST: &'static str = "rss_digest_";
const READ_IT_LATER: &'static str = "read_it_later_";

pub async fn list_downloads() -> Result<Json<Vec<String>>, (StatusCode, String)> {
    list_downloads_in_dir(util::EPUB_OUTPUT_DIR).await
}

async fn list_downloads_in_dir(dir_path: &str) -> Result<Json<Vec<String>>, (StatusCode, String)> {
    let mut files = Vec::new();
    let mut entries = tokio::fs::read_dir(dir_path)
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Failed to read downloads: {}", e),
            )
        })?;

    while let Some(entry) = entries.next_entry().await.map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Failed to read entry: {}", e),
        )
    })? {
        if let Ok(name) = entry.file_name().into_string() {
            if name.ends_with(".epub") {
                files.push(name);
            }
        }
    }

    files.sort_by(|a, b| b.cmp(a));
    Ok(Json(files))
}

pub async fn generate_epub_adhoc(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<GenerateRequest>,
) -> Result<StatusCode, (StatusCode, String)> {
    info!("Received request to generate EPUB");

    let feeds_to_fetch = if payload.feeds.is_empty() {
        let db = state.db.lock().map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "DB lock failed".to_string(),
            )
        })?;
        let stored_feeds =
            feed_db::get_feeds(&db).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        stored_feeds
    } else {
        payload.feeds
    };

    if feeds_to_fetch.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            "No feeds provided and no stored feeds found.".to_string(),
        ));
    }

    let db_clone = state.db.clone();

    tokio::spawn(async move {
        info!("Starting background EPUB generation...");
        match processor::generate_and_save(feeds_to_fetch, &db_clone, util::EPUB_OUTPUT_DIR, None, None).await
        {
            Ok(filename) => {
                info!("Background generation completed successfully: {}", filename);
                match  email::check_and_send_email(db_clone, &filename, None).await {
                    Ok(_ok) => {}
                    Err(_error) => {}
                }
            }
            Err(e) => {
                tracing::error!("Failed to error: {}", e);
            }
        }
    });

    Ok(StatusCode::ACCEPTED)
}


pub async fn download_latest_rss() -> Result<Response, (StatusCode, String)> {
    download_latest_by_prefix(RSS_DIGEST).await
}


pub async fn download_latest_readlater() -> Result<Response, (StatusCode, String)> {
    download_latest_by_prefix(READ_IT_LATER).await
}

async fn download_latest_by_prefix(prefix: &str) -> Result<Response, (StatusCode, String)> {
    download_latest_by_prefix_in_dir(util::EPUB_OUTPUT_DIR, prefix).await
}

async fn download_latest_by_prefix_in_dir(
    dir_path: &str,
    prefix: &str,
) -> Result<Response, (StatusCode, String)> {
    let mut matching_files = Vec::new();
    let mut entries = tokio::fs::read_dir(dir_path)
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Failed to read downloads directory: {}", e),
            )
        })?;

    while let Some(entry) = entries.next_entry().await.map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Failed to read entry: {}", e),
        )
    })? {
        if let Ok(name) = entry.file_name().into_string() {
            if name.starts_with(prefix) && name.ends_with(".epub") {
                matching_files.push(name);
            }
        }
    }

    matching_files.sort_by(|a, b| b.cmp(a));

    let latest_filename = matching_files.first().ok_or((
        StatusCode::NOT_FOUND,
        format!("No epub files found with prefix '{}'", prefix),
    ))?;

    let redirect_path = format!("/epubs/{}", latest_filename);

    Ok(Response::builder()
        .status(StatusCode::TEMPORARY_REDIRECT)
        .header(header::LOCATION, redirect_path)
        .body(Body::empty())
        .unwrap()
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[tokio::test]
    async fn test_list_downloads_in_dir_sorts_and_filters() {
        let dir = TempDir::new().unwrap();
        std::fs::File::create(dir.path().join("rss_digest_20260101_080000.epub")).unwrap();
        std::fs::File::create(dir.path().join("rss_digest_20260102_080000.epub")).unwrap();
        std::fs::File::create(dir.path().join("read_it_later_20260103_080000.epub")).unwrap();
        std::fs::File::create(dir.path().join("ignore.txt")).unwrap();
        std::fs::File::create(dir.path().join("temp.epub.part")).unwrap();

        let Json(files) = list_downloads_in_dir(dir.path().to_str().unwrap())
            .await
            .unwrap();
        assert_eq!(
            files,
            vec![
                "rss_digest_20260102_080000.epub",
                "rss_digest_20260101_080000.epub",
                "read_it_later_20260103_080000.epub",
            ]
        );

        let err = list_downloads_in_dir("/nonexistent_rpub_downloads_dir")
            .await
            .unwrap_err();
        assert_eq!(err.0, StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[tokio::test]
    async fn test_download_latest_by_prefix_in_dir() {
        let dir = TempDir::new().unwrap();
        let dir_str = dir.path().to_str().unwrap();

        // 404 when no matching file
        let err = download_latest_by_prefix_in_dir(dir_str, RSS_DIGEST)
            .await
            .unwrap_err();
        assert_eq!(err.0, StatusCode::NOT_FOUND);

        std::fs::File::create(dir.path().join("rss_digest_20260101_080000.epub")).unwrap();
        std::fs::File::create(dir.path().join("rss_digest_20260105_090000.epub")).unwrap();
        std::fs::File::create(dir.path().join("read_it_later_20260104_100000.epub")).unwrap();
        std::fs::File::create(dir.path().join("rss_digest_99999999.epub.part")).unwrap();

        let rss_resp = download_latest_by_prefix_in_dir(dir_str, RSS_DIGEST)
            .await
            .unwrap();
        assert_eq!(rss_resp.status(), StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(
            rss_resp.headers().get(header::LOCATION).unwrap(),
            "/epubs/rss_digest_20260105_090000.epub"
        );

        let ril_resp = download_latest_by_prefix_in_dir(dir_str, READ_IT_LATER)
            .await
            .unwrap();
        assert_eq!(ril_resp.status(), StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(
            ril_resp.headers().get(header::LOCATION).unwrap(),
            "/epubs/read_it_later_20260104_100000.epub"
        );
    }
}

