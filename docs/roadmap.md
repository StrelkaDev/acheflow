# Direction and current boundaries

Acheflow is developing as a studio for content creators. Live production is the
foundation: sources, scenes, audio, outputs and integrations belong to one coherent
workspace. Development should make everyday creation and streaming workflows more
complete while preserving independent local/remote operation and extensibility.

This direction is broader than a transport relay. It is not a claim that a video
editor, recording/export workflow or a complete asset pipeline is already shipped.
New capabilities need focused requirements and verification before they appear as
supported features in user guides.

## Current foundation

- Unified desktop/server executable, owned local server lifecycle and explicit
  native client/server link routing.
- Token-authenticated native-resolution RTMP ingest, scene-scoped stereo mixing,
  GPU composition, 3D viewport editing and independent broadcast destinations.
- Shared native/browser UI, local workspace catalogs, scoped Studio edits and
  conflict-aware public control settings.
- Sandboxed Rust/WASM extensions, provider-owned local account setup, generic
  panels, typed event/instruction contracts and authenticated MCP libraries.

## Active completion areas

| Area | Work still needed |
| --- | --- |
| Provider execution | Keep shared chat collection on the server; migrate personal sending to device-local extension execution (SHARED-09–13) |
| Provider qualification | Verify configured user-owned applications through consent, renewal, receive/send and actual platform permissions; local OAuth alone does not prove executor behavior |
| Execution durability | Qualify native receipt recovery with live providers and device restarts |
| Browser execution | Qualify direct personal actions under browser OAuth/CORS/transport restrictions; shared chat is read from the server, without a browser collector |
| Interactive integrations | Complete provider poll instruction routing and additional bridge event types; unsupported operations must stay unavailable |
| Multi-server operation | Pair servers, synchronize membership, route team chat and interaction, then add dynamic voting and leader election |
| Project event history | Retain and reconcile chat, donations, interactions, and operational events across hosts |
| Installation and links | Coordinate shared-scheme handler/fallback rollout, Developer ID/notarization, signed HTTPS association and target-platform activation tests |
| Platform coverage | Validate Linux desktop packaging/registration and implement Windows native URI activation |
| Media qualification | Measure sustained A/V timing/drift, improve recovery and qualify encoder/device combinations under real workloads |
| UI qualification | Broaden accessibility, IME, focus, clipboard, DPI and hardware performance coverage |

### Priority: qualify platform text editing

- Verify AppKit with real IMEs, phone soft-keyboard behavior, and focus and
  clipboard behavior across browser engines and display scaling. Extend native
  text controls to the other desktop targets.

### Studio editing and preview

1. **Qualify codecs on more drivers and real destinations.** The
   [local codec probe](development.md#encoded-preview-codec-coverage) checks
   CBR and VBR. The [mixed-output probe](development.md#hevc-av1-and-vp9-while-broadcasting)
   covers simultaneous broadcast and encoded preview with HEVC, AV1 and VP9
   on Apple Silicon and FFmpeg loopback sinks. Repeat with other GPU drivers
   and streaming services that accept those codecs during operator qualification.
2. **Extend 30/60 FPS qualification to production scenes.** The
   [mixed RTMP/SRT probe](development.md#mixed-output-preview-load-at-30-and-60-fps)
   covers both orientations, raw and encoded previews, and an independent
   output restart at 720p. Extend to higher resolutions and scenes with
   effects during operator qualification, and measure browser-visible freshness
   and sustained A/V timing.
3. **Qualify the Studio inspector.** Verify editing the draft beside the
   program, output controls and mixer with keyboard and physical phone workflows.
4. **Profile neural effects once a runtime exists.** Measure model inference
   and missed frames for effects that dispatch to a neural accelerator.
   Qualify the GPU pass timings already in Studio on additional adapters.

## Shared server workspace

Single-server baseline in [ADR-003](decisions/003-trusted-server-workspace.md), refined by
[ADR-004](decisions/004-extension-client-server-ownership.md). One server owns one
active workspace; connected clients share state with independently granted rights.
No cloud account is required. The [distributed workspace migration](#distributed-workspace-migration)
retains this deployment and separates project ownership from host selection.

### Agreed extension model

- Extensions can provide client functionality, server functionality, or both.
  Packages are installed on the host that executes each part; the manifest/SDK
  declares the available parts and their capabilities.
- The server part has its own platform authorization and is the only collector
  for shared chat. Clients read the server feed within their Acheflow grants.
- Each device authorizes its client part separately. Personal sending, and later
  moderation, run directly against the platform using that device's account.
  Linking devices to one Acheflow user does not synchronize platform credentials.
- Settings use **Client / Server** tabs. Server installation, configuration,
  authorization and execution are enforced by server-side permissions; viewing
  settings never exposes credentials. Client settings affect only that device.
- Personal credentials stay on their device. Each host uses one credential
  container per workspace, with isolated extension/application/account slots.
  Server credentials belong to the server's separate host-owned vault.
- Acheflow grants and platform rights both constrain supported client actions.
  The app can enforce its own flow, but cannot prevent use of a locally held
  platform token outside Acheflow. Never silently switch to a server account.

### Current implementation and migration order

Keep shared workspace persistence/synchronization, user/device sessions, role
checks, the server WASM collector and its lifecycle/receipt safeguards. Local
vaults already group extension slots. These are foundations, not proof that the
new ownership model is complete.

Repository packages declare independent client/server parts. Authorized ZIP
installation, server-only common-feed collection, direct device sends, independent
server authorization and Client / Server settings are implemented. Old personal
upload/send APIs are retired (410); owner-scoped metadata and explicit cleanup
remain for safe reauthorization. Vaults use stable server identity and cached,
locked workspace containers. Browser client packages remain bundled; native
client package activation requires restart.

The execution order below is authoritative; task numbers identify scope, not
sequence. **SHARED-07 implementation and automated acceptance are complete. SHARED-08 is
still the final qualification gate.** Code for SHARED-10–13 is implemented; the
physical-phone, live-provider and signed-build Keychain checks below remain explicit
release checks and must not be mistaken for completed end-to-end qualification.

| Order | Task | Completion required before moving on |
| --- | --- | --- |
| 1 | [SHARED-09](#shared-09-declare-client-and-server-extension-parts--complete) | Define extension parts and compatibility before changing loaders/installers |
| 2 | [SHARED-07](#shared-07-install-extension-packages-through-authorized-clients) | Install the declared parts on the selected host with package validation and permission checks |
| 3 | [SHARED-10](#shared-10-collect-shared-chat-only-on-the-server) | Keep the server as the sole shared-chat collector and preserve client reads |
| 4 | [SHARED-11](#shared-11-execute-personal-actions-on-the-originating-device) | Move personal sending to the device; provide explicit reauthorization before retiring server personal execution |
| 5 | [SHARED-12](#shared-12-finish-vault-ownership-and-keychain-access-behavior) | Finish host-owned workspace containers and reduce repeated Keychain access |
| 6 | [SHARED-13](#shared-13-show-host-specific-settings-and-authorization) | Expose Client / Server settings, independent authorization and permission enforcement |
| 7 | [SHARED-08](#shared-08-qualify-the-shared-studio-workflow) | Qualify the complete desktop/phone workflow and package lifecycle after all preceding tasks |

Each task remains open until its own acceptance checks pass. A later task's design
or partial implementation does not complete SHARED-07 installation or SHARED-08
end-to-end qualification.

Server-account delegation for moderation remains separate work.
Media and unrelated studio tasks remain
in scope of the existing backlog; continuous client chat collection is superseded.

### SHARED-01: Consolidate workspace credential storage

Dependencies: none. Owner: `acheflow-client` vault and local authorization guide.

- [x] Group extension/application slots in a macOS server/workspace record;
  removing one account preserves its neighbors. The local and server namespaces
  are currently separate and device access sessions use another record. Full
  target ownership and repeated-access qualification remain SHARED-12.
- [x] Migrate old records only after the replacement is saved. Failed reads,
  writes or cleanup must retain recoverable data and never fall back to plaintext.
- [x] Serialize concurrent updates, including separate native processes; test
  isolation, failure recovery, bounds and a real isolated Keychain roundtrip.

### SHARED-02: Authenticate and authorize connected devices

Depends on ADR-003. Owner: server access middleware, shared API and client access UI.

- [x] Bootstrap the local administrator; issue expiring, one-use invitations with
  bounded attempts, revocable device sessions and no implicit proxy/loopback trust.
- [x] Enforce separate view/chat/scene/media/extension/install/admin capabilities
  on every existing HTTP, preview, control and MCP entry point. Reject privilege
  escalation and redact sensitive fields before returning viewer state.
- [x] Test direct unauthorized calls, two distinct clients, invitation replay,
  session revocation, cross-origin requests and HTTPS-proxy operation.

### SHARED-03: Persist the server workspace

Depends on SHARED-02. Owner: server storage/live API, workspace models and local import.

- [x] Store and retrieve the active configuration with stable identity and revision;
  restore after restart without automatically starting outputs or provider writes.
- [x] Explicitly import local workspaces without deleting the source catalog or
  transferring local accounts. Client connection alone cannot switch workspaces.
- [x] Test interrupted saves, restart, validation failures and permission-filtered
  snapshots. Cover every stale configuration write, including LOGIC-02.

### SHARED-04: Synchronize all connected editors

Depends on SHARED-03. Owner: workspace, live/control clients and authenticated workspace polling API.

- [x] Desktop and browser attach to the same active workspace and receive ordered
  updates, including media, scenes and extension settings. View selection stays local.
- [x] Preserve unsent drafts; resolve stale writes explicitly. Discard responses
  from old sessions/workspaces and recover from server restart (including LOGIC-03).
- [x] Verify two editors, read-only views, concurrent edits, disconnect/reconnect
  and clean cancellation, with meaningful conflict controls in native/browser UI.

### SHARED-05: Execute integrations once on the trusted server

Depends on SHARED-02 and SHARED-03. Owner: generic executor host and extension contract.

- [x] Host provider WASM with bounded transport and isolated secrets on the server;
  preserve provider-owned auth/URLs/protocol logic and separate local device features.
- [x] Fence executor ownership per binding and collection per provider/channel;
  opening another client or authorizing a personal action account cannot create a
  second chat subscriber. Disable, replacement and workspace switch retire old tasks.
- [x] Verify receive/send with two real WASM providers, renewal, late events,
  reconnect and uncertain delivery receipts without repeating external writes.

### SHARED-06: Server authorization and personal identity — migrated

Depends on SHARED-01, SHARED-02 and SHARED-05. Owner: workspace vault, auth UI and guests.

User/device identities, own-device linking and isolated vault slots are retained.
Former server-hosted personal accounts and account copying are replaced by
independent device/server authorization, direct device actions and an explicit
legacy-copy cleanup path.

- [x] Separate server-local users from devices; linking is explicit and does not
  infer identity from names or workspace membership.
- [x] Replace the former server-hosted personal-account plan with SHARED-09–13.
  Do not expand per-user server credential uploads, personal execution or delegation.
- [x] Authorize the server part independently through extension-owned flows;
  it may use a different platform account from every client. Preserve an existing
  working server binding until an explicit successful replacement/disconnection.
- [x] Keep device-local platform authorization independent on every device;
  linked user identity never implies credential copying or shared platform rights.
- [x] Migrate existing server-held personal bindings through an explicit safe
  disconnect/reauthorization flow. Never download secrets or delete the only
  recoverable copy before the user chooses and completes the transition.

### SHARED-07: Install extension packages through authorized clients

Depends on SHARED-02, SHARED-05 and SHARED-09. Execution order: second, before
SHARED-10–13. Owner: package installer and generic settings UI.

- [x] Separate upload/install/configure/execute grants. Bound archive expansion,
  reject traversal/symlinks and validate manifests, WASM and contract versions.
- [x] Install only the declared client/server parts on their selected host under
  SHARED-09; connecting a client must not implicitly install or execute packages.
- [x] Persist accepted packages and expose generic settings without granting new
  capabilities implicitly. Failed upgrades preserve the previous usable installation.
- [x] Test malicious archives, incompatible packages, unauthorized installation,
  replacement cancellation and two independent provider packages.

### SHARED-08: Qualify the shared studio workflow

Depends on SHARED-04, SHARED-06, SHARED-07 and SHARED-09–13. This is the final
qualification gate in the migration order, not a completed foundation task.

- [x] Open the deployed UI on a physical phone through trusted HTTPS; verify the
  native keyboard and commit/dismiss the input editor on blur or an outside tap.
- [x] Authorize a real Twitch server account and verify that an operator-sent
  platform message appears once on both desktop and physical phone in shared chat.
- [x] Send a message from the desktop personal account and confirm that it appears
  exactly once on the platform. Physical-phone personal sending remains to verify.
- [ ] Verify desktop plus phone through trusted HTTPS: viewer, chat moderator,
  scene operator and administrator roles, including denied direct API calls.
- [ ] Verify two devices linked to one Acheflow user with different local platform
  accounts: shared receive from the server, direct sends with correct attribution,
  denied Acheflow/platform rights, and no account or credential synchronization.
  Personal authorization must not create another collector or widen server access.
- [ ] Verify personal deletion and five-minute timeouts on live Twitch and YouTube
  channels with authorized and unauthorized accounts, including browser CORS.
- [x] Verify restart, session revocation, workspace switch and one provider
  connection per binding; document backup/restore and operator trust.
- [x] Run the affected development checks and real-WASM lifecycle tests; update
  current guides to describe only implemented behavior.

Automated qualification includes real WASM receive/send isolation, archive attacks,
permission denial/revocation, two independent collectors, native/browser builds,
and actual loopback FFmpeg/libx264 and VideoToolbox RTMP video/audio delivery.
The production-server HTTPS integration also covers trusted test certificates,
cookie pairing, distinct device grants, revocation and collector restart recovery.
Physical-phone HTTPS loading, keyboard dismissal and real Twitch shared receive
have been verified separately, including server OAuth consent and account storage.
These checks do not prove a public broadcast, the complete physical-device role
matrix, physical-phone personal sending or live token renewal. Other providers still need
live authorization/receive checks. Complete the remaining checks with the operator's
own accounts before calling SHARED-08 finished. Do not publish test chat or go live
automatically.

### SHARED-09: Declare client and server extension parts — complete

Owner: extension API/SDK, manifests, loaders and contract. Dependencies: SHARED-05.

- [x] Define part-specific entry points, settings, auth, storage, capabilities and
  supported actions. Support client-only, server-only and dual-part packages
  without provider-specific host branches; select a part explicitly at load time.
- [x] Specify compatibility/versioning for existing single-side manifests and the
  trusted provider loader. Migrate repository guests and build their WASM before
  host checks; reject unsupported combinations with actionable errors.
- [x] Test discovery/loading with two real WASM providers and prevent a part from
  obtaining the other host's credentials or capabilities.

Verification: workspace and guest tests, native/browser Clippy, web bundling and
macOS artifact-copy tests pass with real provider WASM. Package installation,
server-only collection and the settings/account migration remain separate tasks.

### SHARED-10: Collect shared chat only on the server

Owner: server provider reactor, client execution lifecycle and live feed.
Dependencies: SHARED-09 and SHARED-07.

- [x] Retain one server collector per enabled binding/provider/channel; remove
  client chat subscriptions, normalized-chat publication and automatic collector
  startup. Retain client execution for actual device integrations/actions.
- [x] Read the authenticated common feed on desktop/browser/phone. Missing server
  authorization is a visible disconnected state, never a local collection fallback.
- [x] Verify two clients and two real providers: no duplicate subscriptions,
  reconnect, disable, replacement, server restart and workspace cancellation.

### SHARED-11: Execute personal actions on the originating device

Owner: client runtime, chat composer, provider guests and action permissions.
Dependencies: SHARED-09 and SHARED-10.

- [x] Resolve a shared channel to a provider target through the extension/domain
  contract, validate current Acheflow grants, then send directly with this device's
  validated local account. Reuse read-only preparation and bounded action execution
  where applicable; opening a sender must never start collection.
- [x] Preserve sender attribution, cancellation, account/workspace fencing and
  uncertain-delivery receipts; never blindly resend or fall back to a server account.
- [x] Replace the personal composer endpoints and retire server personal-account
  storage/execution APIs after the explicit SHARED-06 migration. Keep server
  service-account actions separate from the personal sending path.
- [ ] Qualify live native/browser provider accounts and browser CORS support on the intended devices.
  The action-only WASM paths for all three bundled providers and failure handling
  are tested; external OAuth consent/renewal and physical browser permissions are
  not inferred from synthetic protocol responses.
  Report unsupported device actions explicitly; do not work around restrictions by
  uploading personal tokens to the server. Keep moderation capability-gated.

### SHARED-12: Finish vault ownership and Keychain access behavior

Owner: local/server vaults and device-session persistence. Dependencies: SHARED-11.

- [x] Use one workspace credential container on each executing host with separate
  extension/application/account slots. A server is its own trust boundary even when
  client and server run on one Mac. Never merge host access merely to reduce prompts.
- [x] Specify the device-to-server session's separate server-scoped lifetime;
  document that it is not a provider credential or a per-extension record.
- [x] Avoid repeatedly reopening the same container per extension. Reuse an unlocked
  session safely while preserving cross-process locking, refresh, revocation and
  isolated writes. Record count and OS permission prompt count are separate criteria.
- [x] Retain client authorization panels across scope changes, reuse bound storage,
  persist retirement of per-extension legacy records and skip unchanged vault writes.
- [x] Label host containers with the workspace name, a shared stable identity suffix
  and Client/Server role; keep full storage IDs independent of display names.
- [ ] Migrate old namespaces without losing tokens or neighboring slots. Verify
  locked/denied Keychain, two providers, restart, concurrent client/server processes
  and actual prompt behavior using the intended signed build; do not promise one
  lifetime prompt or assume a particular cause without real-system evidence.

### SHARED-13: Show host-specific settings and authorization

Owner: extension cards, account UI and server permission checks.
Dependencies: SHARED-09, SHARED-11 and SHARED-12.

- [x] Restore **Client / Server** tabs based on installed/available extension parts.
  Remove **Studio chat / My messages** and the extra **Shared server account** copy
  panel after migration; show each part's own account, settings, state and errors.
- [x] Client authorization belongs to this device; server authorization belongs to
  the server and can select a different account. Opening settings never copies tokens.
- [x] Apply view/configure/install/execute grants to server UI and every underlying
  endpoint; deny direct unauthorized calls and redact secrets from readable settings.
- [x] Verify mouse/keyboard tabs and preserve public drafts when switching scopes;
  show collection and device-local sending separately. Browser visual checks and
  native layout/IME bridge regressions pass.
- [x] Verify physical-phone keyboard entry and dismissal through trusted HTTPS.
- [ ] Finish physical-phone pairing/role and real-account checks in SHARED-08;
  viewport emulation is not physical-device evidence.
- [x] Implement explicit hosted/direct browser callback selection, hosted-route
  disclosure and in-memory return to the original HTTPS studio window. Preserve
  separate native app links and provider-owned OAuth state/account validation.
- [x] Use a shared callback endpoint and versioned transport envelope for native
  and browser clients; keep workspace/instance ownership in the waiting client.
  Support non-OAuth carrier fields without adding provider branches to the host.
- [x] Add separate client/server Callback proxy URL preferences for custom HTTPS
  hosting. Keep client values device-local; permission-check, revision-check and
  persist server changes without moving credentials.
- [x] Publish the matching browser callback pages with no-store, no-referrer and
  isolated scripts, alongside the current hosted web client.
- [x] Qualify browser return through the hosted proxy on a physical phone, including
  provider token validation and replacement of Connect by Disconnect.
- [x] Publish the unified native/browser callback router alongside the matching
  hosted web client.
- [x] Use `/callback/` as the shared public endpoint, support contextual
  `/callback/*` paths and remove the old public OAuth-specific route. Verify a
  real desktop sign-in returns to the installed client and shows Disconnect.
- [ ] Qualify the unified native/browser envelope and custom-host configuration;
  verify direct return, cancellation and disconnected windows on
  physical devices. Complete phone personal sending after connection recovery.
- [ ] Provision a shared Acheflow provider application before offering sign-in
  without a user-supplied Client ID. Keep custom applications available; do not
  invent or silently substitute application credentials.
- [ ] Evolve the hosted web client into an entry point for selecting remote
  servers. Proxying server traffic or traversing NAT is a separate future feature.

## Multi-server operation

The current coordinator can run alone or alongside a studio. Membership roles,
voting membership and leadership are independent. The NET and deployment
checklists below describe the existing protocol. In those checklists,
“workspace” can still refer to the active project stored by a server.

### Distributed workspace migration

**Target workflow.** Join a production server to an existing workspace once.
Select a project, assign rendering to that server and use chat collected on a
different server directly in a scene. A reward can trigger a locally approved
desktop action and a scene effect on separate machines. Moderators can work
through the public server while the production machine stays behind NAT.
No second workspace, matching extension installation or manual project copy
is required. A single machine can still host the entire workflow offline.

| Scope | Owns |
| --- | --- |
| Network | Server identities, discovery, membership transport and anchors. Joining the network alone grants no project access. |
| Workspace | Members, participating servers, grants, shared services, advertised extension instances and a catalog of projects. |
| Project | Versioned scenes, logical sources, audio, output definitions, interaction rules and bindings to specific instances. |
| Server or device | Installed packages, private configuration, credentials, hardware, local consent and running tasks. |
| Client session | Connection endpoint, selected workspace and project, view and inspected server. |

Live, Moderation and Relay become independent client views. A job has an
explicit target and lifetime. Changing views, connecting through another
server or closing an operator panel never starts, stops or moves a job.
A device-bound action requires its executor to remain online. A directory-only
coordinator remains free of extension and media work.

#### Implementation audit

| Reuse | Boundary to change |
| --- | --- |
| [Workspace model](../crates/acheflow-media-api/src/workspace.rs) and [project copies](server-access.md) | One record mixes project data, server URL, grants and extension settings. Copy and apply is a manual transfer with local bindings. |
| Membership, anchors, workspace voters and OpenRaft assignments described below | Directory authority and execution placement are separate. Replicated assignments do not provide a replicated project catalog or full event history. |
| [Project events](../crates/acheflow-server/src/access/project_events.rs), subscriptions, journals and anchor delivery | Typed feeds and live provider subscriptions cover specific domains. Taking over a disconnected publisher’s history still requires journal ownership. |
| [Workspace commands](../crates/acheflow-media-api/src/remote_chat.rs), [executor registry](../crates/acheflow-control/src/client_execution.rs) and [client runtime](../crates/acheflow-client/src/runtime.rs) | Chat and interaction targets already span servers and clients. Provider-bound interaction IDs do not describe arbitrary instance inputs, outputs or local OS permissions. |
| [Dashboard](../crates/acheflow-ui/src/dashboard.rs), [Live](../crates/acheflow-server/src/live/commands.rs) and [Relay](../crates/acheflow-server/src/relay.rs) | Moderation can already be selected independently. Active media influences view selection and the server rejects concurrent Live and Relay starts. |
| [Telemetry polling](../crates/acheflow-ui/src/live_client/telemetry.rs) and [server filtering](../crates/acheflow-server/src/live.rs) | Overview follows the workspace endpoint. Load requires MediaManage. The graph needs an explicit host identity and per-host authorization. |

#### Delivery order and acceptance

Replace each old format when its replacement is ready. Coordinate protocol
changes across clients and servers. Ship the first
cross-host interaction through DIST-01 to DIST-05 before generalizing media
placement. Each step includes regression coverage for single-server operation.

- [x] **DIST-01 — Separate identities and migrate storage.** The server stores
  one active project in v2, with separate host, workspace and project data.
  Clients select the endpoint locally. Project edits, journals, execution rules
  and assignments use both IDs. Device access, voting and team chat stay with
  the workspace. Older server files are rejected without overwriting them.
  See [storage and import](settings-persistence.md) and [access](server-access.md).
- [x] **DIST-02 — Open one project through any authorized member.** The
  versioned catalog uses workspace quorum reads and revision-checked writes.
  Members forward device permissions through the authenticated anchor transport.
  Editors can open and save shared layouts, resolve local inputs and run a
  preview pinned to a project revision. Workers retain the selected layout and
  bound inputs for the run. Reconnect, leader replacement, competing saves and
  project switching are covered. Copy/apply remains an explicit import.
  See [shared editing and preview](server-access.md#edit-a-shared-project).
- [x] **DIST-03 — Discover extension instances.** The
  [v2 contract](extension-contract.md#discover-live-server-instances) describes
  versioned events, actions, state, sources and panels. Authenticated workspace
  discovery returns live server instances with stable host and instance IDs,
  generations, expiring leases and grant-filtered operations. Tests cover two
  distinct WASM providers on different hosts, duplicate installations, disable,
  package replacement, expiry and revocation.
- [x] **DIST-04 — Route events and commands.** [Live subscriptions and
  rule actions](extension-contract.md#route-live-events-and-commands) use
  authenticated anchors and generation-bound, versioned project streams.
  Bounded journals expose ordered replay, expiry, duplicate suppression and
  explicit gaps. The workspace leader evaluates pull-driven rules. Stable
  delivery IDs and replicated receipts survive handoff. Tests cover two WASM
  providers, duplicate delivery, loops, stale instances, cross-project denial,
  revocation, partitions and leader transfer. History takeover remains with
  the journal ownership work below.
- [x] **DIST-05 — Prove desktop interaction end to end.** A remote
  [chat reward](extension-contract.md#bind-a-reward-to-a-device-and-a-scene)
  drives a locally approved WASM cue and an independent scene rotation.
  Studio shows separate receipts. The desktop and headless adapters share
  a typed pulse with fixed arguments. Device consent ends on withdrawal or
  session replacement. Tests cover duplicate delivery, expiry, a lost
  acknowledgment, a stale device and independent scene success.
- [x] **DIST-06 — Assign independent jobs and media routes.** Give collection,
  rule evaluation, rendering, publishing and relay separate start, stop,
  health and ownership records. Preserve exclusive collectors and fence old
  owners before reassignment. Replace blanket Live/Relay exclusions with
  resource checks for ports, devices and encoder capacity. Keep media on
  dedicated authorized transports, with stream references on the event bus.
  Verify simultaneous Live and Relay on compatible hardware, a precise conflict
  on a busy resource, remote chat in a local scene and authorized preview
  through an outbound path without exposing a local administration port.
- [x] **DIST-07 — Separate navigation from control.** Show workspace, project,
  connected server and task hosts separately. Select extensions and actions by
  instance. Make view selection local to each client. Label Overview load with
  the connected host and show per-host metrics under Network → Servers only
  with that host's management permission. Clear samples on switch or revocation.
  Verify desktop and browser clients in different views, including a moderator
  without metrics access. Switching views must leave job IDs and uptime intact.
- [x] **DIST-08 — Qualify rollout.** Reject incompatible peers explicitly.
  Rehearse a clean installation and recovery on a standalone host and a network with
  a public integration server, local production server, desktop executor and
  optional relay. Disconnect the coordinator and confirm existing local media
  continues while changes requiring unavailable authority fail safely. Rejoin
  without duplicate effects. Include NET-12, remote moderation and the quorum
  checks below. See [setup and recovery](server-access.md#install-and-recover-a-studio-network).
  Qualification uses isolated processes and loopback on one Mac. The
  integration host represents the public role locally. Physical-device and
  public-network testing remain outside this run.

### Extension registration across Acheflow

- [x] **SRC-01 — Let extensions register new types at every extension point after DIST-08.**
  Inventory all extensible areas, including sources, settings, channels,
  capabilities, events, commands and actions. For each area, define how an
  extension declares its own entries through its v2 client or server manifest
  and supplies behavior through the domain API. Use stable namespaced IDs and
  versioned descriptors for built-in and extension entries. Resolve them
  consistently in Studio, server routing, validation, storage and project transfer.
  Keep permissions and contract validation under host control. Reject conflicting
  registrations. Activate entries only for enabled instances in their workspace
  and withdraw them on disable or unload without losing saved configuration.

  Allow extensions to register their own user-facing sections or modes and
  namespaced permissions, granted and enforced by the host without conferring
  host-level privileges. Verify that streaming Studio and channel/content
  management can run their respective tasks concurrently, and that switching
  views leaves both sets of tasks running.

  Give each extension its own semantic release version in the package manifest.
  Use the extension package as the single source of truth for builds, discovery,
  client and server inventories, and Studio. Keep this version independent of
  the Acheflow release, `api_version`, `parts_version` and descriptor schemas.
  Show legacy packages with no declared version as unversioned. Verify that
  upgrading one extension leaves all other versions unchanged and that releasing
  Acheflow alone never changes an extension's version.

  Start with sources. Replace
  parallel variants in `SourceKind`, `SharedSourceKind` and `ProjectSourceType`
  with descriptor lookups. Describe
  display names, audio and video capabilities, validated settings, portable
  fields and local bindings once. Use those descriptors in Studio, the mixer and
  project export, import and binding checks. Keep rendering and capture in the
  source implementations and reuse the v2 manifest for extension sources.
  Verify that existing workspaces and shared projects round-trip without
  exporting secrets or device bindings. Preserve unavailable source data and
  show its status. For each extension point, verify that two independent WASM
  extensions can add entries without changing host enums, UI branches or
  transfer mappings. Test disabling and re-enabling one while the other stays
  active and check isolation across workspaces.

### Network roles and workspace selection

- [ ] **NET-01** Diagnose the reported native crash when returning from an empty draft
  to a populated project on a connected server. The dashboard regression test
  covers the round trip, but the original failure has not been reproduced.
- [x] **NET-02** Run a coordinator and anchor without media or extension jobs.
- [x] **NET-03** Retain existing server configuration and network compatibility.
- [x] **NET-04** Discover network projects using verified device access.
- [x] **NET-05** Open a network project without replacing a local draft,
  publishing changes or stopping a broadcast.
- [x] **NET-06** Group local and network projects in the workspace picker.
- [x] **NET-07** Show server connectivity and topology under Network → Overview.
- [x] **NET-08** Manage server membership and anchors in server cards.
- [x] **NET-09** Separate device authorization from participant permissions.
- [x] **NET-10** Group project copies and conflicts under Synchronization.
- [x] **NET-11** Support explicit browser approval for device pairing and
  retain manual single-use codes.
- [x] **NET-12** Verify desktop and browser flows, localization, existing
  profiles, revocation and coordinator outages.
- [x] **NET-13** Allow authorized clients to moderate the selected network
  project independently of the coordinator's compute policy. Enforce device
  and channel permissions on each request and isolate concurrent projects.

### First deployment

- [x] **Coordinator-side pairing.** Add a Servers panel alongside Devices with
  role selection, one-use invitations and revocation. The coordinator accepts a
  server invitation through the join API and issues a dedicated credential.
  Verify that a revoked server loses roster access and that device invitations
  cannot be used to join as servers.
- [x] **Join from the participating server.** Let a server owner accept an
  invitation with the local server identity and persist the coordinator
  credential privately. Recover a successful join when its HTTP reply is lost.
- [x] **Synchronize the roster.** Persist versioned membership and refresh
  additions, role changes and removals from the coordinator. Track reachability
  separately and retain the saved list during a temporary outage. Verify that
  the member catches up after reconnection and discards its roster on revocation.
- [x] **Submit membership changes from a connected server.** Use explicit
  coordinator authorization when an administrator manages membership from a
  participating server. Scope peer credentials to server synchronization and
  execution assignments.
- [x] **Track saved projects across servers.** Synchronize the coordinator's
  project identity, name and revision independently of roster revisions. Show
  the name and revision of both the local and coordinator projects.
- [x] **Transfer saved project layouts.** Review the coordinator layout and
  use revision checks to save a copy by stable project ID. Keep a previous
  copy for rollback. Apply explicitly when local bindings are available and
  the server is idle. Leave keys, outputs, credentials and device bindings on
  their originating hosts.
- [x] **Bind shared sources to local inputs.** Pick compatible sources when
  applying a saved layout. Preserve shared scene references and local settings,
  even when source IDs differ. Reject reused or mismatched bindings.
- [x] **Synchronize shared executor rules.** Publish account/channel rules on
  the coordinator and review them in saved project copies. Apply them as an
  upper bound on the capabilities of registered executors, retaining local
  authorization. Keep revisions and active project selection explicit.
- [x] **Assign platform chat collection.** Allow one active collector for each
  provider/channel pair. A server with the matching enabled extension and local
  authorization requests an assignment from the coordinator. Renew by generation,
  stop when the assignment ends and wait out prior remote assignments on a
  coordinator restart. Independent channels and installed extensions can run in
  parallel.
- [x] **Distribute collected platform chat.** Deliver normalized messages and
  single-message deletions from the assigned collector to authorized servers
  following the same saved project. Reject publications from expired
  generations. Verify one entry per provider/channel/message after handoff,
  reply loss and reconnect.
- [x] **Extend shared chat retention and moderation events.** Keep replay and
  duplicate detection across coordinator restarts. Synchronize channel-wide
  clears at their feed positions and preserve messages received after the clear.
- [x] **Journal donations and interaction outcomes.** Persist typed events by
  project on the coordinator and accept reports from joined servers. Record the
  source, occurrence time, server and journal position. Keep recent event
  identities across restarts and retry a lost reply using the same identity.
  Expose the journal in Moderation with type filters, pagination and interactive
  view permissions. Verify duplicate donations, completed interactions and
  project isolation without replaying effects when the journal is read.
- [x] **Share one transport for peer event reports.** Send platform chat,
  donations and interaction outcomes with the same versioned envelope. Include
  project identity, event identity, topic, source time and payload. Authenticate
  the sending server at intake. Known topics go to their validated handlers,
  which keep their existing permissions, deduplication identities and cursors.
  Return an unsupported count for unknown topics and keep command execution
  behind its own authorization.
- [x] **Advertise supported peer messages.** Announce each node's supported
  envelope versions and accepted topics through authenticated discovery. Return
  fresh announcements alongside the roster, display them in Servers, and expire
  or withdraw them independently of roster revisions.
- [x] **Record platform poll updates.** Add per-channel state and vote changes
  to the project journal and show them in Moderation. Suppress repeated
  snapshots and ignore late updates after a poll target has finished.
- [x] **Show shared platform chat history.** Read the coordinator’s chat journal
  from Moderation, preserving deletion and clear entries and hiding removed
  messages on every page. Require chat read permission.
- [x] **Record interaction requests and results.** Keep separate journal
  entries tied to the same event identity and deduplicate each stage.
- [x] **Persist outgoing project observations.** Restore pending observations
  and their delivery IDs after restart. Resume when their workspace is active
  and retry incomplete receipts without duplicating history.
- [x] **Journal client execution reports.** Accept results from the registered
  executor for its active workspace, generation and claimed instruction.
  Store the action and outcome before acknowledging the receipt.
- [x] **Record Live format lifecycle events.** Keep starts and stops in the
  originating workspace and correlate them per format run, including preview.
- [x] **Record Relay route lifecycle events.** Correlate route starts and stops,
  even if the server switches workspaces while a route is running.
- [x] **Preserve source-specific donation corrections.** Keep revisions per
  provider, channel and donation ID without replaying donation actions.
- [x] **Add peer subscriptions.** Let authorized recipients request a project
  and topic set through one endpoint and resume with the returned cursor.
  Keep the chat and project journal positions inside that cursor. Return
  normalized envelopes and report retention gaps and unsupported topics.
  Move the live chat replica to this route and preserve legacy chat reads.
- [x] **Select the chat sender.** Choose the device account or a registered
  executor on the serving server. Allow distinct sending accounts with one chat
  collector per channel. Fence queued commands by connection and generation.
- [x] **Route chat sends to executors on other servers.** Discover eligible
  accounts and deliver through the coordinator to the selected server and
  generation. Return delivery receipts to the origin and retain uncertainty
  when the coordinator cannot confirm the result.
- [x] **Persist remote chat commands and results.** Save origin history,
  coordinator handoffs and observed receipts. Recover completed outcomes and
  retain uncertainty after a restart without replaying handed-off sends.
- [x] **Propagate changes to shared rules.** Apply authoritative rule changes
  for the same project through discovery. Retain the last applied rules during
  an outage and preserve them when applying an older layout.
- [x] **Add internal team chat.** Deliver messages between authorized users
  across servers, keep history and use stable message IDs. Verify that retries,
  reconnects and restarts preserve history without duplicating messages.
- [x] **Verify remote Moderation on a live setup.** The dashboard can select a
  paired Live or Relay endpoint in the active workspace for analytics,
  interaction status and previews. Verify with a running Live stream, with
  and without a Relay node, and confirm the stream continues when Moderation
  disconnects.
- [x] **Verify interaction revocation and client reconnect on an isolated live setup.**
  Run two servers and a native WASM client through the anchor transport.
  Revoke the grant during a provider connection, then interrupt a separate
  command before its receipt. Both outcomes become unknown. Retrying after
  reconnecting yields no claim, and the next distinct command completes.
  Repeat across macOS and Linux through a separate Linux anchor. Verify traffic
  in both directions and recovery after restarting the anchor at the same address.

### Workspace leadership and dynamic voters

- [x] **Discover active workspace groups.** Keep one network directory, notify
  it when a server switches workspace, and keep project deliveries and chat
  commands within the advertised workspace. Reject a foreign command even if
  it arrives at a valid executor.
- [x] **Configure voters per workspace.** Save and distribute a versioned voter
  list independently of live server announcements. Show the configured
  majority and the voters currently active in that workspace.
- [x] **Declare anchor servers in the network roster.** Allow administrators
  to mark any number of servers with a stable address. Advertise the marks
  independently of server roles and workspace voters.
- [x] **Relay diagnostic probes through anchors.** Authenticate servers with
  short-lived credentials scoped to an active workspace. Send encrypted
  probes using outbound requests only. Verify fallback to another anchor,
  recipient acknowledgment and rejection after a workspace switch.
- [x] **Deliver team chat through anchors.** Persist outgoing messages and
  their recipient lists locally. Verify delivery through an available anchor,
  acknowledgment after a durable write, and retry after both endpoints restart.
  Keep the earlier coordinator journal available for its active workspace.
- [x] **Prefer anchors for delivery and workspace candidacy.** Fall back to the
  network coordinator's encrypted queue when configured anchors are
  unavailable. Rank active anchor voters first within each workspace while
  keeping the configured majority fixed.
- [x] **Replicate the network directory to anchors.** Persist versioned
  membership, anchor addresses, credential verifiers and workspace voter lists.
  Keep the replica read-only. Verify revocation propagation, stale snapshot
  rejection and recovery after restart.
- [x] **Separate network and coordinator identity.** Preserve existing network
  IDs and use them in transport credentials and durable team chat queues.
  Reject an unexpected network ID or coordinator in a directory refresh.
- [x] **Pin the directory authority key.** Authenticate directory snapshots
  with a durable signing key and retain trust across coordinator restarts.
- [x] **Transfer network authority to a prepared anchor.** Verify the current
  replica and its reachable address before fencing the old coordinator. Issue
  a signed delegation and reconnect members using their existing credentials.
- [x] **Configure network directory voters.** Persist a dedicated voter list
  and revision, publish them in signed discovery and retain the configuration
  during planned transfers. Voters can be in different workspaces.
- [ ] **Recover network authority after an unplanned outage.** Require a
  majority of configured directory voters for takeover. Prefer eligible
  anchors and verify recovery if the issuer fails before delegating.
- [x] **Deliver project observations through anchors.** Send donations,
  interaction outcomes and poll updates to participating servers in the same
  active workspace. Retry until recipients confirm a journal write, deduplicate
  after restart and keep earlier coordinator history readable.
- [x] **Apply the workspace assignment to remote chat dispatch.** Read the
  committed `chat.send` assignment before advertising remote senders, admitting
  commands and handing them off. Reject queued commands for a previous assignee.
- [x] **Route remote chat to the leader of the active workspace through anchors.**
  Support separate leaders for two active workspaces without depending on the
  network coordinator. Include the workspace and assignment revision in each
  handoff. The receiving server verifies them with the current leader before
  issuing a local send instruction.
- [x] **Preserve remote chat receipts through leadership changes.** Replicate
  command identity, acceptance and outcomes. Verify recovery after a handoff
  and preserve an unknown outcome when an external send cannot be confirmed.
- [x] **Use workspace command delivery for interactions.** Select an authorized
  server or client, bind the handoff to the executor generation and recover the
  result after a leadership change. Verify workspace isolation and that a
  successor does not hand off an interaction twice.

- [ ] **Transfer journal ownership with history.** Replicate committed event
  history, cursors and recent event identities before enabling takeover. Grant
  a new writer generation through the coordinator protocol and reject late
  writes from the previous generation. Verify continuity after failure and
  reconnect with the same events arriving from a replacement source.
- [x] **Evaluate a Raft library.** Use
  [OpenRaft 0.10](https://github.com/databendlabs/openraft/releases/tag/v0.10.2)
  for the integration trial. It exposes explicit storage and network
  interfaces, membership changes and leadership transfer. The
  [raft-rs RawNode API](https://docs.rs/raft/0.7.0/raft/raw_node/struct.RawNode.html)
  also supports membership changes and transfer, with the application
  responsible for driving persistence and message dispatch of each batch.
  The in-memory trial verified independent groups, a majority commit during
  a partition, catch-up after reconnecting, manual transfer and the quorum
  requirement after removing a voter.
- [x] **Persist the Raft log and vote for each group.** Bind the database to the
  network, optional workspace and local server identity. Persist votes, log
  entries, the committed position and the purged log boundary. Verify the
  OpenRaft storage contract, recovery after process termination and replay
  of committed entries when a node restarts.
- [x] **Persist applied state and scope Raft snapshots.** Commit state,
  membership and the applied position in one transaction before responding.
  Verify recovery after log compaction with a committed tail, and reject
  snapshots from a different group or with conflicting metadata.
- [x] **Register durable server signing identities.** Verify possession through
  authenticated discovery, pin the public keys in the signed directory, and
  preserve the enrolled identities across handoff and restarts. Remove
  revoked servers from the directory. Keep the legacy discovery view readable.
- [x] **Relay signed workspace election messages through an anchor.** Bind
  vote requests and replies to the network, workspace, voter configuration
  and recipient. Verify a two-way exchange by outbound-only voters after
  disconnecting the directory and restarting the anchor. Reject foreign
  workspace messages, forged polls and stale voter configurations.
- [x] **Retry election delivery through another anchor.** Poll the configured
  anchors, authenticate responses against their challenges, and deduplicate
  packets while retaining receipts for each mailbox. Verify failover during
  a directory outage and discard responses after a local workspace switch.
- [x] **Connect relayed election requests to OpenRaft.** Check the durable
  group identity and committed voter set before dispatch. Correlate replies
  with the expected voter and request. Verify pre-vote, a durable vote and
  rejection of an older term without the directory coordinator.
- [x] **Encrypt and sign quorum replication frames.** Register separate
  X25519 keys in the signed directory. Bind each frame to the group, sender,
  recipient, kind and expiry. Verify decryption after restarting the
  recipient without the directory and reject altered or foreign frames.
- [x] **Relay encrypted replication frames through anchors.** Authenticate
  the sender and recipient using the saved directory. Keep encrypted frames
  in a bounded queue separate from election traffic. Verify log and snapshot
  frame delivery without the coordinator, isolated acknowledgments and
  retransmission without duplicate delivery.
- [x] **Bind relay keys to committed workspace voters.** Store signing and
  key agreement identities in Raft membership. Reject a key mismatch even
  when the server IDs match.
- [x] **Relay Raft log and snapshot RPCs through anchors.** Transfer bounded
  chunks between committed workspace voters. Verify log replication and
  snapshot installation with the directory offline, reject foreign snapshots,
  and reopen the receiving store with the installed state.
- [x] **Route the directory Raft group separately.** Relay votes, logs and
  snapshots using the signed directory voter list, including servers without an
  active workspace. Verify replication and reopening the receiving store with
  the directory offline.
- [x] **Verify directory elections and quorum loss through anchors.** With
  the directory issuer offline, elect a replacement after the leader stops,
  reject commits without a majority, and catch restarted voters up from disk.
- [x] **Start the directory Raft group with the server.** Publish the initial
  voter configuration in the signed directory, persist the membership and
  reopen the same log after restart.
- [x] **Verify a live directory network partition.** Isolate the leader while
  all voters remain running. Only the majority side commits, and the isolated
  voter catches up after the link recovers.
- [x] **Replicate the directory log to learners.** Authenticate admission
  with the signed directory, add learners through Raft and replicate through
  anchors while keeping the voting set fixed.
- [x] **Apply an authorized directory voter change through Raft.** Wait for
  promoted learners to catch up and use joint consensus to replace a disjoint
  voting set. Verify that the promoted voter becomes leader and commits entries.
- [x] **Support subsequent directory voter changes.** Publish each new
  configuration after a majority of its voters sign matching commit receipts.
  Keep the history available for lagging nodes. Verify consecutive changes
  and catch-up from the new leader through an anchor.
- [x] **Replicate signed network directory checkpoints.** Store the membership,
  anchors and workspace voter configurations in the directory Raft state machine.
  Bind each checkpoint to the credential verifiers held by the directory anchors.
  Verify that a replacement leader reads the committed checkpoint with the
  original directory issuer offline and that restarted voters recover it.
- [x] **Commit recovery readiness for an elected anchor.** Bind the candidate
  and its new directory key to the committed checkpoint and Raft term. Require
  a matching private replica and a stable voting configuration. Verify that
  missing or stale replicas are rejected and a ready anchor can commit while
  the original coordinator is offline.
- [x] **Publish a quorum certificate for recovery.** Collect distinct receipts
  signed by the committed voters over the same readiness entry. Commit the
  certificate before making it available to authenticated servers. Verify
  receipt deduplication, entry binding and recovery with a voter offline.
- [x] **Seal legacy directory writes.** Require administrator authorization and
  a quorum certificate for the exact current directory. Persist the seal
  before signing the sealed roster. Verify that peers can read it, that a new
  certificate binds to it, and that restarting the issuer keeps writes blocked.
- [x] **Recover the read-only directory through an anchor.** When the issuer is
  unreachable, retrieve a certificate for the sealed registry from a known
  anchor. Verify the pinned issuer, network and quorum signatures before saving
  the roster. Verify rejection of pre-seal and altered certificates and recovery
  after a restart.
- [x] **Prefer the verified recovery address after reconnecting.** Reuse the
  selected anchor after restarts, try other known anchors if it becomes
  unavailable, and report a live read-only route in server settings.
- [x] **Commit server role changes on the certified directory leader.** Use the
  sealed registry certificate to authorize writes. Publish the committed role
  view to peers and verify the previous coordinator rejects a role change after
  restart. Check that the successor cannot confirm a write without a majority.
- [x] **Commit server enrollment and revocation.** Issue and consume
  invitations through the elected directory leader. Publish the committed
  membership to connected peers and deny revoked credentials at the leader.
  Keep invite and credential hashes out of the signed public directory.
- [x] **Commit anchor changes and workspace voter withdrawals.** Publish both
  through the elected directory leader. Remove retired voters after withdrawing
  their anchor and workspace voting assignments. Keep historical Raft keys for
  replay and exclude removed servers from relay routes.
- [x] **Reconfigure directory voters through the certified leader after fencing.**
  Commit the target voting set in OpenRaft before changing membership. Publish the
  final voting set after the membership entry commits. Verify the remaining
  voters and other connected servers receive the update, and the original issuer
  still rejects changes after restarting.
- [x] **Renew directory write authority across leadership terms.** Record
  authorization from the previous majority before changing the voting set.
  Certify the next eligible leader with the current committed voters. Verify a
  new election after reconfiguration, registry writes through the newly
  certified leader and rejection of writes through the former leader.
- [x] **Resume an interrupted directory reconfiguration.** Stop the leader's
  process after joint membership commits. Verify the successor completes the
  authorized transition while the former leader is offline. Restart the former
  leader from its saved joint configuration and verify it adopts the same final
  Raft entry and published directory as the surviving peers.
- [x] **Replicate executor permissions and command assignments per workspace.**
  Bootstrap from the initial voter configuration and store changes in its
  Raft log. Verify a successor retains the policy and accepts changes after
  the former leader stops. Verify a second workspace keeps its own rules and
  assignments and rejects writes aimed at the other group.
- [x] **Reconfigure the workspace voting set through OpenRaft.** Record the
  intent in the workspace log, catch new voters up as learners and commit the
  new membership. Verify an addition and withdrawal preserve rules and
  assignments, including on the returning server, and leave the other
  workspace unchanged.
- [x] **Support manual workspace leadership transfer.** Confirm the selected
  voter commits an entry as leader before acknowledging the transfer. Verify
  it can remove the former leader while preserving rules and assignments.
- [x] **Recover from an interrupted workspace handoff.** Reject a concurrent
  transfer while the first is in progress. Stop the elected successor
  before it commits its first entry and verify the surviving majority
  restores writes with the same rules and assignments.
- [x] **Replace unavailable workspace voters automatically.** Replicate an
  administrator-approved reserve list and offline interval. Follow the
  workspace log as a learner before promotion. Verify loss of the current
  majority, a lagging reserve and an unapproved server all leave the voting
  set intact. Restore the majority and let the approved reserve catch up to
  verify the replacement commits with rules and assignments preserved.
- [ ] **Qualify both deployment shapes.** Exercise Live plus Moderation, optionally
  with a Relay, and separately test three voters through partition, restart,
  removal and rejoin. Two configured voters require both to commit. Three
  configured voters can tolerate one unavailable voter.

The future moderation agent can use the same scoped actor and command interfaces.

## Existing-logic backlog

These tasks improve existing behavior. Code-review findings need a regression
reproduction before implementation; timing risks need measurements before choosing
a correction. Unchecked items are open. P1 covers state consistency and lost edits;
P2 covers recovery and completion of existing mechanisms; P3 covers maintainability.
New bugs found during everyday use can change this order.

Continue with the remaining P2 items. Keep each task a
separate reviewable change. For every implementation, run the affected regression
tests and applicable [development checks](development.md#standard-checks), update
the owning guide, and only then mark the task complete. Keep provider-specific
behavior under `extensions/` and follow the [extension contract](extension-contract.md).

### LOGIC-01: Atomic extension configuration — complete

Enablement and public settings share one durable edit. Validation, guest loading
and saving must succeed before the host replaces a running instance.

Owner: [control](../crates/acheflow-server/src/control.rs),
[workspace extensions](../crates/acheflow-server/src/workspace_extensions.rs),
[guest lifecycle](../crates/acheflow-server/src/extension_host.rs). Dependencies: none.

- [x] Validate the installation and requested configuration before mutating settings.
- [x] Define and enforce one consistent failure outcome for settings, runtime status
  and revisions; never leave a failed startup reported as a running instance.
- [x] Cover unknown installations, invalid configuration, guest-load failure and
  successful enable/disable with regression tests using real WASM guests.

### LOGIC-02: Protect all workspace edits from stale Apply — P1

Completed with SHARED-03: every saved configuration edit has a durable revision.
Stale Apply is rejected for media, layers, audio, outputs and extension settings.

Owner: [workspace application](../crates/acheflow-server/src/live.rs),
[client synchronization](../crates/acheflow-ui/src/control_client.rs). Dependencies: none.

- [x] Reproduce conflicting edits from two clients for layers, audio routing and
  output settings, then define the expected-revision and explicit resolution rules.
- [x] Reject or explicitly reconcile stale Apply without silently discarding another
  client's edits; preserve unrelated local drafts and live-edit restrictions.
- [x] Test simultaneous edits, accepted conflict resolution and server restart;
  verify the conflict is understandable in the UI.

### LOGIC-03: Ignore stale control responses — P1

Completed with SHARED-04: generation and identity checks discard delayed
snapshot/command responses. Request deadlines release busy state without retrying writes.

Owner: [control client](../crates/acheflow-ui/src/control_client.rs). Dependencies: none.

- [x] Add request-generation or equivalent ordering checks so a delayed snapshot
  cannot undo a newer command response or lower the acknowledged edit revision.
- [x] Bound requests and discard responses from a previous workspace/server;
  recover busy state after timeout and allow a restarted server to establish new state.
- [x] Test delayed GET/command responses, workspace switching and timeout recovery;
  manually verify native/browser controls remain usable.

### LOGIC-04: Reclaim inactive executor registrations — complete

Retired registrations release active slots while retaining generation history
for a bounded window. Withdrawing a workspace releases its loaded policy.

Owner: [execution registry](../crates/acheflow-control/src/client_execution.rs),
[registry tests](../crates/acheflow-control/tests/client_execution.rs). Dependencies: none.

- [x] Reclaim inactive registration capacity using a bounded retention policy.
- [x] Preserve generation/replay barriers and cancellation or Unknown outcomes for
  instructions belonging to withdrawn authority; apply bounded retention to policies too.
- [x] Test more than 64 successive expired clients, active-capacity limits, stale
  generations, retained instructions and isolation between workspaces.

### LOGIC-05: Recover from bounded audio lag — complete

Replace up to 160 ms of missed PCM with silence per recovery so the encoder's
sample timeline stays continuous. A destination that exceeds the budget fails
independently.

Owner: [output worker](../crates/acheflow-server/src/output.rs),
[audio mixer](../crates/acheflow-server/src/audio_mixer.rs). Dependencies: none.

- [x] Reproduce lag with a deliberately slow consumer and distinguish Lagged,
  channel closure, cancellation and socket-write failure.
- [x] Define a bounded resynchronization policy with an explicit unrecoverable
  threshold; do not accumulate latency or silently corrupt A/V timing.
- [x] Verify short stalls recover, persistent failures remain visible, and another
  destination keeps delivering media during the affected output's recovery.

### LOGIC-06: Reconnect failed destinations — complete

Recognized transport failures retry per destination with bounded backoff. Studio
shows the attempt and any terminal failure.

Owner: [destination lifecycle](../crates/acheflow-server/src/compositor.rs),
[output worker](../crates/acheflow-server/src/output.rs). Depends on LOGIC-05.

- [x] Add bounded retry/backoff for recoverable failures with visible attempt status
  and an explicit terminal outcome for permanent errors or exhausted retries.
- [x] Ensure Stop, deactivation and workspace changes cancel pending retries and
  retire old workers before replacement; manual restart must not create duplicates.
- [x] Test connection loss/recovery with real FFmpeg output and two destinations,
  including cancellation during backoff.

### LOGIC-07: Measure sustained A/V timing — complete

The [loopback marker probe](development.md#sustained-av-timing) found offsets
outside the provisional budget, including after an independent output restart.
Both outgoing tracks kept continuous packet timestamps around the injected
source jump, while the relative marker offset changed. Investigate the audio
PTS rebase, the compositor's latest-frame selection and the independent audio
and video encoder feed clocks in LOGIC-08.

Owner: [ingest](../crates/acheflow-server/src/ingest.rs),
[audio playout](../crates/acheflow-server/src/audio_mixer.rs),
[media tests](../crates/acheflow-server/src/pipeline_tests.rs). Dependencies: none.

- [x] Build a repeatable real-media check with synchronized visual/audio markers;
  measure offset, drift and delivery continuity at the receiving output.
- [x] Exercise a sustained baseline, CPU/GPU load, source reconnect, timestamp
  discontinuities and independent output restart; define duration and tolerances.
- [x] Identify whether a timing correction is needed and the owning clock/queue;
  keep raw recordings and environment-specific results outside tracked docs.

### LOGIC-08: Correct measured timing failures — complete

The marker trace located a slow clock reacquisition after reconnect and delays
in vertical composition under load. Auto sync now acquires from several fresh
presented frames before playing audio and bounds subsequent clock corrections.
Encoder feeds share an epoch and preserve short gaps with silence or repeated
frames. The video feed uses render time to decide which image fills each slot.
GPU readback converts packed pixels by row to reduce CPU time at larger sizes.
Studio exposes signed manual trim, per-track sync status and per-format load.
The loopback probe passed its steady-state gates under load, after a source PTS
jump, after publisher reconnect and after restarting the vertical output. It
passed with a 30 fps source and horizontal output and a vertical output at both
30 fps and 25 fps.

Owner: the ingest, mixer, compositor or output path identified by LOGIC-07.
Depends on LOGIC-07.

- [x] Specify the failing timeline transition and the expected timestamp, frame
  drop/duplication or silence policy before implementing a correction.
- [x] Keep queues and latency bounded across source/output reconnects and load;
  preserve relative timing between a source's audio tracks.
- [x] Pass the same baseline and stress checks used to reproduce the failure,
  including both output orientations.

### LOGIC-09: Own executor registration in Studio — P2

Historical implementation: native Studio owns local runtimes and registration.
Client chat collection is superseded by SHARED-10. Retain lifecycle fencing for
device integrations and direct actions; do not expand local shared-chat collectors.

Owner: [executor bridge](../crates/acheflow-client/src/bridge.rs),
[account lifecycle](../crates/acheflow-ui/src/client_authorization.rs). Depends on LOGIC-04.

- [x] Tie native executor registration, heartbeat and bounded reconnect to the active
  workspace/server and authorized local account session.
- [ ] Withdraw authority on account removal, disable, workspace switch and shutdown;
  make advertised capabilities and availability reflect current live authority.
- [ ] Verify two independent real WASM providers, expiry/generation renewal and
  cancellation; preserve provider-neutral host/UI code.

### LOGIC-10: Run provider events and instructions continuously — P2

Historical implementation: Studio schedules native receive/publication and claims.
Shared-chat receive/publication moves exclusively to SHARED-10; client actions move
to SHARED-11. The checks below apply to the appropriate executing host, rather than
requiring a second client chat runtime. Account setup does not prove availability.

Owner: [provider runtime](../crates/acheflow-client/src/runtime.rs),
[executor bridge](../crates/acheflow-client/src/bridge.rs). Depends on LOGIC-09 and LOGIC-11.

- [ ] Schedule receive, normalized event publication and instruction claims without
  starving heartbeat or cancellation; bound queues and concurrent provider I/O.
- [ ] After reconnect or authority changes, publish only from the current enabled
  instance and execute only its authorized claims.
- [ ] Verify receive/send through two independent real WASM providers, loss of
  transport and workspace switching; keep unsupported browser execution explicit.

### LOGIC-11: Retry execution receipts without repeating provider writes — complete

The [executor bridge](../crates/acheflow-client/src/bridge.rs) drains pending
reports before claiming more work. Lost requests and responses, revocation,
expiry and bounded retry failures are covered by the
[reconciliation tests](../crates/acheflow-client/tests/runtime/reconciliation.rs).

### LOGIC-12: Restore execution reconciliation after crashes — native implementation

The [journal](../crates/acheflow-client/src/runtime/journal.rs) persists the
reservation and outcome separately. The [registry](../crates/acheflow-control/src/client_execution.rs)
checks the original lease. See [recovery limits](client-executor.md#persistence-and-verification-limits).

- [ ] Qualify process termination with a real device and provider before and
  after delivery, including a server restart and an expired registration.

### LOGIC-13: Split workspace validation by responsibility — implementation complete

[Workspace validation](../crates/acheflow-media-api/src/workspace.rs) separates
metadata, sources, scenes, audio and outputs. The
[runtime](../crates/acheflow-server/src/live.rs) validates live settings without
cloning the workspace. Primary and additional viewports share effect validation.

### LOGIC-14: Separate control command handling — implementation complete

[Command handlers](../crates/acheflow-server/src/control/commands.rs) share
reservation, authorization and completion. Scene and integration commands
check liveness and revision again after acquiring the media lock.

- [ ] Compare the committed Repowise health results for LOGIC-13 and LOGIC-14
  with the pre-refactor baseline.

## Bugs found during use

Add each new report here as `BUG-001`, `BUG-002`, and so on, or link it to the
matching LOGIC task when it is the same problem. Reports do not need a suspected
cause. Record:

- Short title and impact: blocks work, loses edits/media, or causes inconvenience.
- App version, native/browser mode, OS, local/remote server, and relevant media setup.
- Minimal steps, expected behavior, actual behavior and reproduction frequency.
- Whether it follows Apply/Start/Stop, workspace switching, reconnect or restart;
  include a screenshot or sanitized log excerpt when useful.

Use placeholders for identities and configuration. Keep original logs, recordings,
tokens, account/workspace identifiers and machine paths outside tracked docs.
User reports are awaiting reproduction until verified; give data loss and blocked
core workflows priority over cleanup work.

## Expand the studio

Continue improving source organization, scene composition, audio control, preview
clarity and multi-format production. Extend streaming capabilities through the
provider-neutral extension/domain contracts. Broader media creation workflows and
richer scene assets can build on the same architecture, with separate designs for
recording/export, asset import, materials, lights and animation where needed.
These are development directions, not completed features or delivery commitments.

### AUDIO-01: Independent audio indicators and macOS application audio

- [x] Add **Static Image** and **Audio indicator** as separate visual sources.
  Place the transparent indicator above any image or video, select an input
  track and adjust its activation threshold and release time. Keep mixer
  routing independent of the indicator. See the [audio guide](audio-capabilities.md).
- [x] **Application audio source.** List eligible applications on the server
  Mac and capture only the selected app using
  [Core Audio taps](https://developer.apple.com/documentation/CoreAudio/capturing-system-audio-with-core-audio-taps).
  Check OS availability and packaged app permissions. Preserve local playback,
  exclude Acheflow itself and handle helper processes. Feed timestamped PCM
  through the existing input pipeline for meters, monitoring, routing and the
  indicator. Keep callbacks nonblocking and buffers bounded.
- [x] Save application identity independently of transient process IDs.
  On exit, wait for an unambiguous match or request reselection. Never fall
  back to system-wide capture. Explain denied access and unsupported hosts,
  allow retry and release taps and aggregate devices on stop or workspace switch.
- [ ] Test indicator timing with silence, impulses and reconnects.
  Verify preview and encoded output with a microphone and with two apps playing
  distinct tones simultaneously. Only the selected tone should reach the mix.
  Check mute, app restart, permission denial and repeated start/stop in a
  packaged macOS build. Confirm existing inputs still work on other platforms.

### AUDIO-02: Individual speaker feeds

- [ ] Receive separate participant audio feeds from a compatible sender or
  integration. Preserve participant identity through reconnects and track
  changes. Bind each independent indicator to its own speaker.
- [ ] Check simultaneous speech, silence and participant departure. A mixed
  application stream cannot identify individual speakers.

## Current product limits

The server persists its active workspace configuration. The coordinator retains
bounded shared platform chat, donations and interaction outcomes. Broader session
events and live execution authority remain in memory. Native executors retain
bounded delivery receipts. Audio output is one AAC stereo track per destination.
The client can monitor one input track or bus at a time. Final composition copies frames to CPU before
FFmpeg. HDR/color management, glTF/GLB import, PBR,
lights and authored animation are not implemented as complete product workflows.

A later managed bot/AI offering is optional. Its extension parts must follow the same explicit host ownership, grants and
credential boundaries; personal client credentials must not be uploaded implicitly.
Self-operated installations remain a supported architectural goal.
