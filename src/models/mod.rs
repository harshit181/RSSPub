use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use tokio::sync::Mutex as TokioMutex;
use tokio_cron_scheduler::JobScheduler;

pub mod epub_message;

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Feed {
    pub id: Option<i64>,
    pub url: String,
    pub name: Option<String>,
    #[serde(default)]
    pub concurrency_limit: usize,
    #[serde(default)]
    pub position: i64,
    pub feed_processor: ContentProcessor,
    #[serde(default)]
    pub category_id: Option<i64>,
    #[serde(default)]
    pub category: Option<String>,
}

#[derive(Deserialize)]
pub struct CategoryId {
    pub id: Option<i64>,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Category {
    pub id: Option<i64>,
    pub name: String,
    pub position: i64,
}

#[derive(Deserialize)]
pub struct ReorderCategoriesRequest {
    pub categories: Vec<CategoryPosition>,
}

#[derive(Deserialize)]
pub struct CategoryPosition {
    pub id: i64,
    pub position: i64,
}

#[derive(Deserialize)]
pub struct CreateCategoryRequest {
    pub name: String,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Schedule {
    pub id: Option<i64>,
    pub cron_expression: String,
    pub active: bool,
    #[serde(default = "default_schedule_type")]
    pub schedule_type: String,
    #[serde(default = "default_timezone")]
    pub timezone: String,
    #[serde(default)]
    pub category_ids: Vec<i64>,
    #[serde(default)]
    pub override_to_email: Option<String>,
    #[serde(default)]
    pub fetch_since_hours_override: Option<i32>,
}

fn default_schedule_type() -> String {
    "rss".to_string()
}

fn default_timezone() -> String {
    "UTC".to_string()
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct EmailConfig {
    pub smtp_host: String,
    pub smtp_port: u16,
    pub smtp_password: String,
    pub email_address: String,
    #[serde(default)]
    pub smtp_username: String,
    pub to_email: String,
    #[serde(default)]
    pub enable_auto_send: bool,
}

pub struct AppState {
    pub db: Arc<Mutex<rusqlite::Connection>>,
    pub scheduler: Arc<TokioMutex<JobScheduler>>,
    #[allow(dead_code)]
    pub http_client: reqwest::Client,
}

#[derive(Deserialize)]
pub struct GenerateRequest {
    #[serde(default)]
    pub feeds: Vec<Feed>,
}

#[derive(Deserialize)]
pub struct FeedRequest {
    pub url: String,
    pub name: Option<String>,
    #[serde(default)]
    pub concurrency_limit: usize,
    #[serde(default)]
    pub processor: Option<ProcessorType>,
    pub custom_config: Option<String>,
    #[serde(default)]
    pub category: Option<CategoryId>,
}

#[derive(Deserialize)]
pub struct ReorderFeedsRequest {
    pub feeds: Vec<FeedPosition>,
}

#[derive(Deserialize)]
pub struct FeedPosition {
    pub id: i64,
    pub position: i64,
}

#[derive(Serialize)]
pub struct ScheduleResponse {
    pub id: i64,
    pub time: String,
    pub active: bool,
    pub schedule_type: String,
    pub cron_expression: String,
    pub timezone: String,
    pub category_ids: Vec<i64>,
    pub override_to_email: Option<String>,
    pub fetch_since_hours_override: Option<i32>,
}

#[derive(Deserialize)]
pub struct AddScheduleRequest {
    pub hour: u32,
    pub minute: u32,
    #[serde(default = "default_timezone")]
    pub timezone: String,
    #[serde(default = "default_schedule_type")]
    pub schedule_type: String,
    #[serde(default = "default_frequency")]
    pub frequency: String,
    pub day_of_week: Option<u32>,
    pub day_of_month: Option<u32>,
    #[serde(default)]
    pub category_ids: Vec<i64>,
    #[serde(default)]
    pub override_to_email: Option<String>,
    #[serde(default)]
    pub fetch_since_hours_override: Option<i32>,
}

fn default_frequency() -> String {
    "daily".to_string()
}
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct ReadItLaterArticle {
    pub id: Option<i64>,
    pub url: String,
    pub read: bool,
    pub created_at: String,
}

#[derive(Deserialize)]
pub struct AddReadItLaterRequest {
    pub url: String,
}

#[derive(Deserialize)]
pub struct UpdateReadItLaterStatusRequest {
    pub read: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct GeneralConfig {
    pub fetch_since_hours: i32,
    #[serde(default = "default_timeout")]
    pub image_timeout_seconds: i32,
    #[serde(default)]
    pub cover_text_enabled: bool,
    #[serde(default = "default_cover_text_color")]
    pub cover_text_color: CoverTextColor,
    #[serde(default = "default_cover_text_position")]
    pub cover_text_position: CoverTextPosition,
    #[serde(default = "default_cover_text_size")]
    pub cover_text_size: CoverTextSize,
    #[serde(default = "default_cleanup_after_hours")]
    pub cleanup_after_hours: i32,
    #[serde(default)]
    pub user_agent: Option<String>,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            fetch_since_hours: 24,
            image_timeout_seconds: default_timeout(),
            cover_text_enabled: false,
            cover_text_color: default_cover_text_color(),
            cover_text_position: default_cover_text_position(),
            cover_text_size: default_cover_text_size(),
            cleanup_after_hours: default_cleanup_after_hours(),
            user_agent: None,
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum CoverTextColor {
    White,
    Black,
}

impl Default for CoverTextColor {
    fn default() -> Self {
        Self::White
    }
}

impl CoverTextColor {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::White => "white",
            Self::Black => "black",
        }
    }

    pub fn from_db(value: &str) -> Self {
        match value {
            "black" => Self::Black,
            _ => Self::White,
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum CoverTextPosition {
    TopLeft,
    TopRight,
    Center,
    BottomLeft,
    BottomRight,
}

impl Default for CoverTextPosition {
    fn default() -> Self {
        Self::BottomRight
    }
}

impl CoverTextPosition {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TopLeft => "top-left",
            Self::TopRight => "top-right",
            Self::Center => "center",
            Self::BottomLeft => "bottom-left",
            Self::BottomRight => "bottom-right",
        }
    }

    pub fn from_db(value: &str) -> Self {
        match value {
            "top-left" => Self::TopLeft,
            "top-right" => Self::TopRight,
            "center" => Self::Center,
            "bottom-left" => Self::BottomLeft,
            _ => Self::BottomRight,
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum CoverTextSize {
    Small,
    Medium,
    Large,
}

impl Default for CoverTextSize {
    fn default() -> Self {
        Self::Small
    }
}

impl CoverTextSize {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Small => "small",
            Self::Medium => "medium",
            Self::Large => "large",
        }
    }

    pub fn from_db(value: &str) -> Self {
        match value {
            "medium" => Self::Medium,
            "large" => Self::Large,
            _ => Self::Small,
        }
    }
}

fn default_cover_text_color() -> CoverTextColor {
    CoverTextColor::default()
}

fn default_cover_text_position() -> CoverTextPosition {
    CoverTextPosition::default()
}

fn default_cover_text_size() -> CoverTextSize {
    CoverTextSize::default()
}

fn default_timeout() -> i32 {
    45
}

fn default_cleanup_after_hours() -> i32 {
    48
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProcessorType {
    Default = 1,
    DomSmoothie = 2,
    Custom = 3,
    TextOnly = 4,
}

impl Default for ProcessorType {
    fn default() -> Self {
        ProcessorType::Default
    }
}

impl ProcessorType {
    pub fn from_i32(value: i32) -> Self {
        match value {
            2 => ProcessorType::DomSmoothie,
            3 => ProcessorType::Custom,
            4 => ProcessorType::TextOnly,
            _ => ProcessorType::Default,
        }
    }

    pub fn to_i32(self) -> i32 {
        self as i32
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct ContentProcessor {
    pub id: Option<i64>,
    pub processor: ProcessorType,
    pub custom_config: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum OutputMode {
    Text,
    Html,
}

impl Default for OutputMode {
    fn default() -> Self {
        OutputMode::Html
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct CustomExtractorConfig {
    #[serde(default)]
    pub selector: Vec<String>,
    #[serde(default)]
    pub discard: Vec<String>,
    #[serde(default)]
    pub output_mode: OutputMode,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct DomainOverride {
    pub id: Option<i64>,
    pub domain: String,
    pub processor: ProcessorType,
    pub custom_config: Option<String>,
    pub created_at: String,
}

#[derive(Deserialize)]
pub struct AddDomainOverrideRequest {
    pub domain: String,
    pub processor: ProcessorType,
    pub custom_config: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_general_config_defaults() {
        let cfg = GeneralConfig::default();
        assert_eq!(cfg.fetch_since_hours, 24);
        assert_eq!(cfg.image_timeout_seconds, 45);
        assert!(!cfg.cover_text_enabled);
        assert_eq!(cfg.cover_text_color, CoverTextColor::White);
        assert_eq!(cfg.cover_text_position, CoverTextPosition::BottomRight);
        assert_eq!(cfg.cover_text_size, CoverTextSize::Small);
        assert_eq!(cfg.cleanup_after_hours, 48);
        assert_eq!(cfg.user_agent, None);
    }

    #[test]
    fn test_general_config_serde_defaults() {
        let json = r#"{"fetch_since_hours": 12}"#;
        let cfg: GeneralConfig = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.fetch_since_hours, 12);
        assert_eq!(cfg.image_timeout_seconds, 45);
        assert!(!cfg.cover_text_enabled);
        assert_eq!(cfg.cover_text_color, CoverTextColor::White);
        assert_eq!(cfg.cover_text_position, CoverTextPosition::BottomRight);
        assert_eq!(cfg.cover_text_size, CoverTextSize::Small);
        assert_eq!(cfg.cleanup_after_hours, 48);
        assert_eq!(cfg.user_agent, None);
    }

    #[test]
    fn test_cover_text_enums_db_and_serde() {
        assert_eq!(CoverTextColor::White.as_str(), "white");
        assert_eq!(CoverTextColor::Black.as_str(), "black");
        assert_eq!(CoverTextColor::from_db("black"), CoverTextColor::Black);
        assert_eq!(CoverTextColor::from_db("white"), CoverTextColor::White);
        assert_eq!(CoverTextColor::from_db("unknown"), CoverTextColor::White);

        assert_eq!(CoverTextPosition::TopLeft.as_str(), "top-left");
        assert_eq!(CoverTextPosition::TopRight.as_str(), "top-right");
        assert_eq!(CoverTextPosition::Center.as_str(), "center");
        assert_eq!(CoverTextPosition::BottomLeft.as_str(), "bottom-left");
        assert_eq!(CoverTextPosition::BottomRight.as_str(), "bottom-right");
        assert_eq!(CoverTextPosition::from_db("top-left"), CoverTextPosition::TopLeft);
        assert_eq!(CoverTextPosition::from_db("top-right"), CoverTextPosition::TopRight);
        assert_eq!(CoverTextPosition::from_db("center"), CoverTextPosition::Center);
        assert_eq!(CoverTextPosition::from_db("bottom-left"), CoverTextPosition::BottomLeft);
        assert_eq!(CoverTextPosition::from_db("unknown"), CoverTextPosition::BottomRight);

        assert_eq!(CoverTextSize::Small.as_str(), "small");
        assert_eq!(CoverTextSize::Medium.as_str(), "medium");
        assert_eq!(CoverTextSize::Large.as_str(), "large");
        assert_eq!(CoverTextSize::from_db("medium"), CoverTextSize::Medium);
        assert_eq!(CoverTextSize::from_db("large"), CoverTextSize::Large);
        assert_eq!(CoverTextSize::from_db("other"), CoverTextSize::Small);

        let pos: CoverTextPosition = serde_json::from_str(r#""top-right""#).unwrap();
        assert_eq!(pos, CoverTextPosition::TopRight);
        assert_eq!(serde_json::to_string(&CoverTextColor::Black).unwrap(), r#""black""#);
        assert_eq!(serde_json::to_string(&CoverTextSize::Large).unwrap(), r#""large""#);
    }

    #[test]
    fn test_processor_type_conversions_and_serde() {
        assert_eq!(ProcessorType::default(), ProcessorType::Default);
        assert_eq!(ProcessorType::from_i32(1), ProcessorType::Default);
        assert_eq!(ProcessorType::from_i32(2), ProcessorType::DomSmoothie);
        assert_eq!(ProcessorType::from_i32(3), ProcessorType::Custom);
        assert_eq!(ProcessorType::from_i32(4), ProcessorType::TextOnly);
        assert_eq!(ProcessorType::from_i32(999), ProcessorType::Default);

        assert_eq!(ProcessorType::Default.to_i32(), 1);
        assert_eq!(ProcessorType::DomSmoothie.to_i32(), 2);
        assert_eq!(ProcessorType::Custom.to_i32(), 3);
        assert_eq!(ProcessorType::TextOnly.to_i32(), 4);

        let p: ProcessorType = serde_json::from_str(r#""dom_smoothie""#).unwrap();
        assert_eq!(p, ProcessorType::DomSmoothie);
        let p2: ProcessorType = serde_json::from_str(r#""text_only""#).unwrap();
        assert_eq!(p2, ProcessorType::TextOnly);
    }

    #[test]
    fn test_custom_extractor_config_and_request_defaults() {
        let yaml = "selector:\n  - article\n";
        let custom: CustomExtractorConfig = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(custom.selector, vec!["article"]);
        assert!(custom.discard.is_empty());
        assert_eq!(custom.output_mode, OutputMode::Html);

        let sched_req: AddScheduleRequest = serde_json::from_str(r#"{"hour": 8, "minute": 30}"#).unwrap();
        assert_eq!(sched_req.timezone, "UTC");
        assert_eq!(sched_req.schedule_type, "rss");
        assert_eq!(sched_req.frequency, "daily");
        assert!(sched_req.category_ids.is_empty());

        let gen_req: GenerateRequest = serde_json::from_str(r#"{}"#).unwrap();
        assert!(gen_req.feeds.is_empty());
    }
}

