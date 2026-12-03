use std::sync::{Arc, LazyLock};
use axum::body::Body;
use axum::Json;
use axum::http::{header, StatusCode};
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use regex::Regex;
use tracing::info;
use crate::models::{AppState, GenerateRequest};
use crate::{email, processor, util};
use crate::db::feed_db;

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
    download_latest_in_dir(util::EPUB_OUTPUT_DIR, false).await
}


pub async fn download_latest_readlater() -> Result<Response, (StatusCode, String)> {
    download_latest_in_dir(util::EPUB_OUTPUT_DIR, true).await
}

async fn download_latest_in_dir(
    dir_path: &str,
    read_it_later: bool,
) -> Result<Response, (StatusCode, String)> {
    static EPUB_FILENAME: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^([a-z0-9_-]+)_([0-9]{8}_[0-9]{6})\.epub$").unwrap()
    });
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
            if let Some(parts) = EPUB_FILENAME.captures(&name) {
                if (&parts[1] == util::READ_IT_LATER_SLUG) == read_it_later {
                    matching_files.push((parts[2].to_string(), name));
                }
            }
        }
    }

    let (_, latest_filename) = matching_files.into_iter().max().ok_or((
        StatusCode::NOT_FOUND,
        "No matching EPUB files found".to_string(),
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
    async fn test_download_latest_in_dir() {
        let dir = TempDir::new().unwrap();
        let dir_str = dir.path().to_str().unwrap();

        // 404 when no matching file
        let err = download_latest_in_dir(dir_str, false)
            .await
            .unwrap_err();
        assert_eq!(err.0, StatusCode::NOT_FOUND);

        std::fs::File::create(dir.path().join("rss_digest_20260101_080000.epub")).unwrap();
        std::fs::File::create(dir.path().join("rss_digest_20260105_090000.epub")).unwrap();
        std::fs::File::create(dir.path().join("read_it_later_20260104_100000.epub")).unwrap();
        std::fs::File::create(dir.path().join("daily_dispatch_20260106_090000.epub")).unwrap();
        std::fs::File::create(dir.path().join("read_it_later_digest_20260106_080000.epub")).unwrap();
        std::fs::File::create(dir.path().join("rss_digest_99999999.epub.part")).unwrap();

        let rss_resp = download_latest_in_dir(dir_str, false)
            .await
            .unwrap();
        assert_eq!(rss_resp.status(), StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(
            rss_resp.headers().get(header::LOCATION).unwrap(),
            "/epubs/daily_dispatch_20260106_090000.epub"
        );

        let ril_resp = download_latest_in_dir(dir_str, true)
            .await
            .unwrap();
        assert_eq!(ril_resp.status(), StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(
            ril_resp.headers().get(header::LOCATION).unwrap(),
            "/epubs/read_it_later_20260104_100000.epub"
        );
    }
}
