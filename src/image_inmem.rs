use crate::models::epub_message::{CompletionMessage, EpubPart};
use anyhow::Result;
use image::ImageFormat;
use regex::Regex;
use reqwest::Client;
use std::any::Any;
use std::io::Cursor;
use std::sync::LazyLock;
use std::time::Duration;
use tokio::sync::mpsc::Sender;
use tracing::{error, info};
use uuid::Uuid;

pub async fn process_images(
    html: &str,
    tx_m: &Sender<CompletionMessage>,
    seq_id: &usize,
    timeout_seconds: u64,
) -> (String, usize) {
    let mut processed_html = html.to_string();

    static IMG_REGEX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"<img[^>]+src="([^"]+)"[^>]*>"#).unwrap());

    let client = crate::util::get_client();

    let mut matches = Vec::new();
    //TODO: compare performance regex vs dom_query
    for cap in IMG_REGEX.captures_iter(html) {
        if let Some(src) = cap.get(1) {
            matches.push(src.as_str().to_string());
        }
    }

    matches.sort();
    matches.dedup();
    let total_images = matches.len();
    for (i, src) in matches.into_iter().enumerate() {
        let client = client.clone();
        let src_clone = src.clone();
        let extension = "jpg";
        let uuid = Uuid::new_v4();
        let filename = format!("image_{}_{}.{}", uuid, i, extension);
        processed_html = processed_html.replace(&src, &filename);
        let tx_m = tx_m.clone();
        let sq = *seq_id;
        tokio::spawn(async move {
            info!("Processing image: {}", src_clone);
            match download_image(&client, &src_clone, timeout_seconds).await
            {
                    Ok((img_data, format)) => match resize_and_grayscale(img_data, format).await {
                        Ok(processed_data) => {
                            let mime_type = "image/jpeg".to_string();
                            let cursor = Cursor::new(processed_data);
                            let res_part = EpubPart::Resource {
                                filename,
                                content: Box::new(cursor),
                                mime_type,
                            };
                            let mut parts = Vec::new();
                            parts.push(res_part);
                            if let Err(_) = tx_m
                                .send(CompletionMessage {
                                    sequence_id: sq,
                                    parts,
                                })
                                .await
                            {
                                info!("Failed to send images {} (receiver might be closed)", i);
                            }
                            drop(tx_m);
                            Ok("Completed")
                        }
                        Err(e) => {
                            error!(
                                "error while processing image {} with error {}",
                                src_clone, e
                            );
                          return  send_empty_message_on_error(i, tx_m, sq).await;
                        }
                    },
                    Err(_e) => {
                        return send_empty_message_on_error(i, tx_m, sq).await;
                    }
                }
        });
    }

    (processed_html, total_images)
}

async fn send_empty_message_on_error(i: usize, tx_m: Sender<CompletionMessage>, sq: usize) ->Result<&'static str, &'static str> {
    if let Err(_) = tx_m
        .send(CompletionMessage {
            sequence_id: sq,
            parts: Vec::new(),
        })
        .await
    {
        info!("Failed to send images {} (Error)", i);
    }
    drop(tx_m);
    return Err("Failed");
}

async fn download_image(client: &Client, url: &str, timeout_seconds: u64) -> Result<(Vec<u8>, ImageFormat)> {
    let mut req = client.get(url);
    if timeout_seconds > 0 {
        req = req.timeout(Duration::from_secs(timeout_seconds));
    }
    let resp = req.send().await?;
    //let _content_length = &resp.content_length().unwrap_or(0);
    let bytes = resp.bytes().await?.to_vec();

    //info!("Image size is {}  {}", content_length, &bytes.capacity());

    let format = image::guess_format(&bytes)?;

    Ok((bytes, format))
}

async fn resize_and_grayscale(data: Vec<u8>, format: ImageFormat) -> Result<Vec<u8>> {
    let handle = tokio::spawn(async move {
        let img = image::load_from_memory_with_format(&data, format)?;
        let resized = img.resize(600, 800, image::imageops::FilterType::Nearest);
        drop(img);
        let grayscale = resized.grayscale();
        drop(resized);

        let mut buffer = Vec::new();
        let mut cursor = Cursor::new(&mut buffer);
        grayscale.write_to(&mut cursor, ImageFormat::Jpeg)?;
        Ok(buffer)
    });

    match handle.await {
        Ok(result) => result,
        Err(e) if e.is_panic() => {
            let msg = extract_panic_msg(e.into_panic());
            Err(anyhow::anyhow!("Tokio Task Panic: {}", msg))
        }
        Err(_) => Err(anyhow::anyhow!("Tokio Task Cancelled")),
    }
}
fn extract_panic_msg(payload: Box<dyn Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        return s.to_string();
    }
    if let Some(s) = payload.downcast_ref::<String>() {
        return s.clone();
    }
    "Unknown panic".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, GenericImageView, ImageBuffer, Rgb};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn make_test_png(width: u32, height: u32) -> Vec<u8> {
        let img: ImageBuffer<Rgb<u8>, Vec<u8>> = ImageBuffer::from_fn(width, height, |x, y| {
            Rgb([(x % 255) as u8, (y % 255) as u8, 128])
        });
        let dyn_img = DynamicImage::ImageRgb8(img);
        let mut buf = Vec::new();
        dyn_img.write_to(&mut Cursor::new(&mut buf), ImageFormat::Png).unwrap();
        buf
    }

    async fn spawn_image_server(png_bytes: Vec<u8>) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else { break };
                let png = png_bytes.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req.lines().next().unwrap_or("");
                    if first_line.contains("/good.png") {
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            png.len()
                        );
                        let _ = socket.write_all(header.as_bytes()).await;
                        let _ = socket.write_all(&png).await;
                    } else if first_line.contains("/corrupt.png") {
                        let body = b"not a valid image";
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = socket.write_all(header.as_bytes()).await;
                        let _ = socket.write_all(body).await;
                    } else {
                        let _ = socket
                            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                    }
                });
            }
        });
        (format!("http://{}", addr), handle)
    }

    #[tokio::test]
    async fn test_process_images_no_images() {
        let (tx, _rx) = tokio::sync::mpsc::channel(4);
        let html = "<p>Plain text without images</p>";
        let (processed, count) = process_images(html, &tx, &1, 5).await;
        assert_eq!(count, 0);
        assert_eq!(processed, html);
    }

    #[tokio::test]
    async fn test_process_images_deduplicates_resizes_and_handles_failures() {
        let large_png = make_test_png(1200, 1600);
        let (base_url, handle) = spawn_image_server(large_png).await;
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);

        let good_url = format!("{}/good.png", base_url);
        let bad_url = format!("{}/corrupt.png", base_url);
        let missing_url = format!("{}/missing.png", base_url);

        let html = format!(
            r#"<p><img src="{0}" /><img src="{0}" /><img src="{1}" /><img src="{2}" /></p>"#,
            good_url, bad_url, missing_url
        );

        let (processed, total_images) = process_images(&html, &tx, &42, 5).await;
        assert_eq!(total_images, 3, "Duplicate URLs should be deduplicated");
        assert!(!processed.contains(&good_url));
        assert!(!processed.contains(&bad_url));
        assert!(!processed.contains(&missing_url));

        let mut received_messages = Vec::new();
        for _ in 0..total_images {
            let msg = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .expect("timed out waiting for image message")
                .expect("channel closed early");
            assert_eq!(msg.sequence_id, 42);
            received_messages.push(msg);
        }

        let mut resource_count = 0;
        let mut empty_error_count = 0;
        for msg in received_messages {
            if msg.parts.is_empty() {
                empty_error_count += 1;
            } else {
                for part in msg.parts {
                    if let EpubPart::Resource { filename, mut content, mime_type } = part {
                        resource_count += 1;
                        assert_eq!(mime_type, "image/jpeg");
                        assert!(filename.ends_with(".jpg"));
                        assert!(processed.contains(&filename));

                        let mut bytes = Vec::new();
                        std::io::Read::read_to_end(&mut content, &mut bytes).unwrap();
                        let decoded = image::load_from_memory(&bytes).unwrap();
                        let (w, h) = decoded.dimensions();
                        assert!(w <= 600 && h <= 800, "Resized image should fit within 600x800, got {}x{}", w, h);
                    }
                }
            }
        }

        assert_eq!(resource_count, 1);
        assert_eq!(empty_error_count, 2);

        handle.abort();
    }
}

