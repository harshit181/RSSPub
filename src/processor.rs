use crate::epub_gen::CoverTextConfig;
use crate::models::{Feed, GeneralConfig, ReadItLaterArticle};
use crate::{epub_gen, feed};
use anyhow::Result;
use jiff::{SignedDuration, Timestamp};
use reqwest::Client;
use rusqlite::Connection;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tracing::{info, warn};
use crate::feed::{Article, ArticleSource};
use crate::util::{content_extractors, EPUB_TIMESTAMP_FORMAT, READ_IT_LATER_SLUG};

pub const READ_IT_LATER_COVER_TEXT_CONTEXT: &str = "Read it later";

pub async fn generate_and_save(
    feeds: Vec<Feed>,
    db: &Arc<Mutex<Connection>>,
    output_dir: &str,
    fetch_since_hours_override: Option<i32>,
    cover_text_context: Option<String>,
) -> Result<String> {
    let started_at = Timestamp::now();
    info!("Fetching {} feeds...", feeds.len());

    let (fetched_feeds, errors) = feed::fetch_feeds(&feeds).await;

    let (since, image_timeout, cover_text, title) = {
        let conn = db.lock().map_err(|_| anyhow::anyhow!("DB lock failed"))?;
        let config = crate::db::get_general_config(&conn)?;
        let title = crate::db::get_rss_title(&conn)?;
        let fetch_since_hours = fetch_since_hours_override.unwrap_or(config.fetch_since_hours);
        let cover_text = cover_text_config_from_general_config(&config, cover_text_context);
        (
            Timestamp::now()
                .checked_sub(SignedDuration::from_hours(fetch_since_hours as i64))?,
            config.image_timeout_seconds,
            cover_text,
            title,
        )
    };
    info!("Filtering items since: {}", since);
    let articles = feed::filter_items(fetched_feeds, errors, since).await;

    if articles.is_empty() {
        return Err(anyhow::anyhow!("No articles found in the last 24 hours."));
    }

    let filename = rss_epub_filename(&title, started_at);
    let filepath = format!("{output_dir}/{filename}");
    generate_epub_from_articles(&filepath, &articles, image_timeout, cover_text, Some(&title)).await?;
    Ok(filename)
}

async fn generate_epub_from_articles(
    output_path: &str,
    articles: &[Article],
    image_timeout: i32,
    cover_text: CoverTextConfig,
    base_title: Option<&str>,
) -> Result<()> {
    let temp_path = get_temp_file_path(output_path);
    info!("Generating EPUB to temporary file: {:?}", temp_path);
    let file = std::fs::File::create(&temp_path)?;

    let result = match base_title {
        Some(title) => epub_gen::generate_epub_data_with_title(articles, file, image_timeout, cover_text, title).await,
        None => epub_gen::generate_epub_data(articles, file, image_timeout, cover_text).await,
    };
    match result {
        Ok(_) => {
            info!("EPUB generation successful. moving to {}", output_path);
            std::fs::rename(&temp_path, output_path)?;
            Ok(())
        }
        Err(e) => {
            let _ = std::fs::remove_file(&temp_path);
            Err(anyhow::anyhow!("Failed to generate EPUB: {}", e))
        }
    }?;
    Ok(())
}

fn get_temp_file_path(output_path: &str) -> PathBuf {
    let output_path_obj = std::path::Path::new(output_path);
    let parent_dir = output_path_obj
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."));
    let temp_filename = format!(
        "{}.part",
        output_path_obj
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
    );
    let temp_path = parent_dir.join(&temp_filename);
    temp_path
}

fn rss_epub_filename(title: &str, timestamp: Timestamp) -> String {
    // Keep the title safe as a filename and URL path segment.
    let slug = title
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("_")
        .to_ascii_lowercase();
    let slug = slug[..slug.len().min(200)].trim_end_matches('_');
    let slug = match slug {
        "" => "rss_digest",
        READ_IT_LATER_SLUG => "read_it_later_rss",
        _ => slug,
    };
    format!("{slug}_{}.epub", timestamp.strftime(EPUB_TIMESTAMP_FORMAT))
}

pub fn cover_text_config_from_general_config(
    config: &GeneralConfig,
    context: Option<String>,
) -> CoverTextConfig {
    CoverTextConfig {
        enabled: config.cover_text_enabled,
        color: config.cover_text_color,
        position: config.cover_text_position,
        size: config.cover_text_size,
        context,
    }
}

pub async fn generate_read_it_later_epub(
    articles: Vec<ReadItLaterArticle>,
    output_dir: &str,
    image_timeout: i32,
    cover_text: CoverTextConfig,
) -> Result<String> {
    let filename = format!(
        "{READ_IT_LATER_SLUG}_{}.epub",
        Timestamp::now().strftime(EPUB_TIMESTAMP_FORMAT)
    );
    let filepath = format!("{}/{}", output_dir, filename);

    info!("Fetching content for {} Read It Later articles...", articles.len());

    let client = crate::util::get_client();

    let mut fetched_articles = Vec::new();

    fetch_all_article_with_content(articles, &client, &mut fetched_articles).await;

    if fetched_articles.is_empty() {
        return Err(anyhow::anyhow!("No content could be fetched."));
    }
    generate_epub_from_articles(&filepath, &fetched_articles, image_timeout, cover_text, None).await?;
    Ok(filename)
}

async fn fetch_all_article_with_content(articles: Vec<ReadItLaterArticle>, client: &Client, fetched_articles: &mut Vec<Article>) {
    for article in articles {
        info!("Fetching: {}", article.url);
        match content_extractors::fetch_full_content(&client, &article.url).await {
            Ok((title, content)) => {
                let article_source=ArticleSource { source: "Read It Later".to_string(), position: 0, category: None };
                fetched_articles.push(crate::feed::Article {
                    title,
                    link: article.url.clone(),
                    content,
                    pub_date: article
                        .created_at
                        .parse::<Timestamp>()
                        .unwrap_or_else(|_| Timestamp::now()),
                    article_source,
                });
            }
            Err(e) => {
                warn!("Failed to fetch {}: {}", article.url, e);
                let article_source=ArticleSource { source: "Read It Later Errors".to_string(), position: 0, category: None };
                fetched_articles.push(crate::feed::Article {
                    title: format!("Error: {}", article.url),
                    link: article.url.clone(),
                    content: format!("<p>Failed to fetch content: {}</p>", e),
                    pub_date: Timestamp::now(),
                    article_source,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[tokio::test]
    async fn uses_base_title_for_rss_filename_and_epub_metadata() {
        let date = "2026-12-02T08:09:10Z".parse::<Timestamp>().unwrap();
        assert_eq!(rss_epub_filename("RSS Digest", date), "rss_digest_20261202_080910.epub");
        assert_eq!(rss_epub_filename("../Bulletin", date), "bulletin_20261202_080910.epub");
        assert_eq!(rss_epub_filename("News & Notes", date), "news_notes_20261202_080910.epub");
        assert_eq!(rss_epub_filename("Read It Later", date), "read_it_later_rss_20261202_080910.epub");

        let title = "Daily Dispatch";
        let dir = tempfile::tempdir().unwrap();
        let filename = rss_epub_filename(title, date);
        assert_eq!(filename, "daily_dispatch_20261202_080910.epub");
        let path = dir.path().join(filename);
        let articles = [Article {
            title: "Article".to_string(),
            link: "https://example.com/article".to_string(),
            content: "<p>Article content</p>".to_string(),
            pub_date: date,
            article_source: ArticleSource { source: "Example Feed".to_string(), position: 0, category: None },
        }];
        generate_epub_from_articles(path.to_str().unwrap(), &articles, 10, CoverTextConfig::default(), Some(title))
            .await.unwrap();
        let mut archive = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
        let mut opf = String::new();
        archive.by_name("OEBPS/content.opf").unwrap().read_to_string(&mut opf).unwrap();
        let metadata_date = opf.split_once("<dc:title>Daily Dispatch - ").unwrap().1
            .split_once("</dc:title>").unwrap().0;
        assert!(jiff::civil::Date::strptime("%Y-%m-%d", metadata_date).is_ok());
    }
}
