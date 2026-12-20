use super::*;
use crate::{extension_panel::KeyedPanelSelect, slider::Slider};
use acheflow_media_api::visual::{AudioIndicatorSource, StaticImageSource};
use base64::{Engine, engine::general_purpose::STANDARD};
use image::{ImageDecoder, ImageFormat, ImageReader, imageops::FilterType};
use std::io::Cursor;

const MAX_FILE_BYTES: usize = 16 * 1024 * 1024;

#[cfg(not(target_arch = "wasm32"))]
async fn load_image(file: rfd::FileHandle) -> Option<String> {
    use std::io::Read;
    tokio::task::spawn_blocking(move || {
        let input = std::fs::File::open(file.path()).ok()?;
        let mut bytes = Vec::new();
        input
            .take(MAX_FILE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        normalize(&bytes)
    })
    .await
    .ok()
    .flatten()
}

#[cfg(target_arch = "wasm32")]
async fn load_image(file: rfd::FileHandle) -> Option<String> {
    normalize(&file.read().await)
}

fn normalize(bytes: &[u8]) -> Option<String> {
    if bytes.len() > MAX_FILE_BYTES {
        return None;
    }
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    if !matches!(reader.format(), Some(ImageFormat::Png | ImageFormat::Jpeg)) {
        return None;
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let orientation = decoder.orientation().ok()?;
    let mut image = image::DynamicImage::from_decoder(decoder).ok()?;
    image.apply_orientation(orientation);
    // Keep aspect ratio and transparency, with a bounded inline workspace asset.
    let mut edge = image.width().max(image.height()).min(1024);
    loop {
        let scaled = if edge < image.width().max(image.height()) {
            image.resize(edge, edge, FilterType::Triangle).into_rgba8()
        } else {
            image.to_rgba8()
        };
        let mut png = Cursor::new(Vec::new());
        scaled.write_to(&mut png, ImageFormat::Png).ok()?;
        let data = format!(
            "data:image/png;base64,{}",
            STANDARD.encode(png.into_inner())
        );
        if data.len() <= StaticImageSource::MAX_DATA {
            return Some(data);
        }
        edge = edge.checked_mul(3)? / 4;
        if edge == 0 {
            return None;
        }
    }
}

fn update(project: Signal<Workspace>, id: u32, f: impl FnOnce(&mut AudioIndicatorSource)) {
    edit(project, id, |source| {
        if let SourceKind::AudioIndicator(config) = &mut source.kind {
            f(config);
        }
    });
}

#[component]
pub(super) fn ImagePicker(
    onpick: EventHandler<String>,
    #[props(default)] replace: bool,
) -> Element {
    let mut failed = use_signal(|| false);
    rsx! {
        crate::server_settings::ActionButton {onclick:move |_| {spawn(async move {
            if let Some(file)=rfd::AsyncFileDialog::new().add_filter("PNG / JPEG",&["png","jpg","jpeg"]).pick_file().await {
                let image=load_image(file).await;
                failed.set(image.is_none());
                if let Some(image)=image {onpick.call(image);}
            }
        });},
        if replace {{tr("Change image")}} else {
            strong{{tr("Static Image")}}
            span{{tr("PNG or JPEG image")}}
        }}
        if failed() {p{role:"alert",{tr("Choose a valid PNG or JPEG up to 16 MB and 8192 px per side.")}}}
    }
}

#[component]
pub(crate) fn ImageSettings(project: Signal<Workspace>, source_id: u32) -> Element {
    let workspace = project.read();
    let Some(SourceKind::StaticImage(config)) = workspace
        .sources
        .iter()
        .find(|s| s.id == source_id)
        .map(|s| &s.kind)
    else {
        return rsx! {};
    };
    rsx! {div {class:"row padded",img {src:config.image_data.to_string(),style:"width:64px;height:64px;object-fit:contain",alt:tr("Static Image")}
        ImagePicker {replace:true,onpick:move |data:String|edit(project,source_id,|s|if let SourceKind::StaticImage(c)=&mut s.kind { c.image_data=data.into(); })}
    }}
}

#[component]
pub(crate) fn IndicatorSettings(project: Signal<Workspace>, source_id: u32) -> Element {
    let workspace = project.read();
    let Some(SourceKind::AudioIndicator(config)) = workspace
        .sources
        .iter()
        .find(|s| s.id == source_id)
        .map(|s| &s.kind)
    else {
        return rsx! {};
    };
    let mut options = vec![(String::new(), tr("No audio input").to_owned())];
    options.extend(
        workspace
            .sources
            .iter()
            .filter(|s| s.kind.has_audio_input())
            .map(|s| (s.id.to_string(), format!("{} · #{}", s.name, s.id))),
    );
    let selected = config
        .audio_source_id
        .map(|id| id.to_string())
        .unwrap_or_default();
    let multiple = workspace
        .sources
        .iter()
        .any(|s| Some(s.id) == config.audio_source_id && !s.kind.is_audio_only());
    rsx! {
        div {class:"padded",
            KeyedPanelSelect {label:tr("Audio for speaking indicator"),value:selected,options,
                onselect:move |value:String|update(project,source_id,|c|{c.audio_source_id=value.parse().ok();c.track_id=0;})}
            if config.audio_source_id.is_some() {
                if multiple {NumberField{label:tr("Audio track ID"),value:u32::from(config.track_id),min:0,max:255,step:1,change:move|v|update(project,source_id,|c|c.track_id=v as u8)}}
                Slider {label:tr("Activation threshold"),unit:" dBFS",value:i32::from(config.threshold_db),min:-70,max:-5,reset:Some(-35),change:move |v:i32|update(project,source_id,|c|c.threshold_db=v as i16)}
                Slider {label:tr("Hold after speech"),unit:" ms",value:config.release_ms as i32,min:50,max:2000,step:50,reset:Some(250),change:move |v:i32|update(project,source_id,|c|c.release_ms=v as u32)}
                p{class:"form-help",{tr("All sounds on this track trigger the indicator, even when muted in the mixer.")}}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn image_and_indicator_roundtrip_and_input_removal() {
        assert!(normalize(b"broken").is_none());
        let mut bytes = Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(100, 50, image::Rgba([1, 2, 3, 200]))
            .write_to(&mut bytes, ImageFormat::Png)
            .unwrap();
        let picture = StaticImageSource {
            image_data: normalize(bytes.get_ref()).unwrap().into(),
        };
        assert_eq!(picture.dimensions(), Some((100, 50)));
        let mut project = Workspace::default();
        project.add_source();
        let id = project.sources.last().unwrap().id;
        for kind in [
            SourceKind::StaticImage(picture),
            SourceKind::AudioIndicator(AudioIndicatorSource {
                audio_source_id: Some(id),
                ..Default::default()
            }),
        ] {
            project.add_source();
            let source = project.sources.last_mut().unwrap();
            source.kind = kind;
            source.url.clear();
            source.key.clear();
        }
        project.validate().unwrap();
        let mut restored: Workspace =
            serde_json::from_slice(&serde_json::to_vec(&project).unwrap()).unwrap();
        assert_eq!(restored.sources, project.sources);
        restored.remove_source(id);
        assert!(
            matches!(&restored.sources.last().unwrap().kind,SourceKind::AudioIndicator(a) if a.audio_source_id.is_none())
        );
    }
}
