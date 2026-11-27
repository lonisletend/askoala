//! Crisp target-pixel icon loading and caching.
//!
//! GPUI's built-in `img(path)` uploads textures without mipmaps and rasterizes
//! SVGs at a fixed 2x intrinsic size, so downscaling 128–512 px icons to ~26 px
//! in the GPU looks soft or aliased. Rasterizing SVGs and Lanczos3-downscaling
//! bitmaps directly to the display's exact physical pixels keeps icons sharp.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex},
};

use gpui::RenderImage;
use image::{Frame, ImageBuffer, Rgba, imageops::FilterType};
use smallvec::SmallVec;

type CacheKey = (PathBuf, u32);

static CACHE: LazyLock<Mutex<HashMap<CacheKey, Option<Arc<RenderImage>>>>> =
    LazyLock::new(Mutex::default);

static USVG_OPTIONS: LazyLock<usvg::Options<'static>> = LazyLock::new(|| {
    let mut fontdb = usvg::fontdb::Database::new();
    fontdb.load_system_fonts();
    let fontdb = Arc::new(fontdb);
    let default_selector = usvg::FontResolver::default_font_selector();
    usvg::Options {
        font_resolver: usvg::FontResolver {
            select_font: Box::new(move |font, db| {
                if db.is_empty() {
                    *db = Arc::clone(&fontdb);
                }
                default_selector(font, db)
            }),
            select_fallback: usvg::FontResolver::default_fallback_selector(),
        },
        ..Default::default()
    }
});

/// Loads and caches an icon rendered for `logical_size * scale_factor` physical
/// pixels. Returns `None` if the file cannot be read or decoded.
pub fn load(path: &Path, logical_size: f32, scale_factor: f32) -> Option<Arc<RenderImage>> {
    let target_px = physical_pixels(logical_size, scale_factor);
    let key = (path.to_path_buf(), target_px);
    if let Ok(cache) = CACHE.lock()
        && let Some(cached) = cache.get(&key)
    {
        return cached.clone();
    }
    let rendered = render_file(path, target_px);
    if let Ok(mut cache) = CACHE.lock() {
        cache.insert(key, rendered.clone());
    }
    rendered
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped to a small positive pixel size"
)]
fn physical_pixels(logical_size: f32, scale_factor: f32) -> u32 {
    (logical_size * scale_factor.max(1.0))
        .round()
        .clamp(16.0, 256.0) as u32
}

fn render_file(path: &Path, target_px: u32) -> Option<Arc<RenderImage>> {
    let bytes = std::fs::read(path).ok()?;
    let is_svg = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"));
    let buffer = if is_svg {
        render_svg(&bytes, target_px)?
    } else {
        render_raster(&bytes, target_px)?
    };
    Some(Arc::new(RenderImage::new(SmallVec::from_elem(
        Frame::new(buffer),
        1,
    ))))
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "pixel coordinates and alpha channels are bounded"
)]
fn render_svg(bytes: &[u8], target_px: u32) -> Option<ImageBuffer<Rgba<u8>, Vec<u8>>> {
    let tree = usvg::Tree::from_data(bytes, &USVG_OPTIONS).ok()?;
    let svg_size = tree.size();
    let max_side = svg_size.width().max(svg_size.height());
    if max_side <= 0.0 {
        return None;
    }
    let scale = target_px as f32 / max_side;
    let dx = (target_px as f32 - svg_size.width() * scale) * 0.5;
    let dy = (target_px as f32 - svg_size.height() * scale) * 0.5;
    let transform = resvg::tiny_skia::Transform::from_scale(scale, scale).post_translate(dx, dy);

    let mut pixmap = resvg::tiny_skia::Pixmap::new(target_px, target_px)?;
    resvg::render(&tree, transform, &mut pixmap.as_mut());

    let mut data = pixmap.take();
    // tiny-skia outputs premultiplied RGBA; GPUI expects straight BGRA.
    for pixel in data.chunks_exact_mut(4) {
        pixel.swap(0, 2);
        let alpha = pixel[3];
        if alpha > 0 && alpha < 255 {
            let a = f32::from(alpha) / 255.0;
            pixel[0] = (f32::from(pixel[0]) / a).round().clamp(0.0, 255.0) as u8;
            pixel[1] = (f32::from(pixel[1]) / a).round().clamp(0.0, 255.0) as u8;
            pixel[2] = (f32::from(pixel[2]) / a).round().clamp(0.0, 255.0) as u8;
        }
    }
    ImageBuffer::from_raw(target_px, target_px, data)
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "image dimensions are bounded"
)]
fn render_raster(bytes: &[u8], target_px: u32) -> Option<ImageBuffer<Rgba<u8>, Vec<u8>>> {
    let rgba = image::load_from_memory(bytes).ok()?.into_rgba8();
    let (src_w, src_h) = rgba.dimensions();
    if src_w == 0 || src_h == 0 {
        return None;
    }
    let mut out = if src_w > target_px || src_h > target_px {
        let scale = target_px as f32 / src_w.max(src_h) as f32;
        let dst_w = ((src_w as f32 * scale).round() as u32).max(1);
        let dst_h = ((src_h as f32 * scale).round() as u32).max(1);
        image::imageops::resize(&rgba, dst_w, dst_h, FilterType::Lanczos3)
    } else {
        rgba
    };
    for pixel in out.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::{render_raster, render_svg};

    #[test]
    fn rasterizes_svg_to_exact_target_pixels() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64">
            <rect width="64" height="64" fill="#ff0000"/>
        </svg>"##;
        let img = render_svg(svg, 52).unwrap();
        assert_eq!(img.dimensions(), (52, 52));
        // Red (#ff0000) in BGRA is [0, 0, 255, 255].
        assert_eq!(img.get_pixel(26, 26).0, [0, 0, 255, 255]);
    }

    #[test]
    fn downscales_large_png_with_aspect_preserved() {
        let mut src = image::RgbaImage::new(256, 128);
        for pixel in src.pixels_mut() {
            *pixel = image::Rgba([0, 128, 255, 255]);
        }
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(src)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();

        let img = render_raster(&png, 52).unwrap();
        assert_eq!(img.dimensions(), (52, 26));
        // RGB(0, 128, 255) in BGRA is [255, 128, 0, 255].
        assert_eq!(img.get_pixel(26, 13).0, [255, 128, 0, 255]);
    }
}
