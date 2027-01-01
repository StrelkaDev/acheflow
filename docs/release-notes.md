# Release notes

## 0.1.24 — 2027-01-01

- The layer editor shows connection status only for capture inputs. Arcade
  and other generated layers no longer show a waiting message.
- Studio and Relay transcoding now split a total stream bitrate between
  adjustable AAC audio and an automatically calculated video rate. Upload
  estimates show the separate 5% allowance for container and transport.
- Arcade adds boss waves, synthwave ambience and local audio monitoring.
- Fixed crashes in the Studio preview.

## 0.1.23 — 2027-01-01

- On portrait phones, Moderation chat opens from a bottom bar with a tap
  or swipe. Rotating the phone keeps the draft and reading position.
- A compact mobile header shows the current workspace and section. The menu
  contains navigation and project views. Section tabs scroll horizontally
  and keep the selected tab in view.

## 0.1.22 — 2027-01-01

- Servers can store multiple projects with independent settings, revisions
  and memberships. Switching the active project changes what participants see.
- Administrators can assign roles, grant or deny individual permissions and
  limit access per device. Linked servers recheck access before running commands.
- Editable service profiles replace server mode settings. Available project
  views follow running services and permissions, with a separate choice per device.
- WASM extensions can add project types, views, settings and permissions.
  Acheflow checks dependency versions and blocks changes that would break
  running extensions.
- **Breaking change.** The server rejects older project and access stores.
  The desktop preserves incompatible catalogs and skips automatic saving
  and local server startup when it cannot read them.
- macOS crash reporting is enabled.

## 0.1.21 — 2026-12-30

- Workspaces now support multiple local projects with independent scenes, sources
  and outputs. Projects can be created, renamed, switched and deleted offline.
- Local workspace removal and server copy deletion have separate confirmations.
  Servers reject deletion while media is active or the saved project has changed.
- Server owners can disconnect from an unreachable coordinator while keeping
  local projects and device access.
- Network views show participant names, task hosts and load history. Client
  modes can be limited by server and participant.
- Distributed projects share revisions, preview jobs and live extension events.
  Reward triggers can play local cues and apply scene effects independently.
- Studio adds the Acheflow Arcade test source with synchronized audio.
- Desktop credential caching reduces repeated vault lookups.

## 0.1.20 — 2026-12-21

- Studio adds static image, audio indicator and application audio sources.
- The workspace picker groups local and network projects. Moderators can open
  a network project without replacing their local draft or stopping a broadcast.
- Chat opens at the latest message and follows new messages until you scroll up.
  In Moderation, chat stays on the right except when the Chat tab is open.
- Network settings separate servers, devices, participant permissions and
  synchronization. Coordinators can run without media or extension jobs.
- Device pairing supports browser approval alongside single-use codes.
- Fixed local owner sign-in and the workspace creation dialog in browser builds.

## 0.1.19 — 2026-12-20

- Moderators can delete messages and apply five-minute timeouts in shared chat
  using their personal Twitch or YouTube account. Each action has its own device permission.
- Studio saves workspace edits in the background and requests an immediate
  save after a layer drag or workspace switch.
- Workspace validation catches invalid source, scene and audio settings.
- Native executors save delivery receipts locally so they can retry reporting
  a result without repeating the action on the platform.

## 0.1.18 — 2026-12-16

- Server management has aligned sections and invitation controls, keyboard-accessible
  disclosures, and a compact anchor switch that reveals the address field when enabled.
- Moderation uses compact server and preview source selectors. The add-server
  form opens on demand, and the empty preview uses less space.

## 0.1.17 — 2026-12-14

- OpenRaft coordinates network directory changes and gives each active
  workspace its own voting group for executor rules and assignments.
- Workspace administrators can transfer leadership, change voters, and
  configure standby voters to replace unavailable members after catching up.
- Remote chat and interactive commands use the workspace leader and can travel
  through anchors. Interactive commands can target a server or a registered
  client.
- Workspace leaders recover command handoffs and delivery receipts when
  leadership changes. An unconfirmed result can be reconciled with a later
  receipt without reissuing the command.
- Anchor packet encryption works consistently across the OpenSSL versions
  used by macOS and Linux nodes.

## 0.1.16 — 2026-12-09

- The broadcast mode menu now includes Moderation with analytics, previews,
  chat, and interactive activity. Moderation can monitor a paired Live or
  Relay server in the active workspace.
- Server management supports shared rosters, server roles, multiple anchors,
  workspace voting groups, and planned directory coordinator handoff.
- Connected servers can share saved project layouts with local source bindings
  and synchronize executor rules. Credentials and output settings stay local.
- Shared platform chat coordinates collection and remote sending across
  servers. Team chat keeps its own workspace history.
- Workspace event history records donations and corrections, interactions,
  polls, client execution reports, and Live and Relay activity. Pending event
  deliveries resume after a restart.

## 0.1.15 — 2026-12-07

- Relay has an Analytics tab with audience data and live counts for forwarding,
  waiting and retrying routes and configured outputs.
- Source and destination labels cover all supported types.
- Workspace sync conflicts display a warning banner above the editor.
- The chat composer shows platform icons when choosing where to send a message.
- Live and Relay previews can switch to supported YouTube and VK Video Live
  broadcasts in the browser and macOS app.

## 0.1.14 — 2026-12-07

- Server chat settings accept Twitch logins and numeric channel IDs, and
  YouTube handles and channel IDs.
- Fixed YouTube server sign-in when Google returns a valid token without a
  user ID. The setup shows the channel step only after verifying the bot account.

## 0.1.13 — 2026-12-07

- Server chat setup separates bot sign-in and channel selection, with Russian
  translations and channel format hints for Twitch, VK Video Live, and YouTube.
- Server chat follows the bot's channel by default. A separate target can be
  saved or cleared without replacing the bot's credentials.
- Twitch subscriptions use the authorized bot's identity when reading another
  channel. VK Video Live discovers the bot's channel through authorization.
- YouTube follows active broadcasts on the selected channel and remembers a
  preferred broadcast. If it is unavailable, the server follows another active
  broadcast on that channel.
- Removed the branding footer from the dashboard.

## 0.1.12 — 2026-12-07

- Provider credentials now persist on Linux and Windows. Saved server accounts
  can resume collecting shared chat after a restart.
- Relay has a source preview tab with a source selector and shared chat for
  moderators. It plays the source video in the client and offers a lower-bitrate
  preview when the server has spare capacity.
- A shared server upload limit applies to Live and Relay. Output editors
  estimate combined upload before starting, warn when it exceeds the limit, and
  preserve bandwidth for destinations by pausing previews when needed.
- Relay setup now describes RTMP and SRT settings for compatible publishers.

## 0.1.11 — 2026-12-06

- Device invitations now offer separate permissions for Relay, live audio
  monitoring, server configuration, server logs, and sending chat through shared
  integrations. The invitation editor also exposes extension package uploads.
  See [device permissions](server-access.md#permissions).
- Revoking a device stops its audio monitor and prevents queued control commands
  from running. Devices limited to interactive features no longer receive Studio
  scene and source details.

## 0.1.10 — 2026-12-05

- The server-hosted browser client shows only device pairing and language
  selection until the device connects. The dashboard then shows the pages and
  controls granted to that device. Disconnecting or revoking access returns it
  to the pairing screen.
- Moved the FFmpeg encoder inventory and refresh action from Live settings to
  Settings → General → Server, alongside the local FFmpeg executable settings.
  The inventory reloads when the selected server restarts.

## 0.1.9 — 2026-12-05

- Fixed a crash when pressing Tab or Shift+Tab after editing a text field in
  the browser or desktop client.
- Buttons now show a visible focus outline when reached with the keyboard.

## 0.1.8 — 2026-12-05

- Added [Relay](live-pipeline.md#relay) for forwarding RTMP and SRT sources to
  multiple destinations. Each source can have up to eight outputs, with stream
  copy or transcoding configured per output.
- Each RTMP Relay source now has its own generated stream key. The server
  rejects publishers with the wrong key. The Relay form can display the full
  RTMP URL with the key.

## 0.1.7 — 2026-12-04

- Added Russian to the desktop and browser interface, with automatic language
  detection and manual language selection in Settings.
- Adjusted layouts to accommodate longer translated labels.
