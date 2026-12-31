# Documentation

Acheflow is developing as a studio for content creators, with live video production
and streaming as its current foundation. These guides describe the current working
tree. [The roadmap](roadmap.md) separates unfinished work from available behavior.

## Use Acheflow

- [Release notes](release-notes.md) for user-facing changes by version.
- [Getting started](getting-started.md): prerequisites, desktop/server/browser launch
  modes, custom ports, remote connections and the first broadcast.
- [Desktop installation](desktop-installation.md): macOS apps, link registration,
  packages, data locations and FFmpeg.
- [Live production](live-pipeline.md): source setup, scene editing, CSS/WGSL,
  output profiles, status and media APIs.
- [Chat and extension sources](live-pipeline.md#chat-and-extension-visual-sources):
  merged chat in scenes, message CSS, animation phases and custom visual source types.
- [Audio](audio-capabilities.md): independent tracks, scene buses, mixer controls,
  routing and current limits.
- [Interaction, audience, 3D and MCP](controls.md): available controls and the
  boundary between local authorization and connected executors.
- [Provider setup](provider-setup.md) and [account authorization](extension-authorization.md):
  user-owned applications, callbacks, permissions and local credential lifetime.
- [Settings and restore](settings-persistence.md): catalogs, Apply, conflict handling
  and what survives a restart.

## Operate an installation

- [Owned local server](local-server.md): readiness, process ownership and exit policy.
- [FFmpeg](ffmpeg.md): discovery, codecs, explicit encoder selection and media tests.
- [Forwarding](forwarding.md): recipient grammar, private IPC and lifecycle checks.
- [Native link installation](native-links-installation.md): OS registration, shared-domain
  fallback, association metadata and external deployment requirements.

## Develop Acheflow

- [Server device access](server-access.md): pairing, permissions, revocation,
  protected HTTP APIs and HTTPS/proxy requirements.

- [Architecture](architecture.md): packages, media/control flows and ownership.
- [Target project architecture](architecture.md#project-contracts-in-practice)
  and [extension design rules](extension-contract.md#target-project-contributions)
  describe the planned registries and access model. [ADR-005](decisions/005-project-access.md)
  explains why project access is independent of client modes.
- [Development](development.md): build commands, checks and documentation rules.
- [UI integration](ui.md): shared native/browser rendering, input and performance.
- [Extension contract v2](extension-contract.md): governing provider-neutral boundary.
- [Extension protocol reference](extensions.md) and [authoring guide](../extensions/README.md).
- [Client executor](client-executor.md): library integration, grants and supported operations.
- [ADR-002](decisions/002-client-execution-and-workspace-capabilities.md): earlier client-only
  credential ownership; [ADR-001](decisions/001-provider-authentication.md) records
  the superseded decision.
- [ADR-003](decisions/003-trusted-server-workspace.md): accepted target for shared
  workspaces, device access and trusted server execution; implementation is staged.

- [ADR-004](decisions/004-extension-client-server-ownership.md): client/server
  extension parts, independent device authorization and server-only shared chat;
  accepted target with migration tracked in the roadmap.

Documentation contains reusable configuration examples, not live registration
records or transcripts of test sessions. Obtain installed application versions,
current test results and environment-specific identifiers from the owning tools.
