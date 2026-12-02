//! The soft color field behind the main content: the playing song's cover, fetched at a
//! modest size and blurred for real, so it stays smooth when stretched over the page.

use std::sync::Arc;

use anyhow::{Result, bail};
use futures::AsyncReadExt as _;
use gpui_kit::RenderImage;
use gpui_kit::http_client::{AsyncBody, HttpClient, HttpRequestExt as _, Method, RedirectPolicy, Request};
use image::imageops::{self, FilterType};

/// Side of the blurred image. Small enough to blur in a few milliseconds; after a strong
/// blur it holds only gradients, so stretching it does not show pixels.
const SIDE: u32 = 160;
const SIGMA: f32 = 14.;

/// The cover URL at a size worth blurring: YouTube Music covers are asked for at 240 px,
/// video thumbnails as their medium version.
pub fn source_url(url: &str) -> String {
    if url.contains("googleusercontent.com") || url.contains("ggpht.com") {
        if let Some(ix) = url.rfind("=w").or_else(|| url.rfind("=s")) {
            return format!("{}=w240-h240-l90-rj", &url[..ix]);
        }
    }
    if let (true, Some(ix)) = (url.contains("i.ytimg.com/vi/"), url.rfind('/')) {
        return format!("{}/mqdefault.jpg", &url[..ix]);
    }
    url.to_string()
}

/// Downloads the cover and returns it blurred, ready to draw.
pub async fn load(client: Arc<dyn HttpClient>, url: String) -> Result<Arc<RenderImage>> {
    let request = Request::builder()
        .method(Method::GET)
        .uri(url.as_str())
        .follow_redirects(RedirectPolicy::FollowAll)
        .body(AsyncBody::empty())?;
    let mut response = client.send(request).await?;
    let status = response.status();
    let mut bytes = Vec::new();
    response.body_mut().read_to_end(&mut bytes).await?;
    if !status.is_success() {
        bail!("{url} answered {status}");
    }
    blur(&bytes)
}

fn blur(bytes: &[u8]) -> Result<Arc<RenderImage>> {
    let cover = image::load_from_memory(bytes)?.to_rgba8();
    // The blur darkens the image's edges, which showed as a thin darker line where it meets
    // the card's sides: blur a larger image and keep its middle, a slight zoom.
    let margin = (SIGMA * 2.) as u32;
    let small = imageops::resize(&cover, SIDE + 2 * margin, SIDE + 2 * margin, FilterType::Triangle);
    let wide = imageops::blur(&small, SIGMA);
    let mut blurred = imageops::crop_imm(&wide, margin, margin, SIDE, SIDE).to_image();
    // GPUI draws BGRA.
    for pixel in blurred.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Ok(Arc::new(RenderImage::new(vec![image::Frame::new(blurred)])))
}
