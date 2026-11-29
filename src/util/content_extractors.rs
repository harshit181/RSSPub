use crate::models::{CustomExtractorConfig, ContentProcessor, OutputMode, ProcessorType};
use arc_swap::ArcSwap;
use dom_query::Document;
use dom_smoothie::{CandidateSelectMode, Config, TextMode};
use reqwest::Client;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

static DOMAIN_OVERRIDES: OnceLock<ArcSwap<HashMap<String, Arc<ContentProcessor>>>> = OnceLock::new();

pub fn refresh_domain_overrides(overrides: Vec<(String, ContentProcessor)>) {
    let map: HashMap<String, Arc<ContentProcessor>> = overrides
        .into_iter()
        .map(|(k, v)| (k, Arc::new(v)))
        .collect();
    
    match DOMAIN_OVERRIDES.get() {
        Some(swap) => swap.store(Arc::new(map)),
        None => { let _ = DOMAIN_OVERRIDES.set(ArcSwap::from_pointee(map)); }
    }
}

pub fn get_domain_override(url: &str) -> Option<Arc<ContentProcessor>> {
    let domain = extract_domain(url)?;
    DOMAIN_OVERRIDES.get()?.load().get(&domain).cloned()
}

pub trait ContentExtractor: Send + Sync {
    fn extract(&self, html: &str, url: &str) -> anyhow::Result<(String, String)>;
}

pub struct DefaultExtractor;

impl ContentExtractor for DefaultExtractor {
    fn extract(&self, html: &str, url: &str) -> anyhow::Result<(String, String)> {
        let cfg = Config {
            text_mode: TextMode::Markdown,
            ..Default::default()
        };
        let mut readability = dom_smoothie::Readability::new(html, Some(url), Some(cfg))?;
        let extracted = readability
            .parse()
            .map_err(|e| anyhow::anyhow!("DomSmoothie error: {:?}", e))?;
        Ok((extracted.title, extracted.content.to_string()))
    }
}

pub struct DomSmoothieExtractor;

impl ContentExtractor for DomSmoothieExtractor {
    fn extract(&self, html: &str, url: &str) -> anyhow::Result<(String, String)> {
        let cfg = Config {
            text_mode: TextMode::Markdown,
            candidate_select_mode: CandidateSelectMode::DomSmoothie,
            ..Default::default()
        };
        let mut readability = dom_smoothie::Readability::new(html, Some(url), Some(cfg))?;
        let extracted = readability
            .parse()
            .map_err(|e| anyhow::anyhow!("DomSmoothie error: {:?}", e))?;
        Ok((extracted.title, extracted.content.to_string()))
    }
}

pub struct TextOnlyExtractor;

impl ContentExtractor for TextOnlyExtractor {
    fn extract(&self, html: &str, url: &str) -> anyhow::Result<(String, String)> {
        let cfg = Config {
            text_mode: TextMode::Markdown,
            candidate_select_mode: CandidateSelectMode::DomSmoothie,
            ..Default::default()
        };
        let mut readability = dom_smoothie::Readability::new(html, Some(url), Some(cfg))?;
        let extracted = readability
            .parse()
            .map_err(|e| anyhow::anyhow!("TextOnly error: {:?}", e))?;
        
        let content_html = extracted.content.to_string();
        let doc = Document::from(content_html.as_str());
        if let Some(images) = doc.try_select("img") {
            images.remove();
        }
        
        Ok((extracted.title, doc.html().to_string()))
    }
}

pub struct CustomExtractor {
    pub config: CustomExtractorConfig,
}

impl CustomExtractor {
    pub fn new(yaml_config: &str) -> anyhow::Result<Self> {
        let config: CustomExtractorConfig = serde_yaml::from_str(yaml_config)
            .map_err(|e| anyhow::anyhow!("Invalid YAML config: {}", e))?;
        Ok(Self { config })
    }
}

impl ContentExtractor for CustomExtractor {
    fn extract(&self, html: &str, _url: &str) -> anyhow::Result<(String, String)> {
        let use_text_mode = self.config.output_mode == OutputMode::Text;

        let document = Document::from(html);

        let title = match document.try_select("title") {
            None => {"Untitled".to_string()},
            Some(x) => {x.text().to_string()}
        };


        let cleaned_html = html.to_string();
        let doc = Document::from(cleaned_html.as_str());
        let discard_selector =&self.config.discard.join(", ");
        let selector =&self.config.selector.join(", ");
        match doc.try_select(discard_selector) {
            None => {}
            Some(dd) => {dd.remove()}
        };
        let mut selected_content =doc.try_select(selector);
        let mut content=String::new();

        while let Some(selected) =selected_content{
            if use_text_mode {
                content=selected.text().to_string();
            }
            else{
                let temp=selected.html().to_string();
                content=format!("{} {}",content,temp);
            }
            selected.select(selector).remove();
            selected_content=selected.try_select(selector);
        }
        let content=content.to_string();

        Ok((title, content))
    }
}
pub fn create_extractor(processor: Option<&ContentProcessor>) -> anyhow::Result<Box<dyn ContentExtractor>> {
    let processor_type = processor.map(|p| p.processor).unwrap_or(ProcessorType::Default);

    match processor_type {
        ProcessorType::DomSmoothie => Ok(Box::new(DomSmoothieExtractor)),
        ProcessorType::TextOnly => Ok(Box::new(TextOnlyExtractor)),
        ProcessorType::Custom => {
            let custom_config = processor
                .and_then(|p| p.custom_config.as_ref())
                .ok_or_else(|| anyhow::anyhow!("Custom processor requires custom_config"))?;
            Ok(Box::new(CustomExtractor::new(custom_config)?))
        }
        ProcessorType::Default => Ok(Box::new(DefaultExtractor)),
    }
}

pub fn extract_domain(url: &str) -> Option<String> {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_lowercase()))
}

pub async fn fetch_full_content(client: &Client, url: &str) -> anyhow::Result<(String, String)> {
    fetch_full_content_with_processor(client, url, None).await
}
pub async fn fetch_full_content_with_processor(
    client: &Client,
    url: &str,
    processor: Option<&ContentProcessor>,
) -> anyhow::Result<(String, String)> {
    let html = client.get(url).send().await?.text().await?;

    let extractor = if let Some(content_processor) = get_domain_override(url) {
        create_extractor(Some(&*content_processor))?
    } else {
        create_extractor(processor)?
    };
    
    extractor.extract(&html, url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    static OVERRIDE_TEST_LOCK: Mutex<()> = Mutex::new(());

    const SAMPLE_HTML: &str = r#"<!DOCTYPE html>
<html>
<head><title>Sample Article Title</title></head>
<body>
  <nav>Navigation Menu</nav>
  <article class="main-article">
    <h1>Sample Article Title</h1>
    <p>This is a detailed paragraph about Rust programming and EPUB generation. It contains enough meaningful text so readability extractors recognize it as the primary article body.</p>
    <p>Second paragraph with more details and an image below to verify image extraction and removal.</p>
    <img src="https://example.com/photo.jpg" alt="Photo" />
    <div class="ads">Buy stuff now!</div>
  </article>
  <footer>Copyright 2026</footer>
</body>
</html>"#;

    async fn spawn_mock_html_server(html: String) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            for _ in 0..4 {
                if let Ok((mut socket, _)) = listener.accept().await {
                    let body = html.clone();
                    tokio::spawn(async move {
                        let mut buf = [0u8; 1024];
                        let _ = socket.read(&mut buf).await;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = socket.write_all(resp.as_bytes()).await;
                    });
                }
            }
        });
        (format!("http://{}", addr), handle)
    }

    #[test]
    fn test_extract_domain() {
        assert_eq!(extract_domain("https://Example.COM/path?a=1"), Some("example.com".to_string()));
        assert_eq!(extract_domain("http://sub.blog.org:8080/article"), Some("sub.blog.org".to_string()));
        assert_eq!(extract_domain("mailto:user@example.com"), None);
        assert_eq!(extract_domain("not-a-valid-url"), None);
    }

    #[test]
    fn test_default_dom_smoothie_and_text_only_extractors() {
        let (title, content) = DefaultExtractor.extract(SAMPLE_HTML, "https://example.com/post").unwrap();
        assert!(title.contains("Sample Article Title"));
        assert!(content.contains("Rust programming"));

        let (title2, content2) = DomSmoothieExtractor.extract(SAMPLE_HTML, "https://example.com/post").unwrap();
        assert!(title2.contains("Sample Article Title"));
        assert!(content2.contains("Rust programming"));

        let (title3, content3) = TextOnlyExtractor.extract(SAMPLE_HTML, "https://example.com/post").unwrap();
        assert!(title3.contains("Sample Article Title"));
        assert!(content3.contains("Rust programming"));
        assert!(!content3.contains("<img"), "TextOnlyExtractor must strip img tags");
    }

    #[test]
    fn test_custom_extractor_html_text_discard_and_missing_title() {
        let html_cfg = "selector:\n  - article.main-article\ndiscard:\n  - .ads\noutput_mode: html\n";
        let ext = CustomExtractor::new(html_cfg).unwrap();
        let (title, content) = ext.extract(SAMPLE_HTML, "https://example.com/post").unwrap();
        assert_eq!(title, "Sample Article Title");
        assert!(content.contains("Rust programming"));
        assert!(!content.contains("Buy stuff now!"));
        assert!(!content.contains("Navigation Menu"));

        let text_cfg = "selector:\n  - article.main-article\ndiscard:\n  - .ads\noutput_mode: text\n";
        let ext_text = CustomExtractor::new(text_cfg).unwrap();
        let (_, text_content) = ext_text.extract(SAMPLE_HTML, "https://example.com/post").unwrap();
        assert!(text_content.contains("Rust programming"));
        assert!(!text_content.contains("<p>"));
        assert!(!text_content.contains("Buy stuff now!"));

        let no_title_html = "<div><p>Body only</p></div>";
        let div_ext = CustomExtractor::new("selector:\n  - div\n").unwrap();
        let (untitled, body) = div_ext.extract(no_title_html, "https://example.com").unwrap();
        assert_eq!(untitled, "Untitled");
        assert!(body.contains("Body only"));

        assert!(CustomExtractor::new(":::invalid yaml::: [").is_err());
    }

    #[test]
    fn test_create_extractor_variants_and_errors() {
        assert!(create_extractor(None).is_ok());

        let default_proc = ContentProcessor { id: None, processor: ProcessorType::Default, custom_config: None };
        assert!(create_extractor(Some(&default_proc)).is_ok());

        let smoothie_proc = ContentProcessor { id: None, processor: ProcessorType::DomSmoothie, custom_config: None };
        assert!(create_extractor(Some(&smoothie_proc)).is_ok());

        let text_proc = ContentProcessor { id: None, processor: ProcessorType::TextOnly, custom_config: None };
        assert!(create_extractor(Some(&text_proc)).is_ok());

        let custom_missing = ContentProcessor { id: None, processor: ProcessorType::Custom, custom_config: None };
        assert!(create_extractor(Some(&custom_missing)).is_err());

        let custom_bad_yaml = ContentProcessor {
            id: None,
            processor: ProcessorType::Custom,
            custom_config: Some("[invalid".to_string()),
        };
        assert!(create_extractor(Some(&custom_bad_yaml)).is_err());

        let custom_valid = ContentProcessor {
            id: None,
            processor: ProcessorType::Custom,
            custom_config: Some("selector:\n  - p\n".to_string()),
        };
        assert!(create_extractor(Some(&custom_valid)).is_ok());
    }

    #[test]
    fn test_domain_override_lookup_and_refresh() {
        let _guard = OVERRIDE_TEST_LOCK.lock().unwrap();
        refresh_domain_overrides(vec![(
            "override.example.com".to_string(),
            ContentProcessor {
                id: Some(1),
                processor: ProcessorType::TextOnly,
                custom_config: None,
            },
        )]);

        let found = get_domain_override("https://OVERRIDE.EXAMPLE.COM/news/1").unwrap();
        assert_eq!(found.processor, ProcessorType::TextOnly);
        assert!(get_domain_override("https://other.example.com/news/1").is_none());
        assert!(get_domain_override("not-a-url").is_none());

        // Refresh replaces previous overrides
        refresh_domain_overrides(vec![]);
        assert!(get_domain_override("https://override.example.com/news/1").is_none());
    }

    #[tokio::test]
    async fn test_fetch_full_content_with_processor_and_domain_override() {
        let (base_url, handle) = spawn_mock_html_server(SAMPLE_HTML.to_string()).await;
        let client = Client::new();
        let article_url = format!("{}/post", base_url);

        // Uses feed processor (Custom text mode) when no domain override exists
        let custom_proc = ContentProcessor {
            id: None,
            processor: ProcessorType::Custom,
            custom_config: Some("selector:\n  - article\noutput_mode: text\n".to_string()),
        };
        let (title, content) = fetch_full_content_with_processor(&client, &article_url, Some(&custom_proc))
            .await
            .unwrap();
        assert_eq!(title, "Sample Article Title");
        assert!(content.contains("Rust programming"));
        assert!(!content.contains("<p>"));

        // Domain override takes precedence over feed processor
        {
            let _guard = OVERRIDE_TEST_LOCK.lock().unwrap();
            let domain = extract_domain(&article_url).unwrap();
            refresh_domain_overrides(vec![(
                domain,
                ContentProcessor {
                    id: Some(10),
                    processor: ProcessorType::Custom,
                    custom_config: Some("selector:\n  - footer\noutput_mode: text\n".to_string()),
                },
            )]);

            let (_, overridden_content) = fetch_full_content_with_processor(&client, &article_url, Some(&custom_proc))
                .await
                .unwrap();
            assert!(overridden_content.contains("Copyright 2026"));
            assert!(!overridden_content.contains("Rust programming"));

            refresh_domain_overrides(vec![]);
        }

        handle.abort();
    }
}