//! Preview synthetic audio without starting a stream or opening a capture input.
use super::{Monitor, Playback, PlaybackState, Target};
use crate::project::{Orientation, Workspace};
use acheflow_media_api::visual::SourceKind;
use dioxus_native::prelude::*;
use web_time::Instant;

#[derive(Clone, Copy)]
pub(crate) struct PreviewClock(Signal<[Option<(Instant, f64)>; 2]>);

impl PreviewClock {
    pub(super) fn new() -> Self {
        Self(Signal::new([None; 2]))
    }

    pub(crate) fn anchor(mut self, orientation: Orientation, time: f64, now: Instant) {
        self.0.write()[orientation as usize] = Some((now, time));
    }

    fn elapsed(self, orientation: Option<Orientation>, start: Instant) -> f64 {
        let clocks = self.0.peek();
        let anchor = match orientation {
            Some(o) => clocks[o as usize],
            None => clocks.iter().flatten().max_by_key(|(at, _)| *at).copied(),
        };
        anchor.map_or_else(
            || start.elapsed().as_secs_f64(),
            |(at, time)| time + at.elapsed().as_secs_f64(),
        )
    }
}

// All Arcade layers share the same simulation. Sum their stereo gains before
// synthesis. A mixed bus must wait for actual server PCM, never omit a mic.
pub(crate) fn preview_gain(workspace: &Workspace, target: Target) -> Option<[f32; 2]> {
    match target {
        Target::Arcade { source, .. } => workspace
            .sources
            .iter()
            .any(|s| s.id == source && matches!(s.kind, SourceKind::Arcade))
            .then_some([1.; 2]),
        Target::PreviewBus {
            scene,
            bus,
            orientation,
        } => {
            let scene = workspace
                .scenes
                .iter()
                .find(|s| s.id == scene && s.orientation == orientation)?;
            let bus = scene.audio.buses.iter().find(|b| b.id == bus)?;
            let strips = scene
                .audio
                .effective_strips(scene.layers.iter().map(|l| l.source_id));
            let solo = strips.values().any(|s| s.solo);
            let mut gain = [0.; 2];
            let mut found = false;
            for strip in strips.values() {
                let send = strip.sends.get(&bus.id).copied().unwrap_or_default();
                if send == 0 {
                    continue;
                }
                let kind = &workspace
                    .sources
                    .iter()
                    .find(|s| s.id == strip.source_id)?
                    .kind;
                if !kind.has_audio_input() {
                    continue;
                }
                if !matches!(kind, SourceKind::Arcade) || strip.track_id != 0 {
                    return None;
                }
                found = true;
                if bus.muted || strip.muted || (solo && !strip.solo) {
                    continue;
                }
                let level = strip.gain as f32 * send as f32 * bus.gain as f32 / 1_000_000.;
                gain[0] += level * (1. - strip.pan.max(0) as f32 / 100.);
                gain[1] += level * (1. + strip.pan.min(0) as f32 / 100.);
            }
            found.then_some(gain)
        }
        _ => None,
    }
}

pub(super) async fn play(
    mut monitor: Monitor,
    target: Target,
    mut playback: Playback,
) -> Result<(), String> {
    playback.ready().await?;
    let orientation = match target {
        Target::Arcade { orientation, .. } => orientation,
        Target::PreviewBus { orientation, .. } => Some(orientation),
        _ => unreachable!(),
    };
    let mut game = acheflow_composition::arcade::Arcade::default();
    let start = Instant::now();
    let mut next: Option<u64> = None;
    let mut bytes = Vec::with_capacity(super::AUDIO_SAMPLES * 2);
    loop {
        let Some(gain) = preview_gain(&monitor.project.peek(), target) else {
            return Err("Audio monitor ended. Reopen it when the signal returns.".into());
        };
        let now = monitor.clock.elapsed(orientation, start);
        let current = (now * 50.) as u64;
        // Allow one block of jitter without duplicating samples on every poll.
        let tick = next.filter(|n| n.abs_diff(current) <= 1).unwrap_or(current);
        bytes.clear();
        for (i, sample) in game.audio(tick).into_iter().enumerate() {
            bytes.extend_from_slice(&((sample as f32 * gain[i % 2]).round() as i16).to_le_bytes());
        }
        playback.push(&bytes, *monitor.volume.peek() as f32 / 100.)?;
        if next.is_none() {
            monitor.state.set(Some(PlaybackState::Playing));
        }
        next = Some(tick + 1);
        let wait = ((tick + 1) as f64 * 20. - monitor.clock.elapsed(orientation, start) * 1000.)
            .clamp(1., 40.);
        crate::scene_preview::pause(wait.ceil() as u32).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use acheflow_media_api::audio::{AudioStrip, TrackKey};

    #[test]
    fn arcade_preview_respects_routing_and_never_substitutes_for_a_mixed_bus() {
        let mut workspace = Workspace::default();
        workspace.add_source();
        workspace.sources[0].kind = SourceKind::Arcade;
        let orientation = Orientation::Horizontal;
        let scene = workspace.add_scene(orientation);
        workspace.add_layer(scene, 1);
        let source = Target::Arcade {
            source: 1,
            orientation: Some(orientation),
        };
        let program = Target::PreviewBus {
            orientation,
            scene,
            bus: 1,
        };
        assert_eq!(preview_gain(&workspace, program), Some([1.; 2]));
        let mut strip = AudioStrip::new(
            TrackKey {
                source_id: 1,
                track_id: 0,
            },
            true,
        );
        strip.pan = 50;
        strip.gain = 50;
        strip.sends.insert(1, 50);
        workspace.scenes[0].audio.strips = vec![strip];
        workspace.scenes[0].audio.buses[0].gain = 50;
        assert_eq!(preview_gain(&workspace, program), Some([0.0625, 0.125]));
        workspace.scenes[0].audio.buses[0].muted = true;
        assert_eq!(preview_gain(&workspace, program), Some([0.; 2]));
        assert_eq!(preview_gain(&workspace, source), Some([1.; 2]));
        workspace.add_source();
        workspace.add_layer(scene, 2);
        assert!(preview_gain(&workspace, program).is_none());
        workspace.remove_source(1);
        assert!(preview_gain(&workspace, source).is_none());
    }
}
