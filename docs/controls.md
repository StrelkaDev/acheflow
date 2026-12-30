# Interaction, audience, 3D scenes and MCP

Implementation follows the [provider-neutral v2 contract](extension-contract.md).
Local account panels are implemented. Continuous executor integration, model import,
lighting and authored animations remain unfinished; see the [roadmap](roadmap.md).

## Extensions and interaction

The shared browser/native Extensions page has **Client** and **Server** tabs.
Client shows the current browser/desktop client and workspace; Server identifies the
selected server endpoint and contains server logic, saved permissions and connected
executors. Connection/Apply/conflict notices are confined to Server. Arrow keys and
Home/End switch tabs with keyboard focus; switching preserves card drafts. Client
cards come from local installations, including
the browser's build-time bundle, and remain configurable while the server is offline.
Their enablement/public config are workspace-local `client_extensions` values;
Apply/Start never send them to the server. Server logic cards come from server
snapshots and retain the existing Apply/enable/panel lifecycle. Saved permissions
and connected executors are shown separately for the active workspace.

Client provider cards report a connected executor or **Not connected**. Their toggle
saves a local preference; it does not register permissions or authorize an account.
Provider WASM panels handle local account connection in the shared UI. The native
library owns WASM, credential captures and bounded I/O; continuous executor
scheduling and its studio integration remain separate. External executors can already register via MCP using
explicit workspace policy without provider installation on the server. There is no
server token input or server-side platform transport. [Setup and implementation
limits](client-executor.md) describe the bridge. Qualify actual provider operations
with the configured applications/accounts before production use.

Chat is part of Live / Studio and moves to the shared sidebar during streaming.
Use **Send all** below the message field, or select one or more destination icons.
Read-only channels remain visible with disabled send controls. Hover or focus an
icon for its channel, access and provider details, including the selected live
broadcast. Delivery icons show per-target outcomes in their tooltips. Channels
come from live authorized client connections or enabled logic extensions. Outgoing messages merge into one history entry with a
result for each target. Receipts suppress duplicate echoes. Timeouts/connection
loss report unknown outcomes and never automatically resend an uncertain message.
Drafts persist when chat moves; narrow layouts place chat below the current page.

Live / Interactive offers polls only for registered poll-capable channels. Native
provider poll instructions are not yet connected to the client bridge, so migrated
provider integrations do not advertise this capability. Pure domain/fixture handling
remains covered.
Extensions publish initial/periodic/final counts; the host aggregates results and
shows per-target failures. Closing waits for final results. The 60-second UI poll
uses two or more options; each provider declares its own limits. The Twitch guest
supports 2–5 choices, 15–1800 seconds and the service's text limits. There is no
`!vote` fallback. The same page shows normalized donations and direct/registered
interactions. User-created and extension-declared interactions use the common
validated scene action path; users may bind an extension interaction through the
control API. Chat commands retain normalized role checks and cooldowns. They invoke only
registered typed actions for allowed channels/roles; replay and concurrent cooldown
checks cannot bypass that policy. Reading external chat text does not execute it,
and no arbitrary shell, code or unrestricted MCP call is a chat action.

Session history retains 2,000 messages with bounded cursor reads and explicit
gaps. Polls, donations, interactions and channel discovery are session state.
Disabling cancels network work, removes live channels/panels and makes prior
viewer samples unavailable; historical records and public configuration remain.

## Saving settings

Workspace public config and capability policy auto-save in the local client catalog;
Apply remains a separate server operation. Connected editors follow the server workspace. First-contact and edit conflicts preserve
local drafts until **Use server workspace** or **Keep local edits** is selected. Server
Apply rejects every stale configuration revision, including layers, audio and outputs.
Background animation now persists as a client-wide preference. Server listener JSON and workspace configuration
survive restart; inputs, outputs and integrations require explicit activation. See [settings persistence and
restore](settings-persistence.md) for locations, precedence and tested restart behavior.

## Audience

Current audience is the arithmetic sum of distinct platform/channel streams,
without cross-platform deduplication. Duplicate connections must not duplicate a
stream contributor. Confirmed offline contributes zero. Missing/stale data are
unavailable, and partial totals are labelled. Freshness: 90 seconds; history:
1,000 session points. The peak is a simultaneous complete sampled total.

Fetch **unique viewers** separately whenever a provider supports them. Preserve
provider scope, original window and provisional status. Do not sum uniques across
platforms/periods or substitute chatters/concurrent counts. Twitch Get Streams
provides current `viewer_count`; this integration claims no stream-unique endpoint.
Session analytics are transient. [Project journals](server-access.md) retain
bounded shared chat and platform poll history across restarts.

## 3D scenes and viewports

Saved UI catalogs and legacy workspace applications gain a default orthographic
camera and primary viewport, preserving layer ids/order, CSS/crop/effects, active
format selection and scene audio. Standalone legacy model JSON can still be decoded
before that migration step. World space is right-handed, +Y up, camera toward -Z;
default units are legacy canvas pixels. Rotation is Euler XYZ in degrees, and
perspective FOV is in degrees. Canvas resolution and world dimensions are separate.

Current object types are video viewport planes, colored planes and cubes; model
import/material/lighting workflows are not implemented.

Live / Scenes has two view modes:

- **Scene editor** uses an independent, transient editor camera. The scene collection
  is on the right, and the selected object's inspector is below the view. Click an
  object or hierarchy row to select; drag a colored world axis to move, rotate or
  scale. `G` / `R` / `S` switch tools. Hold Shift during an axis drag for snapping
  (10 units / 15 degrees / 0.1 scale). Escape restores the drag's starting transform.
- **Camera preview** shows the current active broadcast camera without editor
  guides. The scene currently has one broadcast camera; select Camera in the
  hierarchy or Edit camera to change its position, rotation and lens.

Drag empty space or Alt + drag to orbit; Shift + drag pans, and the wheel zooms.
`F` / Frame focuses the selection; Front / Right / Top choose orthographic working
views. Navigating the editor never changes the broadcast camera or serialized scene.
Edits stay in the workspace draft until **Save scene** or **Update on air** publishes them.

**Undo** and **Redo** in the scene header share a history across the 2D canvas,
secondary viewport layers, and the 3D editor. They cover layer creation,
removal, stacking, CSS and effects, scene renames, camera and object inspector
edits, and transforms. Dragging an axis creates a single undo step on release.
With a viewport focused, use **Cmd/Ctrl+Z** and **Cmd/Ctrl+Shift+Z**, or
**Ctrl+Y** for redo. Text fields keep their own text undo. Each scene retains
its history when switching scenes within the open workspace. A conflicting
change can disable an undo or redo step.

The primary viewport's **Edit viewport content** opens its flat layer canvas and
CSS/crop/effect inspectors. These editors remain mounted while switching objects
or modes, preserving unapplied code drafts. New secondary viewports start empty.
Their inspector names the edited viewport, exposes its canvas dimensions, and uses
the same source names, layer ordering, CSS/crop and GPU effect controls as the
primary viewport. Object scale controls world dimensions; canvas dimensions control
content resolution.

**+ Chat** adds an independent chat object backed by a viewport with one chat layer.
Undo removes both the object and its source from the draft. Redo restores their
original IDs and settings. An edited source or a source used outside that object
blocks its removal through history.
Select it to edit its transform and chat settings in the scene inspector. Chat
settings belong to the source and affect all layers referencing it. **Show test
messages** toggles local preview examples (roles, long text, line breaks and Unicode)
in scene editor/camera previews. Samples bypass channel filters and respect the
message limit; they never enter saved workspace data, channel delivery or live
output. Hide them to return to the real messages.

Source cards start collapsed. Click their heading or use Enter/Space to expand
settings; collapsing keeps code drafts mounted and leaves status/removal accessible.

Shared native/web/headless rendering keeps viewport textures and the depth pass on
the GPU; only the final FFmpeg RGB readback remains. Reused viewports share decoded
inputs and never duplicate audio. Limits: 32 objects, 8 viewports, 32 layers per
viewport, and combined viewport pixels equivalent to two 3840×2160 canvases.
Workspace/revision checks prevent stale 3D overwrites. Workspace version stays 1
with versioned optional `spatial` data; older readers fail on unknown fields.

## MCP and application API

rmcp 3.8.0 implements Streamable HTTP, protocol 2026-07-28 and SDK-supported older
revisions. The dedicated listener binds only loopback. Generate a token with
`openssl rand -hex 32`, then configure the server:

```sh
export ACHEFLOW_MCP_TOKEN="$(openssl rand -hex 32)"
export ACHEFLOW_MCP_PORT=21296
cargo run -p acheflow --release --locked -- --server
```

Configured tokens must be 32+ characters. Without one MCP stays disabled. Configure
an MCP client with `http://127.0.0.1:21296/mcp` and an `Authorization: Bearer <token>`
header. Optional distinct `ACHEFLOW_MCP_READ_TOKEN` enables `/mcp/read`, which only
exposes reads. Origin/Host validation rejects untrusted browser requests. Public
hosting and stdio are outside this release.

- `acheflow_state`: scene, chat, polls, commands, extension status/panels and audience;
  optional bounded `after`/`limit` support cursor reads.
- `acheflow_command`: chat/poll/interaction, scene and generic extension/panel actions.

Commands require workspace id, expected revision, action and a request id shaped
`unix_milliseconds:unique_suffix`. Reuse the id/arguments for retries of one intent.
Ids are valid ten minutes; the host retains 1,024 results, reserves before effects,
rejects in-progress duplicates, changed payloads and expired results. After a server
restart, establish new intents rather than replaying external sends.

The native/web client uses `GET /api/control/state` and
`POST /api/control/commands`, with authenticated device sessions and per-action
[permissions](server-access.md). Read and command responses are filtered to the
device's view rights. MCP reuses those service handlers and exports no OAuth secrets, stream
keys, shell or raw GPU access.

## Verification

Tests execute Twitch WASM with provider-shaped fixtures, real sample panel actions,
bounded interaction/analytics and an actual MCP SDK client over loopback. Metal
compares default viewport pixels to legacy output and checks depth. RTMP coverage
runs a WASM-mapped chat command through a 3D object edit and real encoded output.
Live Twitch OAuth/EventSub/send checks additionally require a registered Client ID
and user account authorization; fixture tests do not prove that live check.
Native pointer tests additionally cover 3D picking, axis dragging outside the view,
Escape cancellation and camera-preview isolation. Run the relevant checks in the [development guide](development.md).

Official sources: [Twitch OAuth flows](https://dev.twitch.tv/docs/authentication/getting-tokens-oauth/),
[chat authorization](https://dev.twitch.tv/docs/chat/authenticating/),
[EventSub lifecycle](https://dev.twitch.tv/docs/eventsub/handling-websocket-events/),
[Get Streams](https://dev.twitch.tv/docs/api/reference/#get-streams),
[native polls](https://dev.twitch.tv/docs/api/polls),
[MCP transports](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports).
