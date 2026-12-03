use std::sync::LazyLock;
use regex::Regex;
use ammonia::Builder;
pub(crate) mod content_extractors;
pub mod client;

pub use client::get_client;

pub const EPUB_OUTPUT_DIR: &str = "epubs";
pub const COVER_LOCATION: &str = "static/cover.jpg";
pub const DEFAULT_RSS_TITLE: &str = "RSS Digest";
pub const EPUB_TIMESTAMP_FORMAT: &str = "%Y%m%d_%H%M%S";
pub const READ_IT_LATER_SLUG: &str = "read_it_later";
pub fn clean_html(html: &str) -> String {
    let mut builder = Builder::new();
    builder.add_tags(&[
        "img",
        "p",
        "br",
        "b",
        "i",
        "strong",
        "em",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "ul",
        "ol",
        "li",
        "blockquote",
        "hr",
        "a",
        "div",
        "span",
    ]);
    builder.add_generic_attributes(&["src", "href", "alt", "title", "class", "id"]);
    builder.clean(html).to_string()
}

pub fn fix_xhtml(html: &str) -> String {
    let mut fixed = html.to_string();
    static AMP_REGEX: LazyLock<Regex> =LazyLock::new(|| Regex::new(r"&([a-zA-Z][a-zA-Z0-9]*;|#\d+;|#x[0-9a-fA-F]+;)?").unwrap());
    fixed = AMP_REGEX
        .replace_all(&fixed, |caps: &regex::Captures| {
            if caps.get(1).is_some() {
                caps[0].to_string()
            } else {
                "&amp;".to_string()
            }
        })
        .to_string();
    // &nbsp; is not a valid named entity in XHTML/EPUB; replace with numeric equivalent
    fixed = fixed.replace("&nbsp;", "&#160;");
    static ATTR_REGEX: LazyLock<Regex> =LazyLock::new(|| Regex::new(r#"\b(alt|title)\s*=\s*(?:"([^"]*)"|'([^']*)')"#).unwrap());
    fixed = ATTR_REGEX
        .replace_all(&fixed, |caps: &regex::Captures| {
            let attr_name = &caps[1];

            let (quote, value) = if let Some(val) = caps.get(2) {
                ("\"", val.as_str())
            } else {
                ("'", caps.get(3).unwrap().as_str())
            };

            let escaped_value = value.replace("<", "&lt;");
            format!("{}={}{}{}", attr_name, quote, escaped_value, quote)
        })
        .to_string();
    static IMG_REGEX: LazyLock<Regex> =LazyLock::new(|| Regex::new(r"<img([^>]*[^/])>").unwrap());
    fixed = IMG_REGEX.replace_all(&fixed, "<img$1 />").to_string();
    static BR_REGEX: LazyLock<Regex> =LazyLock::new(|| Regex::new(r"<br\s*>").unwrap());
    fixed = BR_REGEX.replace_all(&fixed, "<br />").to_string();
    static HR_REGEX: LazyLock<Regex> =LazyLock::new(|| Regex::new(r"<hr\s*>").unwrap());
    fixed = HR_REGEX.replace_all(&fixed, "<hr />").to_string();

    fixed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_clean_html_preserves_safe_tags_and_strips_dangerous_ones() {
        let input = r#"<div class="post" id="p1"><h2>Heading</h2><p>Hello <strong>world</strong> and <a href="https://example.com" title="link">link</a></p><img src="https://example.com/a.jpg" alt="pic"><script>alert(1)</script><style>body{}</style><iframe src="https://evil.com"></iframe><a href="javascript:alert(1)" onclick="bad()">click</a></div>"#;
        let cleaned = clean_html(input);

        assert!(cleaned.contains(r#"<div class="post" id="p1">"#));
        assert!(cleaned.contains("<h2>Heading</h2>"));
        assert!(cleaned.contains("<strong>world</strong>"));
        assert!(cleaned.contains(r#"href="https://example.com""#));
        assert!(cleaned.contains(r#"src="https://example.com/a.jpg""#));
        assert!(!cleaned.contains("<script"));
        assert!(!cleaned.contains("alert(1)"));
        assert!(!cleaned.contains("<style"));
        assert!(!cleaned.contains("<iframe"));
        assert!(!cleaned.contains("onclick"));
        assert!(!cleaned.contains("javascript:"));
    }

    #[test]
    fn test_fix_xhtml_escapes_entities_attributes_and_self_closes_void_tags() {
        let input = r#"<p>A & B &amp; &lt;tag&gt; &#169; &#x1F600; space&nbsp;here</p><img src="a.jpg" alt="1 < 2" title='x < y'><br><br   ><hr><hr  ><img src="b.jpg" />"#;
        let fixed = fix_xhtml(input);

        assert!(fixed.contains("A &amp; B &amp; &lt;tag&gt; &#169; &#x1F600; space&#160;here"));
        assert!(fixed.contains(r#"alt="1 &lt; 2""#));
        assert!(fixed.contains("title='x &lt; y'"));
        assert!(fixed.contains(r#"<img src="a.jpg" alt="1 &lt; 2" title='x &lt; y' />"#));
        assert!(fixed.contains("<br />"));
        assert!(!fixed.contains("<br>"));
        assert!(!fixed.contains("<br   >"));
        assert!(fixed.contains("<hr />"));
        assert!(!fixed.contains("<hr>"));
        assert!(!fixed.contains("<hr  >"));
        assert!(fixed.contains(r#"<img src="b.jpg" />"#));
    }
}
