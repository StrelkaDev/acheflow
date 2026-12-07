use crate::{scene_preview::pause, text_input::overlay_rect};
use dioxus_native::NodeHandle;
use web_sys::Element;

struct Frame(Element);

impl Drop for Frame {
    fn drop(&mut self) {
        self.0.remove();
    }
}

pub(super) async fn render(handle: NodeHandle, url: &str, label: &str) {
    let Some(window) = web_sys::window() else {
        return;
    };
    let Some(document) = window.document() else {
        return;
    };
    let Ok(Some(canvas)) = document.query_selector("canvas") else {
        return;
    };
    // Place real browser content over the canvas renderer's reserved rectangle.
    let Ok(element) = document.create_element("iframe") else {
        return;
    };
    let Some(player) = acheflow_extension_api::integration::player_url(url) else {
        return;
    };
    if window.location().hostname().ok().as_deref() == player.host_str() {
        return;
    }
    let Some(html) = super::player_document(url) else {
        return;
    };
    let frame = Frame(element);
    if frame.0.set_attribute("title", label).is_err()
        || frame.0.set_attribute("allowfullscreen", "").is_err()
        || frame.0.set_attribute("hidden", "").is_err()
        || frame.0.set_attribute("srcdoc", &html).is_err()
        || canvas.after_with_node_1(&frame.0).is_err()
    {
        return;
    }

    loop {
        if let Some(rect) = overlay_rect(&handle) {
            let bounds = canvas.get_bounding_client_rect();
            let style = format!(
                "position:fixed;z-index:2;border:0;left:{}px;top:{}px;width:{}px;height:{}px",
                bounds.x() + rect.x,
                bounds.y() + rect.y,
                rect.width,
                rect.height
            );
            if frame.0.get_attribute("style").as_deref() != Some(&style) {
                let _ = frame.0.set_attribute("style", &style);
            }
            let _ = frame.0.remove_attribute("hidden");
        } else {
            let _ = frame.0.set_attribute("hidden", "");
        }
        pause(33).await;
    }
}
