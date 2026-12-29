use super::{SharedProject, SharedSourceKind as Kind};
use crate::{
    visual::{ExtensionSource, SourceKind},
    workspace::{Source, Workspace},
};
use std::collections::BTreeMap;

impl SharedProject {
    /// Build a disconnected scene draft. Unbound capture devices are placeholders
    /// for layout validation and must never be activated.
    pub fn draft(&self) -> Workspace {
        self.layout(None, &BTreeMap::new())
    }

    /// The caller validates compatibility and all required bindings before use.
    pub fn layout(
        &self,
        local: Option<&Workspace>,
        bindings: &BTreeMap<u32, &Source>,
    ) -> Workspace {
        let project = self;
        let mut workspace = local
            .filter(|workspace| {
                workspace.id == project.id && workspace.project_id == project.project_id
            })
            .cloned()
            .unwrap_or_default();
        workspace.id.clone_from(&project.id);
        workspace.project_id.clone_from(&project.project_id);
        workspace.name.clone_from(&project.name);
        workspace.version = project.version;
        workspace
            .horizontal
            .base
            .clone_from(&project.horizontal.base);
        workspace.vertical.base.clone_from(&project.vertical.base);
        workspace.horizontal.fps = project.horizontal.fps;
        workspace.vertical.fps = project.vertical.fps;
        workspace.scenes.clone_from(&project.scenes);
        workspace.horizontal_scene = project.horizontal_scene;
        workspace.vertical_scene = project.vertical_scene;
        workspace.sources = project
            .sources
            .iter()
            .enumerate()
            .map(|(index, source)| {
                let local = bindings.get(&source.id).copied();
                let mut target = local.cloned().unwrap_or_else(|| Source {
                    id: source.id,
                    name: source.name.clone(),
                    resolution: source.resolution.clone(),
                    kind: SourceKind::Rtmp,
                    url: format!("rtmp://localhost/validation-{}", source.id),
                    key: "validation-only".into(),
                });
                target.id = source.id;
                target.name.clone_from(&source.name);
                target.resolution.clone_from(&source.resolution);
                match &source.kind {
                    Kind::AudioIndicator { appearance } => {
                        target.kind = SourceKind::AudioIndicator(appearance.clone());
                        target.key.clear();
                        target.url.clear();
                    }
                    Kind::Arcade {} => {
                        target.kind = SourceKind::Arcade;
                        target.key.clear();
                        target.url.clear();
                    }
                    Kind::StaticImage { appearance } => {
                        target.kind = SourceKind::StaticImage(appearance.clone());
                        target.key.clear();
                        target.url.clear();
                    }
                    Kind::Chat { appearance } => {
                        let mut chat = appearance.clone();
                        if let Some(Source {
                            kind: SourceKind::Chat(old),
                            ..
                        }) = local
                        {
                            chat.channels.clone_from(&old.channels);
                        }
                        target.kind = SourceKind::Chat(chat);
                        target.url.clear();
                        target.key.clear();
                    }
                    Kind::Extension {
                        extension_id,
                        type_id,
                        css,
                    } => {
                        if let SourceKind::Extension(extension) = &mut target.kind {
                            extension.css.clone_from(css);
                        } else {
                            target.kind = SourceKind::Extension(ExtensionSource {
                                extension_id: extension_id.clone(),
                                type_id: type_id.clone(),
                                settings: Default::default(),
                                css: css.clone(),
                            });
                        }
                    }
                    Kind::Srt {} if local.is_none() => {
                        target.kind = SourceKind::Srt {
                            port: 1024 + index as u16,
                        }
                    }
                    Kind::Camera {} if local.is_none() => {
                        target.kind = SourceKind::Camera {
                            device_id: source.id.to_string(),
                            mode: None,
                            mirrored: false,
                        }
                    }
                    Kind::ApplicationAudio {} if local.is_none() => {
                        target.kind = SourceKind::ApplicationAudio {
                            bundle_id: format!("validation.application.{}", source.id),
                        };
                    }
                    Kind::Microphone {} if local.is_none() => {
                        target.kind = SourceKind::Microphone {
                            device_id: source.id.to_string(),
                            mode: None,
                        }
                    }
                    _ => {}
                }
                target
            })
            .collect();
        workspace
    }
}
