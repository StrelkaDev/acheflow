# Acheflow roadmap

This list tracks unfinished work. See the [guide index](README.md) for current
behavior and [release notes](release-notes.md) for shipped changes. Keep task IDs
when reporting results. Run the affected [development checks](development.md#standard-checks)
and update the owning guide before closing a task.

## Project architecture, access control and extension ecosystem

Two checks remain open in this track, DIST-12 and FINAL-08. A server advertises what it can run. A
project type defines the work and its requirements. Users have memberships
and permissions. Devices can narrow access. Clients build views from those
constraints and the active extensions.

**Delivery order** (P0 foundations, P1 integration and qualification)

| Stage | Priority | Tasks | Requires completed stages |
| --- | --- | ---: | --- |
| [1. Architecture](#1-architecture-and-contracts) | P0 | 10 | None |
| [2. Access](#2-users-roles-and-permissions) | P0 | 15 | 1 |
| [3. Server](#3-server-capabilities) | P0 | 10 | 1 |
| [4. Projects](#4-project-types) | P0 | 12 | 2 and 3 |
| [5. Dependencies](#5-extension-dependencies) | P0 | 16 | 4 |
| [6. Extensions](#6-extensible-projects-and-permissions) | P0 | 15 | 5 |
| [7. Client](#7-dynamic-client-views) | P1 | 14 | 6 |
| [8. Distribution](#8-distributed-operation-and-security) | P1 | 12 | 7 |
| [9. Qualification](#9-final-qualification-and-documentation) | P1 | 12 | 8 |

Stages 2 and 3 can proceed independently. Within a stage, define contracts
before their consumers and verify each change through its normal entry point.
Keep the stage runnable on clean data, update built-in extensions and guides
alongside contract changes, and meet all exit criteria before advancing.
Preserve local operation throughout. Enforce access on the server even when
the client hides an action.

**Clean start.** Breaking changes are allowed. Replace obsolete code as each
replacement lands. Support only the new data and protocol formats. Skip data
migration, compatibility adapters and legacy rollback. Document how to
recreate settings, users, devices and projects manually. Detect incompatible
data and explain how to start fresh without silently deleting or overwriting
files. Version new contracts and schemas for future changes.

**Scope.** Defer a marketplace, automatic downloads and updates, cloud
accounts, migration tools, production Podcast, Radio, Recording and editor
projects, and unrelated media features. Use small test extensions to prove
the contracts. Refer to tasks with the track and ID in cross-project reports
(e.g. “Project architecture / DIST-06”) to distinguish historical IDs.

### 1. Architecture and contracts

- [x] **ARCH-01** Define [Server, User, Device, Project and Membership identities, ownership and relationships](architecture.md#project-identities-and-ownership).
- [x] **ARCH-02** Separate [server capabilities, project types, permissions and client views](architecture.md#server-capabilities-project-types-permissions-and-client-views). See [ADR-005](decisions/005-project-access.md).
- [x] **ARCH-03** Define [namespaces and collision rules for built-in and third-party identifiers](architecture.md#identifier-namespaces-and-collisions).
- [x] **ARCH-04** Assign [settings to server, project, user or local device storage](architecture.md#settings-ownership-and-storage).
- [x] **ARCH-05** Specify [effective permissions, scope, precedence and revocation](architecture.md#effective-permissions-and-revocation).
- [x] **ARCH-06** Define a [common registration contract for built-in and extension contributions](architecture.md#common-contribution-registration).
- [x] **ARCH-07** Model [component dependencies, providers and execution contexts](architecture.md#component-dependencies-and-execution-contexts) for stage 5.
- [x] **ARCH-08** Version [protocols, APIs, extension contracts and data schemas independently of package releases](architecture.md#independent-contract-versions).
- [x] **ARCH-09** Specify [component lifecycle and behavior when a dependency becomes unavailable](architecture.md#component-lifecycle-and-dependency-loss).
- [x] **ARCH-10** Record decisions in the [architecture guide](architecture.md#project-contracts-in-practice) and [extension contract](extension-contract.md#target-project-contributions).

**Exit criteria.** Review the entity relationships, storage boundaries and
compatibility rules against a built-in project and a third-party project.
Show how a new type and permission can be registered without adding enum
variants. Trace a denied request and a missing dependency through the contracts.

### 2. Users, roles and permissions

- [x] **ACL-01** Implement [server user creation, management and removal](server-access.md#manage-users-and-device-limits).
- [x] **ACL-02** Associate multiple independently named devices with one user.
- [x] **ACL-03** Store primary grants on users.
- [x] **ACL-04** Allow device restrictions to narrow user access.
- [x] **ACL-05** Update invitations, pairing and device revocation.
- [x] **ACL-06** Build an [extensible permission registry](server-access.md#manage-users-and-device-limits) with new grants off by default.
- [x] **ACL-07** Separate server and project permission scopes.
- [x] **ACL-08** Support role creation, editing and removal with editable role templates.
- [x] **ACL-09** Combine grants from multiple roles within the same scope.
- [x] **ACL-10** Support individual grants and explicit denials, with denial taking precedence.
- [x] **ACL-11** Support independent memberships and roles across projects.
- [x] **ACL-12** Centralize server authorization for commands, reads and subscriptions.
- [x] **ACL-13** Apply changes to active sessions immediately, including ongoing access.
- [x] **ACL-14** Audit permission changes and administrative actions.
- [x] **ACL-15** Protect server ownership and prevent delegation beyond the actor's authority.

The Registry resolves [memberships and device limits](server-access.md#manage-users-and-device-limits) for each project operation.

Suggested server templates include Owner, Administrator, Server Operator and
Member. Project templates include Project Owner, Director, Audio Engineer,
Moderator, Editor and Viewer.

**Exit criteria.** Test two users across two projects, including one user
with different roles and two differently restricted devices. Verify that
direct API requests cannot bypass a denial, grants stay within their scope
and revocation stops access without reconnecting or restarting the server.
Reuse the equipment and account scenarios in SHARED-08 and SHARED-11.

### 3. Server capabilities

- [x] **CAP-01** Build a dynamic server capability registry.
- [x] **CAP-02** Separate Live, Relay and Moderation into independently configurable services.
- [x] **CAP-03** Declare dependencies between capabilities and validate configurations.
- [x] **CAP-04** Manage service startup and shutdown with active project checks.
- [x] **CAP-05** Expose availability states and diagnostic reasons.
- [x] **CAP-06** Advertise actual runtime capabilities through the server API.
- [x] **CAP-07** Configure capabilities on local and remote servers.
- [x] **CAP-08** Provide editable Full Studio, Relay Server, Moderation Server and Custom profiles.
- [x] **CAP-09** Expose the registration interface for extension capabilities used by EXT-06.
- [x] **CAP-10** Remove fixed server mode policy and configuration.

**Verification.** [Service configuration](local-server.md#configuring-a-running-server)
and the [runtime registry](architecture.md#runtime-service-registry) are covered
by server registry tests, `live_policy` and `embedded_server`. They exercise
Moderation without FFmpeg or studio ingest, advertised readiness, dependency
errors, active Relay protection, Live listener recovery and extension readiness
without adding a profile. Profiles only preselect settings.

### 4. Project types

- [x] **PRJ-01** Build a dynamic project type registry.
- [x] **PRJ-02** Persist the type ID and data schema version on each project.
- [x] **PRJ-03** Publish the type descriptor contract shared by built-ins and extensions.
- [x] **PRJ-04** Declare mandatory and optional project requirements using CAP-01.
- [x] **PRJ-05** Support type-specific settings and data schemas.
- [x] **PRJ-06** Isolate persisted data for each project.
- [x] **PRJ-07** Implement Live through the common contract.
- [x] **PRJ-08** Implement Relay through the common contract.
- [x] **PRJ-09** Update project creation, opening, copying and deletion.
- [x] **PRJ-10** Check project requirements against the selected server.
- [x] **PRJ-11** Report unavailable components and preserve affected project data.
- [x] **PRJ-12** Apply ACL-11 memberships, roles and permissions to project operations.

**Verification.** [Project registry and storage](architecture.md#project-registry-and-storage)
covers both types and the authenticated API. Regression tests reopen Live
and Relay on one authority, check independent settings, data, membership,
device limits, copying and deletion, and restore missing requirements.
The connected dashboard test switches to an empty draft and back twice.
NET-01 remains open for diagnosis of the original native crash.

### 5. Extension dependencies

- [x] **DEP-01** Declare dependencies in extension manifests.
- [x] **DEP-02** Resolve compatible SemVer ranges and enforce minimum versions.
- [x] **DEP-03** Distinguish required and optional dependencies on specific extensions.
- [x] **DEP-04** Resolve capability requirements through compatible providers.
- [x] **DEP-05** Declare conflicts and prevent incompatible activation.
- [x] **DEP-06** Resolve dependencies in the correct client, server and project contexts.
- [x] **DEP-07** Build the dependency graph including transitive requirements.
- [x] **DEP-08** Detect cycles and incompatible constraints and report the dependency path.
- [x] **DEP-09** Start providers before consumers and stop consumers before providers.
- [x] **DEP-10** Check install, activation, update, disable and removal effects before applying changes.
- [x] **DEP-11** Record the selected dependency versions per project and verify them on reopen.
- [x] **DEP-12** Version public extension service APIs independently of package versions.
- [x] **DEP-13** Mediate WASM calls and data exchange through the host with authorization and isolation.
- [x] **DEP-14** Support service and library extensions with no UI.
- [x] **DEP-15** Show required versions, installed versions, missing providers and affected dependents.
- [x] **DEP-16** Exercise dependency lifecycle with real WASM providers and consumers.

**Verification.** The [runtime dependency contract](extension-contract.md#runtime-dependencies)
covers project logic and native client libraries. Resolver tests exercise
version constraints, alternate providers, optional branches, conflicts,
transitive paths and cycles. ZIP tests install an incomplete package and
reject incompatible replacement and removal. Real WASM tests exchange data
through an isolated host call, deny another caller, verify unchanged device
rights and exercise provider loss, shutdown, stale instances and reopen.
The [execution boundary](architecture.md#current-execution-boundary) describes
the supported same-host scope.

### 6. Extensible projects and permissions

- [x] **EXT-01** Register project types from extension manifests through PRJ-03.
- [x] **EXT-02** Support multiple types from one extension.
- [x] **EXT-03** Allow extensions to augment built-in or third-party project types using DEP-03 and DEP-04.
- [x] **EXT-04** Connect manifest permission entries to ACL-06 for server and project scopes, independently of type registration.
- [x] **EXT-05** Register role templates without automatically assigning them.
- [x] **EXT-06** Register server capabilities through CAP-09.
- [x] **EXT-07** Expose custom project settings and data schemas.
- [x] **EXT-08** Register views, tabs, panels and actions for consumption by stage 7.
- [x] **EXT-09** Expose an API for querying the current user's effective permissions.
- [x] **EXT-10** Isolate extension identifiers and stored data by owner and scope.
- [x] **EXT-11** Bind contributions to the dependency graph and resolved versions.
- [x] **EXT-12** Register and withdraw contributions on install, activation, update, disable and removal.
- [x] **EXT-13** Preserve project data and dormant grant records when an extension is unavailable.
- [x] **EXT-14** Update the SDK, developer guides and built-in extensions together.
- [x] **EXT-15** Build independent WASM test extensions for registration, composition and lifecycle tests.

**Verified.** The [manifest contract](extension-contract.md#target-project-contributions)
binds project types and service definitions to the existing registries.
Independent WASM guests exercise multiple types, augmentation, settings,
permission scopes, template copies, explicit grants, withdrawal and recovery.
The authenticated catalog exposes descriptors and device-limited permissions
for stage 7. Host and platform actions still require their own authorization.

### 7. Dynamic client views

- [x] **UI-01** Create a dynamic view registry.
- [x] **UI-02** Compute available functions from project type, server capabilities, user grants, device limits and active extensions.
- [x] **UI-03** Update startup and project selection for local work and connected servers.
- [x] **UI-04** Offer available project types during creation and display requirements.
- [x] **UI-05** Implement the Live studio as a view.
- [x] **UI-06** Implement Relay as a view.
- [x] **UI-07** Implement Moderation as a permission-dependent view.
- [x] **UI-08** Allow switching between authorized views.
- [x] **UI-09** Remember the preferred view per user, project and device and revalidate it on open.
- [x] **UI-10** Render third-party contributions registered through EXT-08.
- [x] **UI-11** Refresh the UI on permission changes and close revoked views and subscriptions.
- [x] **UI-12** Provide user, role, membership and permission management.
- [x] **UI-13** Explain unavailable functions and missing requirements.
- [x] **UI-14** Remove mandatory ClientMode selection and obsolete client mode routing.
- [x] **UI-15** Show Moderation chat as a collapsible bottom sheet on phones in portrait.
  - On Analytics, Preview and Event history, give the main content the full
    available width. Start with a compact Chat bar at the bottom. Let users
    expand and collapse it without switching tabs. Keep the Chat tab full-width
    with no duplicate panel.
  - Keep the right sidebar on landscape phones and desktop. Preserve the draft,
    manual reading position and follow-latest behavior across rotation and
    sheet toggles. Opening the keyboard must not trigger the landscape layout.
  - Verify portrait and landscape in a mobile browser, including rotation with
    a draft, incoming messages while reading older ones, and the empty state.
    Check that the composer and send button remain reachable above the keyboard
    and safe area, with no horizontal overflow. Check desktop for regressions.
- [x] **UI-16** Reduce the height of the application header and navigation on phones.
  - Keep the current workspace and active section identifiable in one compact
    header row. Move global navigation and the project view selector into a
    menu that opens over the content. Preserve all permitted destinations.
  - Keep Moderation tabs in one horizontally scrollable row with the active
    tab in view. Avoid wrapping and preserve comfortable touch targets.
  - With the menu closed, target at most 104 CSS pixels for the header and
    tabs combined, excluding safe-area insets. Check at 360 × 800 and 390 × 844
    and in landscape, including long Russian labels and workspace names.
    Verify Chat and Preview with UI-15, no page-wide horizontal scrolling,
    and unchanged desktop navigation.

**Exit criteria.** On native and WASM clients, open only authorized projects
and select an allowed view automatically. Verify director, audio engineer,
moderator and viewer access to the same project. Switch views, reopen
preferences, revoke rights live and check safe fallback. Verify a new WASM
project type, its settings, UI and permissions without editing shared UI.

**Implementation.** The native and browser clients share the view registry,
the project picker and the membership editor. See [projects and views](server-access.md#projects-and-views)
and [preferences](settings-persistence.md). The server retains authority over
activation, action checks and project settings. Monitoring access exposes
read-only mixer controls. The legacy mode preference remains readable.

### 8. Distributed operation and security

- [x] **DIST-01** Resolve consistent user identities across linked servers.
- [x] **DIST-02** Synchronize project membership, roles and permissions.
- [x] **DIST-03** Discover remote capabilities and their current availability.
- [x] **DIST-04** Validate dependencies across linked nodes.
- [x] **DIST-05** Authorize remote commands at execution time.
- [x] **DIST-06** Enforce revocation during connection loss and reconnect.
- [x] **DIST-07** Prevent stale grants from returning after synchronization.
- [x] **DIST-08** Preserve independent device-local consent and withdrawal.
- [x] **DIST-09** Require applicable project, channel and platform permissions together.
- [x] **DIST-10** Verify extension and public API compatibility across nodes.
- [x] **DIST-11** Exercise server loss, recovery and reconnection.
- [ ] **DIST-12** Qualify the distributed project on separate physical devices.

**Exit criteria.** Run composition and encoding, relay, and chat moderation
across linked servers. Verify consistent grants, denied remote actions,
partition behavior, revocation, deduplication and recovery without stale
authority. Record physical-device results separately from loopback tests.
Share evidence with [multi-server operation](#multi-server-operation),
SHARED-08/SHARED-11 and [provider execution](#provider-execution), including
LOGIC-12 crash recovery and independent platform authorization.

**Local qualification.** [Account links](server-access.md#link-accounts-for-a-shared-project)
scope each remote subject to a project. Synchronization resolves membership,
roles and device limits on demand. No replicated role grants survive an
outage. [Provider routes](extension-contract.md#route-live-events-and-commands)
check the live host, generation, operation, package constraint and service API.

On one Mac, linked server instances exercised shared layouts, program frames,
chat commands, real WASM events, independent device and scene effects,
withdrawal, duplicate delivery, leader changes and recovery. Separate process
tests covered directory leader failure and durable log recovery. FFmpeg
loopback tests exercised direct publication and a local copy Relay after
moderator disconnect. These were separate scenarios.

**Physical qualification (partial).** A Mac composed and encoded H.264/AAC.
A linked Linux Relay forwarded the stream back over SSH for capture and
decoding. Interrupting only the membership connection preserved media delivery.
The Live server reconnected normally, then lost membership during a second
outage and stayed revoked after reconnect and restart. A temporary operator
device lost Relay access after a permission reduction and its session stopped
working after revocation. Android Chrome accessed the workspace and Relay
with operator permissions and was denied administrative access.

Still open are separate composition and encoding hosts, a full network
partition, and physical cross-server moderation with duplicate delivery,
revocation and independent platform authorization on connected accounts.

### 9. Final qualification and documentation

- [x] **FINAL-01** Check for and remove remaining obsolete architecture paths.
- [x] **FINAL-02** Verify clean client and server installations.
- [x] **FINAL-03** Verify local operation without an external server.
- [x] **FINAL-04** Exercise project creation, users, memberships and grant assignment.
- [x] **FINAL-05** Test extension interoperability and dependency lifecycle end to end.
- [x] **FINAL-06** Run authorization coverage across scopes, roles, devices and direct API requests.
- [x] **FINAL-07** Measure performance and resource use across server profiles.
- [ ] **FINAL-08** Verify builds and packaging on supported platforms with SHARED-12 and [platform qualification](#platform-and-media-qualification).
- [x] **FINAL-09** Update user guides for project creation, access and view selection.
- [x] **FINAL-10** Update administrator guides for configuration, clean setup and manual recreation of data.
- [x] **FINAL-11** Validate the SDK and extension developer guide against working examples.
- [x] **FINAL-12** Update localization, README, installation instructions and examples.

**Local qualification.** On macOS the relocated ad-hoc debug ZIP passed
signature, inventory, browser asset, bundled guest, anonymous rejection and
owner access checks. A clean desktop started its own server. Incompatible
workspace and access stores remained intact. The standalone server accepted
the [counter ZIP](extension-contract.md#run-the-counter-project), exposed
its project settings and metric panel, rejected stopping the dependency
first and renewed the view generation after an ordered restart. A paired
reader lost the custom permission immediately under an empty device ceiling.
Direct requests covered role grants, denials and membership isolation.
Provider authorization used real guests with controlled HTTP responses.

The workspace suite passed 763 active tests and the extension workspace
passed 39. Seven headless GPU tests passed. The standard FFmpeg build
passed 20 server media tests including sustained RTMP, audio and VideoToolbox.
It lacks SRT. The six remaining tests passed with SRT-enabled FFmpeg,
including encrypted relay, ingest, output and mixed preview load. Strict
workspace Clippy still flags two pre-existing constant chunk sizes in the
native client vault.

One debug launch per profile with FFmpeg installed and Sample available.
Times cover process spawn to first server info response, followed by 50
sequential loopback requests. RSS is the server process after those requests.
These idle observations include concurrent test activity and give no
production throughput guarantee.

| Services | Start (ms) | Median (ms) | p95 (ms) | RSS (MiB) |
| --- | ---: | ---: | ---: | ---: |
| Full Studio | 3741 | 0.55 | 0.65 | 44.2 |
| Relay Server | 4130 | 0.59 | 0.80 | 44.4 |
| Moderation Server | 37 | 0.57 | 0.83 | 43.0 |
| Custom (empty) | 39 | 0.57 | 0.79 | 42.8 |

**Still open.** Complete SHARED-12, Linux and Windows qualification and
the physical tests in DIST-12. Local processes on one Mac cover only
same-host scenarios.

**Exit criteria.** Follow the published clean setup instructions end to end.
Verify incompatible files remain untouched. Record build, performance and
authorization results. Using only the public SDK and guides, install and
run a third-party project type with its own UI, settings, permissions and
a dependency on another extension without changing the core, server or
shared client code.

## Shared server workspace

The [extension contract](extension-contract.md) separates server collection
from personal actions on each device. Linking devices shares Acheflow identity
and grants. It does not transfer platform credentials. See [account setup](extension-authorization.md)
and [server access](server-access.md).

### SHARED-08 and SHARED-11 — real devices and provider accounts

- [ ] Verify desktop plus phone through trusted HTTPS: viewer, chat moderator,
  scene operator and administrator roles, including denied direct API calls.
- [ ] Verify two devices linked to one Acheflow user with different local platform
  accounts: shared receive from the server, direct sends with correct attribution,
  denied Acheflow/platform rights, and no account or credential synchronization.
  Personal authorization must not create another collector or widen server access.
- [ ] Verify personal deletion and five-minute timeouts on live Twitch and YouTube
  channels with authorized and unauthorized accounts, including browser CORS.
- [ ] Verify pairing, consent, renewal and sending after reconnect on a physical
  phone. Check direct browser requests against provider CORS restrictions.
  Confirm each message appears once and losing access stops further actions.
  Use operator-approved accounts and channels for live tests. Check receive
  and renewal separately for each provider.

### SHARED-12 — signed macOS builds

- [ ] Verify [vault migration](settings-persistence.md) and prompt behavior on
  a signed build with two providers, concurrent client and server processes,
  restart, locked Keychain and denied access. Check that neighboring slots
  survive failed writes. [Storage tests](../crates/acheflow-client/src/vault/tests.rs)
  cover migration with a simulated backend.

### SHARED-13 — callbacks and hosted access

- [ ] Qualify the unified native/browser envelope and custom-host configuration;
  verify direct return, cancellation and disconnected windows on
  physical devices.
- [ ] Provision a shared Acheflow provider application before offering sign-in
  without a user-supplied Client ID. Keep custom applications available; do not
  invent or silently substitute application credentials.
- [ ] Evolve the hosted web client into an entry point for selecting remote
  servers. Proxying server traffic or traversing NAT is a separate future feature.

## Multi-server operation

See [network setup and recovery](server-access.md#install-and-recover-a-studio-network)
and [workspace entries](extension-contract.md#registering-workspace-entries).
Loopback tests cover distributed jobs and membership changes on one machine.

- [ ] **NET-01** Diagnose the reported native crash when returning from an empty draft
  to a populated project on a connected server. The dashboard regression test
  covers the round trip, but the original failure has not been reproduced.
- [ ] **Loss of the original directory issuer before sealing.** Establish a safe
  recovery procedure if the issuer fails before legacy writes are sealed.
  Verify majority approval and rejection of stale writes when the issuer returns.
  [Directory tests](../crates/acheflow-server/src/access/anchor_transport/tests.rs)
  already exercise elections, partitions and recovery certificates.
- [ ] **Transfer journal ownership with history.** Replicate committed event
  history, cursors and recent event identities before enabling takeover. Grant
  a new writer generation through the coordinator protocol and reject late
  writes from the previous generation. Verify continuity after failure and
  reconnect with the same events arriving from a replacement source.
- [ ] **Qualify both deployment shapes.** On separate hosts over a public
  network, exercise Live plus Moderation, optionally
  with a Relay, and separately test three voters through partition, restart,
  removal and rejoin. Two configured voters require both to commit. Three
  configured voters can tolerate one unavailable voter.

## Provider execution

### LOGIC-09 and LOGIC-10 — executor lifecycle

- [ ] Exercise the [native execution loop](../crates/acheflow-ui/src/client_authorization/execution.rs)
  with two independent WASM providers. Verify heartbeat and cancellation under
  slow I/O, transport loss, lease expiry and generation renewal. Check withdrawal
  on account removal, disable, workspace switch and shutdown.
- [ ] Confirm only the current authorized instance can publish or claim work
  after reconnect. Keep shared chat collection on the server. Direct personal
  actions use the [device path](client-executor.md) without registration.
- [ ] Complete provider poll instructions and bridge event mappings described
  in [Controls](controls.md). Advertise only supported operations.

### LOGIC-12 — crash recovery on a real device

The [journal](../crates/acheflow-client/src/runtime/journal.rs) persists the
reservation and outcome separately. The [registry](../crates/acheflow-control/src/client_execution.rs)
checks the original lease. See [recovery limits](client-executor.md#persistence-and-verification-limits).

- [ ] Qualify process termination with a real device and provider before and
  after delivery, including a server restart and an expired registration.

### LOGIC-13 and LOGIC-14 — maintenance

- [ ] Compare the committed Repowise health results for LOGIC-13 and LOGIC-14
  with the pre-refactor baseline.

## Platform and media qualification

- [ ] Verify [native link installation](native-links-installation.md) and fallback
  across target platforms, including signed HTTPS association, Developer ID
  and notarization. Validate Linux packaging and implement Windows activation.
- [ ] Verify [native provider storage](extension-authorization.md#storage-and-lifetime)
  on Linux and Windows with account replacement, revocation and restart.
  Check device pairing separately. Persistent device sessions currently use macOS Keychain.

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
   With UX-05, switch only the selected format and verify that opening team
   chat preserves the editor camera, selection and canvas scale.
4. **Profile neural effects once a runtime exists.** Measure model inference
   and missed frames for effects that dispatch to a neural accelerator.
   Qualify the GPU pass timings already in Studio on additional adapters.

## Team workspace and project tools

Use the [temporary UX references](design/ux-concept.md) for acceptance scenarios.
Build on UI-01–16 and the existing service and extension contracts.

- [ ] **UX-01** Share one shell across native and web clients. Use the original
  logo and `#E54C00` accent in both themes. Test the catalog with a non-streaming
  project and two users with different grants and device limits.
- [ ] **UX-02** Restore personal tabs and docked panels by available width.
  Switch projects, detach a panel and revoke access. Close unauthorized views
  and clear restricted data without sending stop commands to independent jobs.
- [ ] **UX-03** Prioritize alerts, active operations and authorized metrics in
  personal and team overviews. Trace a value to its project, resource, executor
  and sample time. Distinguish partial totals, stale observations and zero.
- [ ] **UX-04** Keep team chat reachable from every authorized tool. Verify
  independent audience and team recipients, drafts, unread counts and mentions.
  Test an overlay, a pinned panel and a phone sheet with one keyboard.
- [ ] **UX-05** Integrate existing moderation, interaction and scene controls.
  Follow a viewer to channel history, inspect a running poll and edit layers
  in either viewport type without moving the 3D object or changing another output.
  Run the [Studio checks](#studio-editing-and-preview) with SHARED-08/11 and DIST-12.

### History and extension follow-up

- [ ] **UX-06** Persist complete team history independently of streams. Enforce
  each member's join boundary or authorized override on every server read path.
  Test re-entry, revocation, restart and [journal takeover](#multi-server-operation).
- [ ] **UX-07** Capture public chat throughout each active session. Verify one
  readable, access-controlled dump after completion, including retries, duplicate
  delivery, moderation redactions and retention expiry.
- [ ] **UX-08** Validate optional extension surfaces with sample data for content
  trends, publishing and interaction templates, sessions and automation. Remove
  the extension and verify safe fallback. Track provider features separately.

## Expand the studio

Continue improving source organization, scene composition, audio control, preview
clarity and multi-format production. Extend streaming capabilities through the
provider-neutral extension/domain contracts. Broader media creation workflows and
richer scene assets can build on the same architecture, with separate designs for
recording/export, asset import, materials, lights and animation where needed.
These are development directions, not completed features or delivery commitments.

### AUDIO-01: Independent audio indicators and macOS application audio

See [audio setup](audio-capabilities.md) for the existing sources and mixer.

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

## Reporting bugs

Use a stable BUG ID or link the matching task. Include impact, version, OS,
client mode, local or remote setup, steps, expected and actual behavior,
frequency and relevant transitions. Keep original logs and identifiers private.
Prioritize data loss and blocked workflows.
