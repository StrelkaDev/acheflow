# Live production and media pipeline

The workspace model is shared by server and native/WASM GUI in
`acheflow-media-api::workspace`; the GUI's `project.rs` re-exports it. Existing
workspace JSON receives a generated identity and default offline source pattern size when
those fields are absent. Importing a workspace in the GUI creates a separate
identity. Disk/browser catalogs remain local; the server durably stores one workspace
configuration. Restart restores its identity and revision without activating
inputs, outputs or integrations. Use **Activate workspace sources** to activate it; media
production does not resume automatically. [Getting started](getting-started.md)
covers application/server launch and the first broadcast.

Authenticated native/browser clients follow the saved server workspace, including
media and scene updates. Local drafts stay in the client catalog; selecting one
enters local editing until **Follow server workspace** or explicit save/apply.
Conflicting edits preserve the draft for explicit resolution. Read-only viewers
receive a display projection without stream keys or transport URLs. See
[settings persistence](settings-persistence.md#conflicts-and-reconnects).

## Relay

Select **Relay mode** in the sidebar and open **Relay / Settings**. Add a source
for each publisher and choose the destinations that receive it. Each source has
its own listen port. The default **Stream copy** mode preserves the compressed
streams.
The server sends FLV over RTMP(S) or MPEG-TS over SRT. The destination must
support the codecs and tracks it receives.

1. Choose **RTMP** for a publisher running on the server machine, or **SRT**
   for an encrypted publisher. Use a free listen port. Each RTMP source has a
   generated stream key that you can replace before starting. In your RTMP sender,
   enter `rtmp://127.0.0.1:PORT/live` as the server and use that source's key in the
   stream key field. If your publisher takes a single URL, select **Show full
   RTMP URL** before starting the route. Acheflow checks the key before accepting
   a publication. SRT binds to the same
   interface as the server's RTMP ingest. Configure your SRT sender in caller
   mode with the shared passphrase and AES-128 encryption. If the sender takes
   those settings in the URL, append `&pbkeylen=16&passphrase=YOUR-PASSPHRASE`
   to the displayed SRT address.
2. Use **Add output** to add the destinations for that source. Enter each full
   RTMP(S) publish URL including its stream key, or an SRT receiver URL with a
   UDP port. The relay connects as an SRT caller.
3. Enable **Transcode output** when the destination needs a different codec,
   resolution, frame rate or bitrate. Choose **Software (CPU)** or **Hardware**
   and a server encoder, then set rate control, keyframe interval,
   total stream bitrate and AAC bitrate.
4. Select **Start route**, then publish to the displayed source address. Use
   **Add source** to configure another input with its own outputs. **Stop route**
   closes that listener and its outgoing connections. **Stop all routes**
   leaves the Live program running.

Live and Relay can run together in the same project. Switch modes in the
sidebar without interrupting either worker. A busy listener reports its
protocol, address and port. Reuse an existing camera or microphone source in
multiple scenes to share the capture device.

Operators can set process-wide limits before starting the server. Use
`ACHEFLOW_MAX_VIDEO_ENCODERS` and `ACHEFLOW_MAX_VIDEO_DECODERS` for concurrent
video sessions. Set `ACHEFLOW_MAX_PIXELS_PER_SECOND` to the combined render
and encode budget, counting width × height × frames per second for each
stage. Stream copy uses no codec slots. Relay transcoding shares one decoder
and reserves an encoder per transcoded destination. Reduced preview also
requires spare capacity. Omitted limits leave admission to the underlying
drivers and FFmpeg. Zero or an invalid value disables that resource.
These limits do not measure other processes or predict GPU load.

The **Chat** tab uses the workspace’s connected channels and permissions. During
an active broadcast, chat appears in the sidebar. **Interactive** shows polls,
donations and extension actions that work without a scene.

Open **Relay / Preview** and choose the input to monitor. With **View studio**
and **Read chat**, a moderator can watch the source video next to the merged
workspace chat. Preview uses the original compressed video by default, with a
delay that depends on the source's keyframe interval. The browser decodes codecs
it supports. The desktop client uses its local FFmpeg to decode the preview.

Use **Preview source** to switch between local media and an active platform
broadcast published by a server extension. The selector is available in Relay
Preview and in Studio's source and program previews. YouTube and VK Video Live
players embed in the browser and macOS app. The player panel also provides a
link to open the player in a browser.

**Relay / Analytics** shows audience metrics, counts of forwarding, waiting
and retrying routes, and the number of outputs configured on active routes.

### Moderation

Choose **Moderation** from **Project view** to monitor an active Live or Relay
session. The view has **Preview**, **Analytics**, **Chat**, and **Interactive**
tabs. Preview lists active inputs, Live program feeds, and available broadcasts
published by extensions. Analytics follows the current session's mode. Your
device permissions determine which tabs and chat or interactive actions are
available. You can enter Moderation and return to the active media mode
without stopping the session.

**Reduce preview quality** requests a lower-bitrate H.264 preview. The server
uses a single CPU encoding worker when CPU and memory telemetry show headroom.
With insufficient headroom, the player falls back to original video if bandwidth
allows. The preview pauses with a warning when a forwarding stall is detected
or when its estimated bitrate would exceed available headroom.

### Upload bandwidth

In **Settings → General → Server**, set **Server upload limit (kbps)** to the
usable upload capacity. Saving applies immediately to Relay and Live. Enter 0 to
disable the limit. Existing servers can still use `ACHEFLOW_RELAY_EGRESS_KBPS`
as a default until an upload limit is saved.

The output editors estimate combined upload before starting and warn if the
estimate exceeds the limit. The calculation includes audio and a 5% overhead
allowance. Live includes enabled outputs across both formats. Relay includes
running routes and the route being edited. For **Stream copy**, enter the
publisher's combined video and audio bitrate. An empty field leaves that part of
the estimate unknown. Warnings are advisory. Both modes pause preview when
upload capacity needs to be reserved for destinations.

Relay runs on the selected server and keeps running when you switch tabs or close
the client. A publisher can reconnect after a disconnect. Up to eight sources
and eight destinations per source can be
configured. Simultaneous publishers should use distinct destination stream keys.
Relay requires media management permission. The **Server load** panel shows
the last 60 seconds of CPU, RAM and available GPU metrics for the whole server.
Starting a route starts the shared sampler even when no client is polling.
The form keeps the credentials for the current client session. Restarting the
server clears the relay.

## User flow

1. In **Live / Sources**, choose **Add source**, then add an RTMP stream, SRT
   stream, camera, microphone, or overlay. Use **Add to server** on a new card
   when editing the server workspace. For a new or inactive workspace, use
   **Activate workspace sources** to start listening and capture. Expand a live
   video source to see its preview and input status.
2. In Scenes create a scene, add source layers, and set placement/size. Layer
   order is compositing order, last on top. Select a layer and drag its corners
   to resize, or set exact geometry in the CSS inspector.
   Layers remain inside the base canvas. The layer list runs front-to-back;
   Forward/Backward changes stacking order. Source crop insets select a region
   in native input pixels before it is fitted into the destination rectangle.
   These controls edit the flat layer canvas. 3D object/viewports and camera
   transforms are described in [scene controls](controls.md#3d-scenes-and-viewports).
3. In Mixer select a scene and configure source/track sends and stereo buses.
   Track zero of each distinct video-layer source defaults to Program; additional
   tracks need explicit sends. Destination cards omit routing controls; new outputs
   use Program. Existing JSON routes are preserved. See [audio capabilities](audio-capabilities.md).
4. In Studio, open **Source preview** with **Choose source** and select a camera,
   microphone or network input. The panel shows video and available audio track
   levels before scene composition. An already active source uses its existing
   capture. With the workspace inactive, the panel opens only the chosen saved
   input temporarily. Closing the panel or leaving Studio ends its requests.
   A temporary capture expires about seven seconds after its last request.
   Use **Open preview** here or on a card in **Live / Sources** to see only that
   source in a larger view. **Close preview** returns to the starting tab.
   This preview leaves the current program and audio routing in place.

   Choose a horizontal and/or vertical scene. **Preview draft inputs**
   starts temporary capture for that format's draft. **Start program preview**
   runs the server composition without sending it to destinations. Use
   **Start format preview** to run a single composition, **Start output** to
   publish to one destination, or **Start all outputs** to publish to the
   enabled destinations. Once a preview is running, the global output controls
   act on the running formats. **Stop format** stops that composition and its
   outputs while the other format and the workspace inputs stay active.
   Studio starts saved scenes and destination settings when the workspace is
   already on the server.
   Choosing a different scene opens its draft preview. **Take live** switches
   the program for that format to the saved scene. In a preview-only session,
   the same action is called **Use scene**. On narrow screens, the scene
   switching bar stays above the scrollable Studio view. It shows the Program
   and next scene for each running format.
   **Stop output** stops one destination and cancels its automatic retries
   while Program and other destinations continue. **Start output** starts it
   again. **Restart output** reconnects one destination. **Restart all outputs**
   asks for confirmation and lists the enabled destinations in running formats,
   including stopped destinations that will start. Each active output
   gets an independent FFmpeg process that scales and encodes frames from the
   shared renderer for its format. Each destination has its own protocol, codec,
   encoder, resolution, bitrate and CBR/VBR mode. Settings cards expand/collapse and support removal. CBR uses matching
   min/target/max rates plus encoder-specific CBR switches (including x264 HRD
   and VideoToolbox constant bitrate); VBR retains a capped variable rate. Legacy
   JSON without `bitrate_mode` defaults to VBR. **Stream bitrate / limit (kbps)** covers video
   and audio together. Studio and Relay transcoding subtract **AAC bitrate (kbps)**
   (64–320, default 128) to get the video target for CBR or ceiling for VBR.
   For example, 12,000 total with 128 AAC leaves 11,872 for video. Changing
   AAC keeps the total fixed. Video must stay within 100–100,000 kbps.
   Live presets set totals of 2,500, 4,500 and 8,000 kbps. Saved profiles
   retain the video component in `bitrate_kbps`. Older Live profiles without
   `audio_bitrate_kbps` retain their video rate and add 128 to the displayed total.
   The upload estimate adds 5% once (12,600 kbps in this example). Measured
   muxed traffic varies with encoder output and container overhead.
   Each output has a **Keyframe interval (seconds)** setting (1–20, default 2).
   The encoder receives a GOP limit and periodic keyframe requests on the media
   timeline. Older JSON without `keyframe_interval_secs` uses 2 seconds. Use
   **Save output profile** in Settings to save a destination’s transport and
   encoder settings. Studio uses the saved profile for framing and encoded
   preview. An active destination continues with its current settings until
   you select **Restart output** for that destination. A stopped destination
   starts with the saved profile. Temporary transport failures show a
   reconnect attempt on the affected output.
5. Scene edits show up in the local preview as you work. Use **Save scene** or
   **Update on air** to publish the selected scene's content. Mixer edits for
   saved server scenes apply as you work and keep
   the video encoder running. In **Live / Settings**, use **Save canvas and FPS**
   to save the base canvas and render rate of one format. Stop that format
   before saving its canvas, adding or removing a destination, or changing
   which destinations are enabled at its next start.
   Stop live leaves registered inputs available; deactivate sources stops both
   composition and incoming publishers.

Sources show connection state, decoded frame count, native frame dimensions,
reported FPS when available, audio availability and input errors. Studio counts
outputs on air, starting, reconnecting, failed or stopped for each format.
The Program view shows **On air** once an output reports streaming. Each
destination shows its state, FFmpeg progress frame count and available diagnostics.
It also lists each selected scene source as receiving video or waiting for input,
so an active compositor with disconnected inputs is not mistaken for a frozen preview.
Reloading the GUI does not stop a server-side live session.
If Studio loses contact with the server, it keeps the last confirmed program
and output status visible with the time of that update. Start, stop, restart
and scene-take controls wait for the server's current status. Studio also
refreshes the status when one of those commands returns an unknown result.
Studio, Overview and Relay show up to 60 seconds of CPU, RAM and GPU history.
CPU and RAM normally sample every 250 ms. Device metrics sample about once
per second when available:

- On macOS, a compatible GPU driver exposes device activity and the amount
  of system memory used by the GPU through IORegistry.
- On Linux, compatible DRM drivers expose GPU activity and dedicated
  memory. On Linux or Windows, `nvidia-smi` from the NVIDIA driver adds
  per-GPU activity, VRAM used/total, and encoder and decoder activity if supported.

The graphs leave unavailable device counters blank. The server does not
sample Neural Engine utilization. For neural filters, model-run time and
missed frame deadlines are separate measurements from device activity.

Each format shows observed and target FPS, p95 render time including readback,
and the share of render attempts over the frame budget. **Render graph** shows
the last minute of p95 values against the format's frame budget. On adapters
with GPU timestamp support, the graph also shows the latest sampled frame's
GPU time per layer and pass. Time is sampled once per second and when the
program scene changes. Cached layer effects cost no GPU passes on that frame.
Viewport composition batches the layers together. Its timing, the 3D camera
pass and the GPU readback copy appear separately. Destination
cards show FFmpeg's FPS and speed relative to real time, repeated frames,
inserted 20-ms silence blocks and automatic reconnects. Use
[output-track profiling](development.md#output-track-profiling) to inspect
separate video and audio timings.
**Preview FPS** in Studio and Live / Settings sets the client snapshot rate
from 1 to 60 FPS (default 10). Studio samples at up to the configured FPS of
the format. Each format renders once, at its own FPS, and shares the frames
between preview and the destination encoders. Actual preview FPS depends on
render speed, image encoding and the connection. When a preview request fails,
Studio keeps the last received frame and marks it **Preview frozen** until a new
frame arrives. Changing preview targets or losing access clears the previous
frame. Program and encoded previews also show **Preview frozen** when successful
responses keep reporting the same frame for three seconds. New frames have
distinct IDs even if the scene is still.

In Studio, **Preview profile** switches between the scene canvas and the
destinations configured for the running format, including disabled destinations.
The canvas and **Before encoding (PNG)** display lossless snapshots of the shared
frames. Destination framing scales the canvas to that profile's resolution.
Snapshots use at most a 4K pixel budget. The server shares matching snapshots
between viewers. **After encoding** tests the selected destination's resolution,
encoder, muxer, rate control, frame rate and keyframe interval without connecting
to the destination. It exports decoded PNG snapshots at up to 15 FPS. Two encoded profiles per format can be previewed concurrently,
and the encoder closes after four seconds without requests. Profile previews
show the server's scene. A draft preview shows the selected scene from the
local project. **Edit draft** opens the primary-viewport layer inspector in
Studio. It shares undo history with **Scenes**. The running program stays in a
separate preview alongside output status and the program mixer.
While workspace sources are inactive, **Preview draft inputs**
temporarily opens the saved inputs used by the scene's visible viewports and
its routed audio tracks. Overlays remain part of the draft. Switching scenes
changes which inputs Studio requests. **Stop draft capture** or leaving Studio
ends the requests. An input stays active as long as any viewer renews it, and
releases about seven seconds after the last request. The draft preview can
show input meters. Use **Add scene to server** or **Save scene** to publish the
draft. **Update on air** publishes
changes to the current program scene. **Take live** is enabled
when the previewed scene and its sources match the saved version. It switches
that format without publishing other draft edits or restarting outputs.
In **Studio**, use **Listen** on a source track or a running scene bus, or
**Listen to source** in the individual preview. Track and source monitoring
play the input before scene mixing. Bus monitoring plays the live bus after
its mix and before destination-specific gain. **Monitor volume** changes
local playback. Only one monitor plays at a time on a device. Listening
requires Studio View and Media Manage permissions.
Choose headphones or another playback device under **Settings → General →
Audio monitoring**. The client saves the selection across workspaces. Changing
it stops local listening. Select **Listen** again to use the new output. If the
saved device is unavailable, reconnect it or explicitly select **System default**.
Browsers expose specific outputs only when the browser and site permissions
support it. If the browser needs permission to discover audio devices, use
**Allow browser device discovery**. The client releases the microphone after
the permission check.
The Studio preview widget reuses two wgpu textures per visible preview; the editor
uses the shared GPU scene renderer with bounded per-layer textures. It bypasses Blitz's unbounded URL/image caches; widget
resource registrations are automatically released by Blitz when the node drops.
Inactive tabs do not mount preview widgets or fetch snapshots.

## Output setup

In **Live / Settings**, expand a destination and select **Output protocol**.
Existing destinations default to RTMP. Each format can mix RTMP and SRT
destinations.

- **RTMP** sends FLV to an `rtmp://` endpoint using the configured stream key.
- **SRT** sends MPEG-TS in caller mode to a receiver listening at
  `srt://receiver.example:9000`. The optional **SRT passphrase** must match
  the receiver. Use 10–79 ASCII letters, digits, underscores or hyphens.
  Append `?latency=120000` for 120 ms, or include a URL-encoded `streamid`
  if required by the receiver. See the [FFmpeg SRT options](https://ffmpeg.org/ffmpeg-protocols.html#srt).

Check the [server's FFmpeg capabilities](ffmpeg.md#srt-input-and-output) if the
chosen transport has no available encoders. Use **+ Output** and **Save new output**
to add a destination to the server. **Remove** and **Output at next start**
save their changes immediately. Save transport and encoder changes with
**Save output profile**, then start or restart that destination from Studio.

## Source setup

To check one saved source while the workspace inputs are inactive, open its
card and select **Preview source**. For a microphone, use **Check microphone
level**. Video snapshots and microphone levels use the saved capture settings.
Source previews fit the complete frame according to its aspect ratio, including
portrait camera modes.
For RTMP and SRT, start the publisher after opening the preview. This registers
only that input temporarily, so the format renderers and outputs remain idle.
Closing the card, leaving Sources or losing the connection ends its periodic
requests. The server releases the input seven seconds after the last request.
Concurrent viewers share the same input, and activating the workspace reuses
a previewed input when its capture settings match.


On macOS, the camera and microphone pickers update when devices are connected
or disconnected. For a USB camera such as an Osmo, select **Webcam** on the
device so macOS exposes it as a video input.

Names and preview dimensions save when you complete the field. Transport and
device edits take effect when you use that card's **Reconnect** button. If
capture is inactive, **Save capture settings** stores the settings for the next
activation. **Remove** removes that source and its layer and mixer references.
These actions preserve the active scene and other inputs.

- **RTMP.** Copy the ingest URL to the publisher's server field and the source's
  stream key to its key field. The listener address is shown in Sources.
- **SRT.** Select a separate UDP port per source. The server listens on the same
  interface as RTMP. Copy the caller URL with its passphrase into the publisher
  and send an MPEG-TS stream with H.264 video and optional AAC audio. The
  receiver uses the first video track and first audio track. **Add source**
  shows whether SRT is available. Use **Refresh FFmpeg** after installing an
  [SRT-enabled build](ffmpeg.md#srt-input) on the media server.
- **Camera.** On macOS, select a connected camera by name. Activate workspace sources and
  grant camera access when the Acheflow app asks. The server opens each camera
  by its saved device identity. Add each camera once and reuse it across scenes.
  The source card can switch devices, choose a **Capture mode** reported by that
  camera or keep **Auto**, and mirror the source horizontally. **Capture mode**
  and **Mirror horizontally** apply directly to the saved device while the
  workspace is synchronized. Use the card's capture action when changing the
  device. Resolve any workspace conflict shown below the Live tabs before
  applying capture settings. Camera capture preserves native dimensions,
  including portrait modes. Set rotation on the layer in the scene.
  The card reports the observed incoming FPS after frames arrive.
  Camera sources provide video.
  The device list refreshes while the picker is open. For OBS, start
  **Virtual Camera** on the Mac running the media server. If macOS blocks the
  OBS camera extension, enable it in System Settings. See
  [OBS virtual camera troubleshooting](https://obsproject.com/kb/virtual-camera-troubleshooting).
- **Microphone.** Choose a built-in, USB or other audio input detected by the
  macOS server. The source card lets you change **Device** and select
  **Capture quality** from the sample rates, bit depths and channel counts
  reported by that device. **Auto** uses its current format and is selected
  when you switch devices. Use **Reconnect microphone** during capture and grant microphone access when
  prompted. The card shows input status and levels. In **Live / Mixer**, select
  the receiving scene, set the microphone's **Send → Program** to the desired
  level (0 dB for unity gain). Repeat for each scene
  that needs the microphone, using whichever bus its output selects.
  Studio shows gain, mute, balance and up to 250 ms of audio delay. Microphones
  work without a scene layer and start unrouted. The browser lists devices on
  its connected server. Reuse each microphone source across scenes.
  Capture quality controls the hardware input. The mixer receives stereo
  48 kHz PCM and the destination keeps its configured encoding.

## Chat and extension visual sources

In **Live / Sources**, choose **Add source → Chat**, then add that source as a layer
in a scene. It displays the merged chat supplied by enabled provider extensions.
The source settings select channels, a message limit, display lifetime and entry/
exit durations. The defaults are twenty messages, fifteen seconds of display,
250 ms for entry and 300 ms for exit. Layer geometry controls placement and size.
Save the overlay settings and scene to update the server's output.

The source CSS editor styles `.chat`, `.chat-message`, `.chat-author`, `.chat-body`
and `.chat-platform`; role classes include `.broadcaster` and `.moderator`.
`.entering` and `.leaving` select animation phases. CSS can use
`--chat-enter-duration` and `--chat-exit-duration` with custom `@keyframes`.
The renderer owns each node's animation delay so existing messages do not restart
when new data arrives. Moderation deletions disappear immediately; the message
limit drops overflow entries, while timed expiry uses the exit animation.

Message text is escaped, and external CSS resources and scripts are disabled.
Editor previews and the output compositor use the same visual-document renderer,
including transparent areas over lower layers. Visual sources have no audio tracks.

Enabled server extensions can publish their declared visual source types. Installed
types appear beside the built-in Chat button, with extension-defined public settings
and a source CSS editor. The sample extension provides an Action counter source.
Disabled/replaced instances cannot keep publishing stale visual output. See the
[extension source contract](extension-contract.md#visual-source-documents).

## Layer CSS and GPU effects

The layer inspector exposes one CSS editor instead of separate position/size/crop
fields. `.layer` (or `:layer`) is the styled box. Bare declarations are accepted,
or use a full stylesheet with local `@keyframes`. Every layer is an isolated
Blitz document, so its selectors/keyframe names cannot affect other layers or the
control panel. HTML, external CSS imports/fonts/URLs are rejected; no network
provider is installed in these documents.

```css
.layer {
  left: 24px;
  top: 24px;
  width: 60%;
  height: 280px;
  --crop-left: 10%;
  --crop-top: 0px;
  --crop-right: 0px;
  --crop-bottom: 0px;
  object-fit: contain;
  object-position: 50% 50%;
  border: 4px solid #ff9944;
  border-radius: 24px;
  opacity: 0.9;
  animation: pulse 2s ease-in-out infinite alternate;
}
@keyframes pulse { from { opacity: .5; } to { opacity: 1; } }
```

Crop insets accept non-negative native source pixels or percentages and must
leave a nonempty region. They are evaluated before effects/fitting; CSS
`clip-path` can additionally clip the decorated box. Crop custom properties do
not currently evaluate `calc()`. `object-fit` supports fill/contain/cover/none/
scale-down; object-position is resolved by Stylo, including percentages/lengths.
Use percentage geometry for layouts that adapt to a changed base canvas;
explicit CSS pixels keep their size. Legacy geometry/crop fields remain as the
fallback for old workspace files, while CSS takes precedence when supplied.

Drag the layer's corner with **Shift** to preserve its current proportions, or
with **Shift + Option/Alt** to use the incoming source dimensions. The opposite
corner stays fixed. Moving and resizing snap to the orthographic canvas edges.
The handles edit left/top/width/height in the last plain `.layer` rule
in place, preserving crop/decoration/keyframes without growing the stylesheet. Handles describe
the layout box before CSS transforms. The front-to-back list controls layer order.
Draft code is validated on blur/Update layer (Load file is also available).
Invalid code stays in its layer editor with an error; it does not replace valid
code. Layer/effect identities are saved in workspace JSON (older files receive
identities on import). Switching layers or reordering retains each visited
inspector and its draft, native selection and cursor. Two layers of the same
source have independent identities. CSS/WGSL syntax highlighting shares an
ordinary Blitz textarea, with scroll rails shown only on overflowing axes; no
browser-only editor is used.
**Save scene** or **Update on air** publishes the selected scene. CSS is limited to
16 KiB/layer. Stylesheet edits rebuild that layer document; keyframes are sampled
against the common scene timeline, but transitions between separate stylesheet
edits are not retained.

**Color correction** combines brightness, contrast, saturation, grayscale, gamma
and opacity in one GPU pass. Gamma defaults to 1.00. Higher values brighten
midtones and lower values darken them. **Chroma key**, **Blur** and custom WGSL
are separate effects. A layer can have up to eight ordered effects, each with its
own enable, remove and move controls. Previously saved effects keep their original
order and settings.

Add **Chroma key** and enter a hex RGB key color. **Tolerance**
sets the chroma range to remove. **Softness** feathers the transition, **Edge
smoothing** samples nearby pixels, and **Despill** reduces the key-color fringe.
**Amount** controls the strength of the key. Save the scene to use
the same settings in Studio and the broadcast.

Custom WGSL uses this signature.

```wgsl
fn effect(uv: vec2<f32>, color: vec4<f32>) -> vec4<f32> {
  return vec4<f32>(mix(color.rgb, vec3<f32>(1.0) - color.rgb,
                      params.strength), color.a);
}
```

The host provides `sample_source(uv)`, `params.time` (seconds), `params.strength`
(amount/100), `params.size` (effect texture dimensions), `params.source_size`
(native decoded source dimensions, or offline pattern dimensions). Input/output colors use straight RGBA; a final
host pass premultiplies pixels for CSS/Vello blending. Naga validates WGSL before
GPU compilation. Custom resources, extra entry points, loops/storage writes and
oversized functions are rejected. Shader code is capped at 32 KiB/effect.

`acheflow-composition::gpu::GpuScene` is used by the native/WASM canvas widget and
by the server's windowless wgpu + Blitz/Vello renderer. Input textures and the two
processing textures per layer are reused; changed dimensions unregister the old
resources. CSS decoration/animation is rendered by Blitz over the processed video.
Editor source snapshots use the configured preview refresh rate. Without a fresh decoded frame, only the
scene editor substitutes a cached detailed test-pattern SourceFrame before GPU
processing. Real snapshots carry their original dimensions in `X-Frame-Width`
and `X-Frame-Height` headers, so px crop, object-fit and shader parameters use
native dimensions. JPEG snapshots now retain those dimensions at quality 95;
there is no preview-only downscale or upscale. A fixed camera capture mode sets
the offline pattern’s intrinsic size and aspect ratio. Cameras in Auto and other
video sources use the saved source `resolution` for the pattern. Disconnects and
stalls restore the pattern, and real frames replace it on the next snapshot.
Studio and broadcast missing inputs
remain black/silent. Studio editor overlays are never painted over composition;
errors, empty states and connection status remain outside its image.
CSS/WGSL animation can redraw between
snapshots; the server renders at configured FPS independently of any open GUI.
Server time/renderer/errors are exposed in format status. GPU readback produces
RGB24 for FFmpeg; zero-copy hardware-encoder integration is not implemented.
JPEG compression and the preview refresh rate can differ from the full-rate output.
The scene header has **Undo** and **Redo** for draft layer and viewport edits,
camera and object inspectors, and scene renames. See [scene editing controls](controls.md#3d-scenes-and-viewports).

## Media path

The Tokio RTMP listener uses `rml_rtmp` session/handshake parsing. Application plus
token must match a registered source. Token comparison is constant-time for
equal-length values; new tokens use OS/WebCrypto randomness (32 bytes). Unknown
tokens, playback requests and duplicate active publishers are rejected. Rotating
or removing a source cancels its publisher/decoders. Authenticated streams are
reconstructed as FLV tag sequences, with extended timestamps preserved.

Each RTMP input has a video decoder and up to eight independent audio-track FFmpeg
decoders, fed by bounded channels of eight packets (maximum packet 2 MiB).
The RTMP adapter demultiplexes legacy track zero and Enhanced RTMP v2 OneTrack,
ManyTracks and ManyTracksManyCodecs before decoding. Known Enhanced audio
FourCCs are AAC, Opus, MP3, FLAC, AC3 and EAC3; actual decode support depends on
the installed FFmpeg. ModEx and other unknown extensions fail explicitly.
Video is decoded to native-size RGB24 without scaling or padding; each audio
track becomes stereo 48 kHz signed PCM. FFmpeg performs mono duplication/downmix. A named FFmpeg
`showinfo` filter reports one dimension pair per RGB frame through stderr; a
bounded queue of eight descriptors pairs these with the raw stdout pixels.
Checksums are disabled, informational logs are discarded, and malformed frame
descriptors stop the decoder. Implicit FFmpeg autoscaling is disabled, so changed
input dimensions are supported within the same connection. Frame dimensions
come from decoding, not publisher metadata. Decoders limit input pictures
to 8,294,400 pixels, each dimension to 7680, and single FFmpeg allocations to
64 MiB. The compositor keeps only
the latest input image; after two seconds without a frame that layer contributes
no pixels. Uncovered canvas is black. Scene layer geometry and `object-fit`
control scaling/fitting; use `contain` to preserve aspect ratio or `cover` to
fill the layer with cropping. Pixel crop insets are checked against the actual
source at render time, since offline pattern dimensions need not match it.
GPU source uploads are skipped while the decoded image is unchanged; static effect results are reused. CSS and time-dependent shaders still advance.

Each active orientation has a windowless GPU compositor paced at its configured FPS and a
20-ms audio engine. Each scene owns up to eight stereo buses and 64 strips keyed
by source ID and wire track ID. Legacy scenes route track zero of each distinct
video-layer source once to Program (bus 1); additional tracks start unrouted.
Explicit strips override those defaults, including an empty send list.
Gain/send/master controls span 0–200%, stereo balance −100 to +100, with mute and
scene-wide solo. Float sums retain headroom until each destination gain/mute
and final i16 saturation; there is no source-count averaging. Missing PCM is
silent. Timestamped blocks share a per-source clock and bounded 48-block playout
queues; large discontinuities rebase instead of building a backlog. This is not
a claim of qualified end-to-end A/V synchronization.

Every destination stores its scene→bus map (default Program), so two destinations
can share one mix or use isolated mixes. Existing JSON routes remain supported.
Live / Mixer and the Studio mixer save channel, send and bus changes as you work.
Changes target one scene's mixer. Studio follows the applied scene during
streaming and the selected scene while offline. Local-only scenes keep their
mix in the draft. The server preserves the selected program scene, video
encoder and unrelated workspace settings when saving the mix. Status reports
source tracks, stereo peak/RMS, bus levels, clipping and the applied destination
scene/bus.

Each Studio track has **Auto**, **Auto + trim**, and **Manual** sync modes.
Auto follows the same source's presented video PTS. Auto + trim adds a
saved, signed correction of up to 250 ms. Manual applies that correction
with the audio playout clock. Positive values delay the track. Negative values
delay source video, which all its tracks share in that scene. Sync settings
take effect as you edit them. Frame cadence and the bounded video history can
limit the achieved delay, which Studio reports as buffering alongside the
applied delays. Auto uses several distinct presented frames to acquire the
clock and outputs silence during that interval. It reacquires after a source
reconnect or a large PTS discontinuity. If usable video PTS are unavailable,
the mixer uses bounded audio playout and reports the missing common timestamp.
The clock correction in Studio is a PTS-derived estimate. The marker probe measures
end-to-end offset. See [sustained A/V timing](development.md#sustained-av-timing).

With Studio, Mixer or Sources open, the client requests media telemetry up to
ten times per second. Overview and Relay request load updates four times per second.
The telemetry response carries levels, render timing and new load samples.
Unchanged load samples stay in the client graph history. Media status refreshes
separately, about once per second in the foreground.
Audio meters move toward each reported block peak over 200 ms. A marker holds
each channel's peak for one second. Clipping and full-scale input indicators
stay visible for one second after the last affected block.
Preview FPS controls image snapshots independently. Each output consumes the
latest composed image and its own bounded PCM stream, encoded as one AAC stereo
track, 48 kHz / 128 kbps. Each encoder attempt starts its video clock at the
first PCM block's scheduled time and retains that block while FFmpeg connects
to its audio socket.
Internal PCM sockets bind to ephemeral loopback ports. The output replaces up to
eight missed 20-ms PCM blocks with the same duration of silence, then drains the
retained blocks in order to preserve the encoder's sample timeline. The loss
budget covers both gaps in mixer scheduling and discarded queue entries and
resets when the output catches up. For short gaps the video writer preserves
each missing slot, using the previous image until the latest image's render
time. Catch-up is limited to 160 ms rounded up to a frame (up to 300 ms while
FFmpeg starts).
Greater loss, a closed
mixer channel or a failed or timed-out socket write marks that destination failed.
A blocked or failed output does not stall the compositor or another destination.
For recognized transport failures, the server starts a fresh encoder after
1, 2, then 4 seconds of backoff. After 30 seconds worth of encoded video, the
retry budget resets. Rejected credentials, encoder configuration errors and
unrecognized failures are terminal, as is exhaustion of the three retries.
Stop and deactivation cancel backoff and reap the process before the active
format can be replaced. Restart output cancels its outstanding retry and starts
one encoder with a fresh budget.

Current execution limits: 8 sources, 32 layers per scene, 8 outputs, source decode
frames at most 8,294,400 pixels, manual offline pattern sizes at most 2,073,600
pixels, and composed/output frames at most 8,294,400 pixels.
FPS remains 1–120; throughput depends on scene size, hardware and encoder.
Composition uses 8-bit RGBA GPU textures and RGB24 readback. HDR/color management,
transition effects, recording and production A/V
latency qualification are not implemented. Chat and WASM guest execution remain
separate work. Hardware encoders can fail at runtime even when listed by FFmpeg;
their failures are shown in Studio.

## API and local access

All media API routes require [device authentication](server-access.md), including
previews and loopback clients. Mutations require `X-Acheflow-Request: 1` and the
corresponding management grants; full Apply/Start requires workspace, scene, media
and extension configure/run permissions because it replaces their configuration.

- `GET /api/media/capabilities` reports SRT input and output support from the server's
  FFmpeg. `GET /api/media/cameras` lists available local video devices for
  operators with media management access. `GET /api/media/microphones` lists
  available local audio inputs for the same operators.

For commands targeting the active project, pass both `workspace_id` and
`project_id` from the same status snapshot. This also applies to control
commands and the `acheflow_command` tool. Full workspace payloads use
`id` and `project_id`. Refresh after a conflict before issuing another edit.

- `GET /api/live/status`: active `workspace_id` and `project_id`, RTMP bind address, source and format/output state; no tokens or destination URLs/keys. Sources report cumulative `received_bytes` and rolling `bitrate_kbps`; outputs report their workspace `index`, `sent_bytes` and `bitrate_kbps`. An output waiting for or making an automatic reconnection reports `state: "starting"` and the one-based `reconnect_attempt`. Input bytes count compressed audio/video payload, output bytes count FFmpeg FLV or MPEG-TS mux bytes. Rates use a two-second rolling window; transport overhead and GUI preview traffic are excluded. Output counters reset when a new encoder starts; input byte counters span publisher reconnects.
- `PUT /api/live/config`: apply a workspace. Layout/source validation is independent of unfinished output drafts. Running encoding profiles cannot be changed.
- `GET /api/live/telemetry` returns audio levels, render timing and server load
  without media configuration. Supply `after` with the last load sample's
  timestamp in milliseconds to receive only newer load samples. Server load
  requires the media management permission.
- `POST /api/live/format/settings` saves one canvas, destination addition, removal
  or enabled state. It takes both IDs, expected edit revision, orientation
  and a tagged edit, and returns the saved revision. The target format must be stopped.
- `POST /api/live/format/start` starts saved compositions. Send both IDs,
  expected edit revision, scene IDs in horizontal/vertical order, a preview-only
  flag and an optional output target. Use `null` for an orientation to leave alone.
- `POST /api/live/format/stop` takes both IDs and orientation and stops that
  format's compositor and outputs.
- `POST /api/live/start`: `{ "workspace": <workspace>, "formats": ["horizontal", "vertical"] }`. Starts the requested formats. Set `"preview_only": true` to leave all enabled outputs stopped, or set `"output": {"orientation": "horizontal", "index": 0}` to start one output. With neither field, the session starts all enabled outputs in the requested formats.
- `POST /api/live/output/profile` saves the transport and encoder profile for
  one existing output at the expected workspace revision. The response returns
  the new revision. Running output status reports `restart_required` while
  that encoder uses older settings.
- `POST /api/live/outputs` requires Media Manage permission. `{ "workspace_id": "<workspace id>", "project_id": "<project id>", "action": "start" }` starts stopped or failed enabled outputs in the running formats. Use `"action": "restart"` to restart active outputs too. The `output` target uses the same orientation and zero-based index as the start request and is required for `"action": "stop"`. Stop cancels retries for that destination and can be repeated safely. Servers that support stop report `stop_output_supported` in live status. The response reports individual destination errors in each output's status.
- `POST /api/live/mixer` validates and saves a batch of track or bus edits for the current workspace revision. The response acknowledges the new revision. A revision conflict preserves the local draft.
- `POST /api/live/sources` saves an edit for one source at the current workspace
  revision. Capture changes restart only the affected input while active.
  Registering or editing an input in an inactive workspace preserves that state.
- `POST /api/live/scenes` registers, edits or removes one scene at the current
  workspace revision. Content edits save its name, layers and spatial graph,
  preserving the mixer and program scene selection. A running program scene
  must be switched away from or stopped before removal.
- `POST /api/live/take` switches one running format to a saved scene using
  `workspace_id`, `project_id`, `expected_revision`, `orientation`, and `scene_id`.
  A successful response acknowledges the new revision. Other formats and
  the workspace's source, output and scene settings are preserved.
- `POST /api/live/output/restart`: `{ "workspace_id": "<workspace id>", "project_id": "<project id>", "orientation": "horizontal", "index": 0 }`. Restarts one enabled destination with its applied profile. Index is the original workspace output index, including disabled entries. Owner mismatches return 409; inactive formats or absent/disabled destinations return 422. Other encoders, the compositor and audio mixer continue running.
- `POST /api/live/stop`: `{ "workspace_id": "<workspace id>", "project_id": "<project id>" }`. Idempotent for the matching project.
- `DELETE /api/live/config`: same control body; stop and unregister inputs.
- `GET /api/live/preview/horizontal.jpg` and `vertical.jpg`: composed previews.
  Use the `x-frame-id` response header to tell whether a Program or encoded
  preview has advanced. Repeated responses for the same frame have the same ID.
  This header is optional when using an older server.
  Optional `output` selects a zero-based destination index in that format
  and returns a JPEG at the destination resolution up to a 4K pixel budget.
  Add `mode=lossless` for a PNG from the shared canvas or the selected
  destination framing. The lossless snapshot honors the same pixel budget.
  Add `mode=encoded` with `output` for a PNG decoded from the locally encoded
  video. A warming-up encoder returns 202, a full preview pool returns 429,
  and an unsupported profile returns 422.
- `POST /api/live/source-preview` starts or renews temporary capture of a saved
  media source. It accepts `workspace_id`, `project_id` and `source_id` and requires media
  management permission. A preview expires after seven seconds without a request.
- `GET /api/live/source/{id}`: input snapshot. Requires Studio view permission.

Preview URLs include `?workspace=<workspace-id>` to avoid displaying another
workspace's frames after a switch. Snapshots use `Cache-Control: no-store`. Errors use an
`error` string; stop/deactivate return 409 for stale owner ids. A server with live
formats or connected publishers cannot be silently replaced by another workspace.
The GUI has an explicit stop/deactivate-active-workspace action for this case.
FFmpeg output errors redact the destination URL and key.

Defaults are HTTP `127.0.0.1:21295` and RTMP `127.0.0.1:1935`. Configure
`ACHEFLOW_HTTP_ADDR`/`ACHEFLOW_RTMP_ADDR` to change listener addresses.
Use trusted HTTPS and [pair each device](server-access.md) for remote Studio
access. HTTP control operations require the corresponding grants. RTMP
tokens authorize publishers but plain RTMP does not encrypt them. New source URLs
may be edited for external hostnames/NAT; editing the URL does not bind another
listener or open a port. Use a release server build for live workloads.

## Verification

The GPU integration test checks actual CSS border/crop/fitting pixels, custom WGSL,
scene-clock animation and bounded texture bindings on a real GPU adapter.

```sh
cargo test --workspace --locked
cargo test -p acheflow-server --locked -- --ignored --nocapture
cargo test -p acheflow-composition --features headless --locked -- --ignored --nocapture
```

The opt-in RTMP integration tests use only ephemeral loopback listeners and
synthetic FFmpeg sources. It checks invalid-token rejection, duplicate-publisher
rejection, decoding, actual red/blue pixels after RTMP re-encoding, non-silent
source audio at the receiver, both orientations, live repositioning without
restarting the format, missing-source fallback, reconnect, token revocation,
stale-owner rejection, live crop/opacity/stacking edits through RTMP, JPEG delivery, and one destination surviving failure of
another. They also check retry exhaustion, automatic recovery after losing an
active destination, manual restart and cancellation during backoff. Native-size regressions cover landscape/portrait reconnects despite a
different offline pattern size, and resolution changes inside one decoder.
No platform credentials or external streaming services are needed.

References: [rml_rtmp sessions](https://docs.rs/rml_rtmp/latest/rml_rtmp/sessions/index.html),
[FFmpeg raw media and progress options](https://ffmpeg.org/ffmpeg.html),
[showinfo frame metadata](https://ffmpeg.org/ffmpeg-filters.html#showinfo).

Audio acceptance is `real_scene_mixer_multitrack_sources_and_live_destination_routes`:
it sends stereo tones 440/660 and 880/1100 Hz in one RTMP source and
1320/1540 Hz in another, through two independent output encoders and RTMP sinks.
Spectral checks prove selected-tone presence, bus isolation and L/R balance;
live route/mute/scene edits and source reconnect preserve the running compositor.
Exact PCM tests additionally cover gain, solo, master mute and saturation.

UI sliders replace bounded audio/effect amount fields: channel/bus/destination
gain, sends, stereo balance and effect strength/radius. Studio places gain faders
beside the vertical L/R meters. Dragging keeps control outside the narrow rail;
arrow keys change one step, Page Up/Down ten steps, Home/End select the limits,
and the reset button restores the control default. Changes use the existing
local-save / Apply flow. Resolution and bitrate keep precise numeric editors.
