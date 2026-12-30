# Acheflow roadmap

This list tracks unfinished work. See the [guide index](README.md) for current
behavior and [release notes](release-notes.md) for shipped changes. Keep task IDs
when reporting results. Run the affected [development checks](development.md#standard-checks)
and update the owning guide before closing a task.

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
4. **Profile neural effects once a runtime exists.** Measure model inference
   and missed frames for effects that dispatch to a neural accelerator.
   Qualify the GPU pass timings already in Studio on additional adapters.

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
