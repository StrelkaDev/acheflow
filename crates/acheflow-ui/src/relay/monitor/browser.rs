use crate::{scene_preview::pause, video_preview::Playback};
use dioxus_native::prelude::*;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    Blob, BlobPropertyBag, CanvasRenderingContext2d, HtmlCanvasElement, HtmlVideoElement, Url,
};

const DECODE_ERROR: &str = "The browser could not decode this Relay source.";

struct Clip {
    video: HtmlVideoElement,
    url: String,
}

impl Drop for Clip {
    fn drop(&mut self) {
        let _ = self.video.pause();
        self.video.remove_attribute("src").ok();
        self.video.load();
        let _ = Url::revoke_object_url(&self.url);
    }
}

pub(super) async fn play(
    bytes: Vec<u8>,
    playback: &mut Playback,
    notice: &mut Signal<Option<&'static str>>,
) -> Result<(), &'static str> {
    let document = web_sys::window()
        .and_then(|window| window.document())
        .ok_or(DECODE_ERROR)?;
    let video: HtmlVideoElement = document
        .create_element("video")
        .map_err(|_| DECODE_ERROR)?
        .dyn_into()
        .map_err(|_| DECODE_ERROR)?;
    video.set_muted(true);
    video
        .set_attribute("playsinline", "")
        .map_err(|_| DECODE_ERROR)?;
    let parts = js_sys::Array::new();
    parts.push(&js_sys::Uint8Array::from(bytes.as_slice()));
    let options = BlobPropertyBag::new();
    options.set_type("video/mp4");
    let blob =
        Blob::new_with_u8_array_sequence_and_options(&parts, &options).map_err(|_| DECODE_ERROR)?;
    let url = Url::create_object_url_with_blob(&blob).map_err(|_| DECODE_ERROR)?;
    let clip = Clip { video, url };
    clip.video.set_src(&clip.url);
    let play = JsFuture::from(clip.video.play().map_err(|_| DECODE_ERROR)?);
    let timeout = pause(5000);
    futures_util::pin_mut!(play, timeout);
    match futures_util::future::select(play, timeout).await {
        futures_util::future::Either::Left((Ok(_), _)) => {}
        _ => return Err(DECODE_ERROR),
    }
    let canvas: HtmlCanvasElement = document
        .create_element("canvas")
        .map_err(|_| DECODE_ERROR)?
        .dyn_into()
        .map_err(|_| DECODE_ERROR)?;
    let width = clip.video.video_width();
    let height = clip.video.video_height();
    if width == 0 || height == 0 {
        return Err(DECODE_ERROR);
    }
    let scale = (640. / f64::from(width.max(height))).min(1.);
    let width = (f64::from(width) * scale).ceil() as u32;
    let height = (f64::from(height) * scale).ceil() as u32;
    canvas.set_width(width);
    canvas.set_height(height);
    let context: CanvasRenderingContext2d = canvas
        .get_context("2d")
        .map_err(|_| DECODE_ERROR)?
        .ok_or(DECODE_ERROR)?
        .dyn_into()
        .map_err(|_| DECODE_ERROR)?;
    let mut last_time = -1.;
    let started = web_time::Instant::now();
    loop {
        if clip.video.current_time() != last_time && clip.video.ready_state() >= 2 {
            context
                .draw_image_with_html_video_element_and_dw_and_dh(
                    &clip.video,
                    0.,
                    0.,
                    f64::from(width),
                    f64::from(height),
                )
                .map_err(|_: JsValue| DECODE_ERROR)?;
            let frame = context
                .get_image_data(0., 0., f64::from(width), f64::from(height))
                .map_err(|_| DECODE_ERROR)?
                .data()
                .0;
            playback.update(width, height, frame);
            if notice.peek().is_some() {
                notice.set(None);
            }
            last_time = clip.video.current_time();
        }
        if clip.video.ended() && last_time >= 0. {
            return Ok(());
        }
        if started.elapsed() > web_time::Duration::from_secs(20) {
            return Err(DECODE_ERROR);
        }
        pause(66).await;
    }
}
