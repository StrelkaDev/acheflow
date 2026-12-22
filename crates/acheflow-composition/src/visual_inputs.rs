//! Cached static image and a short release envelope shared by preview and output.
use crate::gpu::SourceFrame;
use acheflow_media_api::{
    visual::SourceKind,
    workspace::{Resolution, Source},
};
use base64::Engine;
use image::{RgbImage, RgbaImage};
use std::{collections::HashMap, sync::Arc};

#[derive(Default)]
pub struct VisualInputRenderer {
    arcade: crate::arcade::Arcade,
    entries: HashMap<u32, Entry>,
}
struct Entry {
    data: Arc<str>,
    image: Option<RgbaImage>,
    frame: Option<SourceFrame>,
    last_voice: Option<f64>,
    binding: (Option<u32>, u8),
    level: u8,
}

/// None means disconnected: clear immediately. Silence uses a linear release.
fn activity(
    last: &mut Option<f64>,
    time: f64,
    peak: Option<f32>,
    threshold_db: i16,
    release_ms: u32,
) -> u8 {
    let Some(peak) = peak.filter(|p| p.is_finite()) else {
        *last = None;
        return 0;
    };
    if peak > 0. && peak >= 10f32.powf(f32::from(threshold_db) / 20.) {
        *last = Some(time);
        return 16;
    }
    let Some(at) = *last else {
        return 0;
    };
    if time < at {
        *last = None;
        return 0;
    }
    (16. * (1. - (time - at) * 1000. / f64::from(release_ms.max(1))).clamp(0., 1.)).round() as u8
}

impl VisualInputRenderer {
    pub fn update_arcade(
        &mut self,
        sources: &[Source],
        ids: impl Iterator<Item = u32>,
        inputs: &mut HashMap<u32, SourceFrame>,
        time: f64,
    ) {
        let mut frame = None;
        for id in ids {
            if sources
                .iter()
                .any(|s| s.id == id && matches!(s.kind, SourceKind::Arcade))
            {
                inputs.insert(
                    id,
                    frame
                        .get_or_insert_with(|| self.arcade.render(time))
                        .clone(),
                );
            }
        }
    }

    /// `peak` reads the selected source's raw track meter, before mixer gain/mute.
    pub fn update(
        &mut self,
        sources: &[Source],
        inputs: &mut HashMap<u32, SourceFrame>,
        time: f64,
        mut peak: impl FnMut(u32, u8) -> Option<f32>,
    ) {
        self.entries.retain(|id, _| {
            sources.iter().any(|s| {
                s.id == *id
                    && matches!(
                        s.kind,
                        SourceKind::StaticImage(_) | SourceKind::AudioIndicator(_)
                    )
            })
        });
        for source in sources {
            if !matches!(
                source.kind,
                SourceKind::StaticImage(_) | SourceKind::AudioIndicator(_)
            ) {
                continue;
            }
            let entry = self.entries.entry(source.id).or_insert_with(|| Entry {
                data: Arc::from(""),
                image: None,
                frame: None,
                last_voice: None,
                binding: (None, 0),
                level: 255,
            });
            let level = match &source.kind {
                SourceKind::StaticImage(config) => {
                    if entry.data != config.image_data {
                        entry.data.clone_from(&config.image_data);
                        entry.image = decode(&config.image_data);
                        entry.level = 255;
                    }
                    entry.last_voice = None;
                    0
                }
                SourceKind::AudioIndicator(config) => {
                    let width = source.resolution.width.clamp(1, 1024);
                    let height = source.resolution.height.clamp(1, 1024);
                    if !entry.data.is_empty()
                        || entry
                            .image
                            .as_ref()
                            .is_none_or(|i| i.dimensions() != (width, height))
                    {
                        entry.data = Arc::from("");
                        entry.image = Some(RgbaImage::new(width, height));
                        entry.level = 255;
                    }
                    let binding = (config.audio_source_id, config.track_id);
                    if entry.binding != binding {
                        entry.last_voice = None;
                        entry.binding = binding;
                    }
                    activity(
                        &mut entry.last_voice,
                        time,
                        config
                            .audio_source_id
                            .and_then(|id| peak(id, config.track_id)),
                        config.threshold_db,
                        config.release_ms,
                    )
                }
                _ => unreachable!(),
            };
            if entry.level != level {
                entry.level = level;
                entry.frame = entry.image.as_ref().map(|image| frame(image, level));
            }
            if let Some(frame) = &entry.frame {
                inputs.insert(source.id, frame.clone());
            } else {
                inputs.remove(&source.id);
            }
        }
    }
}

fn decode(data: &str) -> Option<RgbaImage> {
    let encoded = data
        .strip_prefix("data:image/png;base64,")
        .or_else(|| data.strip_prefix("data:image/jpeg;base64,"))?;
    // Bound allocations even for workspaces not yet validated by the host.
    if encoded.len() > 360_000 {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .ok()?;
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(1024);
    limits.max_image_height = Some(1024);
    limits.max_alloc = Some(16 * 1024 * 1024);
    reader.limits(limits);
    Some(reader.decode().ok()?.to_rgba8())
}

fn frame(image: &RgbaImage, level: u8) -> SourceFrame {
    let (w, h) = image.dimensions();
    let mut rgb = RgbImage::new(w, h);
    let mut alpha = Vec::with_capacity((w * h) as usize);
    let thickness = (w.min(h) as f32 * 0.035).max(2.);
    for (x, y, p) in image.enumerate_pixels() {
        let edge = x.min(y).min(w - 1 - x).min(h - 1 - y) as f32;
        let glow = if edge < thickness {
            f32::from(level) / 16.
        } else {
            0.
        };
        let a = p[3] as f32 / 255.;
        let out_a = glow + a * (1. - glow);
        let color = [52., 211., 153.];
        let out = std::array::from_fn(|i| {
            if out_a > 0. {
                ((color[i] * glow + f32::from(p[i]) * a * (1. - glow)) / out_a).round() as u8
            } else {
                0
            }
        });
        rgb.put_pixel(x, y, image::Rgb(out));
        alpha.push((out_a * 255.).round() as u8);
    }
    SourceFrame {
        image: Arc::new(rgb),
        alpha: Some(Arc::new(alpha)),
        size: Resolution {
            width: w,
            height: h,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn threshold_release_and_disconnect() {
        let mut last = None;
        assert_eq!(activity(&mut last, 0., Some(0.001), -35, 250), 0);
        assert_eq!(activity(&mut last, 0., Some(0.1), -35, 250), 16);
        assert_eq!(activity(&mut last, 0.125, Some(0.), -35, 250), 8);
        assert_eq!(activity(&mut last, 0.251, Some(0.), -35, 250), 0);
        activity(&mut last, 1., Some(0.1), -35, 250);
        assert_eq!(activity(&mut last, 1.01, None, -35, 250), 0);
    }
    #[test]
    fn indicator_overlays_edges_and_preserves_center_alpha() {
        let image = RgbaImage::from_pixel(100, 100, image::Rgba([120, 30, 10, 0]));
        let silent = frame(&image, 0);
        let talking = frame(&image, 16);
        assert_eq!(silent.alpha.unwrap()[0], 0);
        assert_eq!(talking.alpha.as_ref().unwrap()[0], 255);
        assert_eq!(talking.alpha.unwrap()[5050], 0);
        assert_eq!(talking.image.get_pixel(0, 0).0, [52, 211, 153]);
    }
}
