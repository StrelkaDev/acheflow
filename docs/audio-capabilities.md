# Audio capability map

This guide describes the implemented audio path, its scene contracts, controls
and verification boundaries.

## Current scope

- Audio can arrive from multiple RTMP sources and as multiple independent
  audio tracks inside a single compatible RTMP input.
- SRT ingest decodes the first audio track when present. macOS camera capture
  supplies video only.
- A macOS microphone supplies its own track 0. Capture converts it to 48 kHz
  stereo PCM, duplicating mono input to both channels.
- Each output selects one stereo mixer bus. Multiple independent audio tracks
  inside one output are not implemented.
- Mixer configurations belong to scenes. Destinations store a bus selection for
  each scene, so shared program/clean feeds do not require duplicate mixers.
- The transport adapter demultiplexes legacy track zero and Enhanced RTMP v2
  OneTrack, ManyTracks and ManyTracksManyCodecs. Each track has its own FFmpeg
  decoder; unsupported packet types/codecs produce an explicit input error.
  Actual codec availability depends on the installed FFmpeg and producer.

## Show who is speaking

1. Add an audio input. For **Application audio**, select a running application
   on the server Mac (macOS 14.2 or later) and allow audio capture when prompted.
   This provides track 0 with all sounds from the selected application.
2. Add **Static Image**, choose a PNG or JPEG and place it in the scene.
   Acheflow stores a resized copy in the workspace, preserving aspect ratio
   and PNG transparency. The longest side is at most 1024 pixels. Large images
   are reduced further to fit the inline image limit.
3. Add **Audio indicator** as a separate layer above the image. Align the
   transparent frame with the picture and choose the input and track in its
   settings. Adjust the activation threshold and fade time while speaking.
4. Route the sound separately in the mixer if viewers should hear it.
   The frame uses input peaks before gain and mute. Other sounds can also
   trigger it. For independent indicators use separate inputs or tracks,
   one per participant.

## Implementation

- `audio_packet.rs` preserves wire track IDs. `audio_input.rs` decodes up to
  eight tracks per source to timestamped 48 kHz stereo i16 blocks. `0:a:0`
  selects the sole track of each independent decoder. FFmpeg converts incoming
  channel layouts to stereo; a track ID is distinct from its L/R channels.
- `acheflow-media-api/src/audio.rs` persists scene strips, buses and destination
  scene→bus maps. Each scene has 1–8 buses and at most 64 explicit strips.
  Program (ID 1) is required. Legacy defaults route track zero of each distinct
  video-layer source once; additional tracks start unrouted. Explicit strips,
  including an empty send list, override the defaults.
- `audio_mixer.rs` renders 20 ms blocks with fixed gains and scene-wide solo;
  source count does not alter gain. Float sums retain headroom until destination
  gain/mute and final i16 saturation. Missing input is silent. Timestamped playout
  queues are bounded to 48 blocks. Large discontinuities rebase the clock.
- `compositor.rs` starts one audio engine per active format and independent
  output workers. Each destination receives its selected scene bus, encoded by
  `output.rs` as one AAC stereo track at 48 kHz / 128 kbps.

Server files above live in `crates/acheflow-server/src/`. Shared contracts are in
`crates/acheflow-media-api/src/`. See [live pipeline](live-pipeline.md) for queue,
decoder and execution limits.

## Capability boundaries

| Stage | Responsibility | Depends on |
| --- | --- | --- |
| Audio ingest | Discover stable source/track identities, retain track metadata, decode each incoming track independently, expose arrival and level information, report unsupported input formats. | — |
| Scene mixer | Per-scene input strips keyed by source and track; gain, mute, solo and balance; stereo buses and sends; bus gain/mute and meters; bounded PCM processing and explicit clipping. | Audio ingest |
| Output routing | Persist each destination's bus selection per scene, feed that bus to its AAC encoder, show the applied route, allow live mixer/routing changes without restarting video encoding. | audio-mixer |

Dependency order: audio-ingest → audio-mixer → output-audio-routing.

Workspace validation rejects duplicate strip/bus IDs and missing source/bus
references. A configured track may be absent or disconnected and then contributes
silence. Legacy imports receive defaults for scene mixers and output routes.

## Controls and apply behavior

Live / Mixer selects a scene and exposes source/track controls, per-bus sends,
bus creation/name/master controls and meters. Gain/send/master/destination controls
span 0–200%; stereo balance spans −100 to +100. Program cannot be removed;
removing another bus resets affected destination routes to Program.

Track, send and bus faders display logarithmic gain from mute to +6 dB, with
0 dB at 80% of the travel. Workspace gain values remain linear percentages.
The peak meters show dBFS, with green below −18 dBFS, yellow up to −6 dBFS,
orange up to 0 dBFS and red above it.

Destination cards omit audio routing controls and use Program by default.
Existing per-destination scene/bus and gain/mute settings remain supported in JSON. Studio places a scrollable row of vertical strips
under each format preview, following the applied scene during streaming and the
selected scene offline. It shows source L/R levels, gain/mute/solo/balance,
bus masters and destination names; sends are configured in Live / Mixer.
For a microphone, set a send in each scene where it should be heard. Studio
can show its input levels and adjust gain and audio delay before it is routed.

Studio offers **Auto**, **Auto + trim**, and **Manual** per input track. Auto
uses the source video timestamps when available. A positive trim delays the
track, and a negative trim delays the source video shared by its tracks.
See [live mixing and sync](live-pipeline.md#media-path) for how
the applied delay and sync status are reported.

Mixer settings for scenes saved on the server apply as you work. Unsaved
scenes and sources keep their mixer edits in the local draft. Audio-only edits
keep video encoders running. Transport and video-profile changes still require
Stop/Start. Source meters report zero after 500 ms without decoded PCM. On the
visible Mixer, Studio or Sources tab, the client requests block peaks up to ten
times per second and interpolates the meter bars over 200 ms. These indicators
show level only. For local playback, choose **Listen** on one input track
or running scene bus in Studio. **Monitor volume** affects only this device.
Listening requires Studio View and Media Manage. Select the playback device
under **Settings → General → Audio monitoring**.

## Verification required across the complete path

- Produce independently identifiable tones on different tracks and distinct
  left/right channels, using multiple sources and one multitrack input.
- Check decoded track identities and their content, not just audio presence.
- Prove gain, mute, solo, pan and bus-master behavior against PCM samples.
- Route different buses to two simultaneous local RTMP sinks and verify each
  sink contains the intended tones and excludes the other bus's tones.
- Change gain, mute and output routing live; verify the applied route and that
  the video encoder and frame progression continue without a restart.
- Exercise disconnect/reconnect, missing tracks, silence, clipping, source/bus
  removal, legacy imports and workspace export/import.
- Check bounded queues and audio timing during a sustained run. A test that
  merely finds nonzero samples is insufficient evidence for mixer correctness.

## Implemented verification

- Parser tests cover legacy, batched Enhanced multitrack, malformed lengths and
  explicit unsupported packet/FourCC errors. ModEx is not supported.
- Real FFmpeg AAC decode preserves two tracks and distinct L/R tones.
- Exact PCM tests cover isolated buses, gain, mute, solo, balance, master controls,
  saturation, timestamp gaps, duplicate blocks and queue bounds.
- The real loopback scene-mixer test checks independent sources and tracks through
  two destinations, live routes/mute/scene edits, applied meters and reconnect.
- The mixer tests cover stereo output. Check local monitoring on the intended
  device and repeat the [timing probe](development.md#sustained-av-timing)
  under production load.

Run the real decoder and complete scene-mixer acceptance tests on a host with
FFmpeg and a working GPU adapter:

```sh
cargo test -p acheflow-server real_multitrack_aac_preserves_each_track_and_stereo_channels --locked -- --ignored --nocapture
cargo test -p acheflow-server real_scene_mixer_multitrack_sources_and_live_destination_routes --locked -- --ignored --nocapture
```
