# Architecture

Acheflow uses a shared Rust workspace for desktop/browser UI, a headless media and
logic server, and typed application contracts. Rust/WASM guests live in a separate
Cargo workspace under `extensions/`. One production executable selects desktop,
server or link dispatch without introducing provider-specific host code.

## Packages

| Package | Responsibility |
| --- | --- |
| `acheflow` | Production desktop/server entrypoint and recipient dispatch |
| `acheflow-ui` | Shared Dioxus components, CSS, native/browser rendering and local workspace UI |
| `acheflow-client` | Provider discovery, local authorization/runtime, credential handling, executor bridge and owned server lifecycle |
| `acheflow-server` | HTTP/RTMP listeners, SRT and capture workers, server logic, control and MCP adapters |
| `acheflow-camera` | macOS AVFoundation camera and microphone discovery and capture |
| `acheflow-launcher` | Bounded native activation, private per-recipient IPC and instance election |
| `acheflow-composition` | Shared scene geometry, CSS/WGSL composition, 3D viewports and GPU readback |
| `acheflow-media-api` | Workspace/scene/audio types, validation, media status and control DTOs |
| `acheflow-extension-api` | Versioned manifests, panels, events, forwarding and client execution contracts |
| `acheflow-control` | Provider-neutral interaction, analytics, metered guests and execution registry |

The older `acheflow-ui` and `acheflow-server` Cargo binaries are development
entrypoints into shared libraries. Distribution packages only the unified primary
executable, resources and native runtime libraries.

## Startup and native activation

The entrypoint validates arguments and selects an explicit mode before UI
initialization. `--server`, help and version do not construct a native event loop
or studio. On macOS an OS launch creates the AppKit event loop and installs the
main application's delegate first. Launch intent and incoming URLs select the
recipient; only client mode constructs the Dioxus tree, renderer, window and local
server manager. A server URL uses the same executable's server runtime with no UI.
Nondefault launches wait for their activation even if macOS delivers it after the
launch-completion notification; the wait has a bounded timeout. AppKit requests
for an untitled window or reopen use the same Show path and preserve an explicit
launch URL.

The delegate remains installed for warm scheme and supported HTTPS events.
Bounded background delivery keeps synchronous local IPC off the UI thread. Client
and server retain separate instance election and lifetimes; a missing recipient
can run as another process of the same executable. The macOS package needs no
separate event-helper executable. App termination cancels the in-process server
and joins its runtime before exit.

## Media production

```text
RTMP publisher -> source-token validation -> FLV demultiplexing
                                         -> native-resolution video decode
                                         -> independent audio-track decode
video -> shared GPU scene compositor -> RGB readback -> per-output FFmpeg -> RTMP
                                     -> JPEG snapshots -> desktop/browser previews
audio -> scene strips and stereo buses ----------------> per-output AAC
```

FFmpeg is a managed subprocess, not a library linked into the UI. Sources retain
native decoded dimensions; scene layout handles fit/crop/scaling. Each destination
owns its encoder/output lifetime. Audio mixes are scene-scoped and shared by
multiple destinations. Missing inputs become black/silent; output and decoder
queues are bounded. See [media path and limits](live-pipeline.md).

The scene editor and encoded output share scene definitions and GPU rendering.
The transient editor camera/guides are separate from the broadcast camera.
Viewport reuse does not duplicate audio. Final GPU-to-CPU readback remains required
before FFmpeg; zero-copy encoding is not implemented.

## Client, server and credentials

The server owns the applied workspace, public policy, domain rules, event history
and typed instructions. Extension guests own provider protocols and authorization.
A trusted server reactor runs enabled collectors independently of the desktop.
Pure server logic guests cannot perform provider I/O or request credentials.

```text
provider -> server collector -> normalized event -> shared feed -> authorized clients
server command -> authorized executor -> provider -> receipt
personal action -> originating device -> provider
```

Registration advertises live capabilities within saved grants. Personal sends
and moderation use a separate device account and require both Acheflow and
platform permission. Each host authorizes its own extension part.
See [the v2 contract](extension-contract.md), [client executor](client-executor.md)
and [ADR-002](decisions/002-client-execution-and-workspace-capabilities.md).

[Native credential storage](extension-authorization.md#storage-and-lifetime)
depends on the OS. Personal browser credentials remain in memory. Public client extension settings stay in `client_extensions` and are
excluded from server Apply/Start. RTMP stream keys are intentionally part of
workspace configuration and exports; provider/AI secrets are not.

## State and control

The native catalog is a local JSON file; browsers use origin-scoped localStorage.
Apply is separate from local save. The server restores the applied workspace,
identity and edit revision from its workspace file. Listener settings live in a
separate configuration file. Executors must register again after restart.
[Project journals](server-access.md) retain bounded history independently of
the workspace configuration.
[Persistence](settings-persistence.md) describes merge/conflict behavior.

HTTP UI commands and MCP call the same typed domain handlers. Revision, workspace,
capability and request-intent checks guard mutations. Retried local intents replay
retained results; uncertain external writes are not blindly resent. Cursor reads,
logs, queues, guest fuel/memory and provider payloads have explicit bounds.

The Studio API checks [device sessions and permissions](server-access.md)
even on loopback. Static assets, health and minimal discovery are public.
MCP uses separate authenticated loopback endpoints with Origin/Host checks.
RTMP source tokens authorize publishers; TLS is required where encryption is needed.

## UI and extension boundaries

Dioxus RSX, CSS, state and GPU widgets are shared across native and browser builds.
Blitz renders the component tree; the browser host is a WASM/WebGPU canvas, not a
second DOM-based application. Dependencies are pinned in Cargo manifests/lockfiles.
See [UI integration](ui.md) for input/rendering qualifications.

Provider URLs, scopes, protocol fields and subscription/retry policy live under
`extensions/`. Hosts render generic manifest/panel declarations and supply bounded
I/O, opaque handles and lifecycle checks. Duplicate installation IDs fail closed.
Adding a provider must not require editing production server/shared UI code.

Product direction and unfinished capabilities are tracked in one
[roadmap](roadmap.md), rather than implementation-session transcripts.

## Project registry and storage

The host registers project types through `services::Registry.projects`.
The shared Rust contract lives in [projects.rs](../crates/acheflow-media-api/src/projects.rs).
Registration takes the trusted package namespace, a versioned descriptor
and a validator. Descriptors declare required and optional CAP IDs, supported
operations and default settings and data with independent schema versions.
Registration rejects duplicate IDs, foreign namespaces and overlapping
requirements. Manifest loading belongs to EXT-01.

The authenticated `POST /api/projects` endpoint accepts a tagged
`ProjectAction`. Opening a document leaves the running media configuration
alone. Use the existing workspace import flow to apply it.

| Action | Behavior |
| --- | --- |
| `list` | Return installed descriptors and readable projects with current blockers and optional losses. |
| `create` | Supply a name and type ID. The creator needs server configuration and workspace management rights. Selecting another existing owner also requires access management. |
| `open` | Recheck membership, roles and device limits for the target ID. Viewers receive a redacted projection. A blocked project returns diagnostics without its payload. |
| `save` | Replace an inactive editable document at its current revision. Preserve its identity and type. Active edits use the workspace API. |
| `copy` | Create an independent ID and owner assignment. Leave executor grants, server integrations, channel permissions and other members behind. |
| `delete` | Require an explicit owner request, management rights and matching inactive revision. Retire the ID and remove its assignments and invitations. |

The private access store commits catalog documents and owner assignments
together within its 2 MiB limit. One media configuration can be active at
a time. The active store supplies the latest revision until the server saves
a snapshot back to the catalog before switching. Local Studio drafts stay
on the device. Creating, copying or deleting a local draft leaves server
records unchanged. Use **New project** to select Live or Relay. Live keeps
scenes and output profiles in the workspace. In Relay, **Save route preset
in project** records the first input protocol and destinations, including any
credentials in destination URLs. Protect project files accordingly. Publisher
keys and passphrases stay out of the preset.

Live requires `acheflow:live` and Relay requires `acheflow:relay`. Both can
offer Moderation when its service is ready and the device has the view and
chat permissions. Restoring a missing service or compatible type makes the
next open eligible without rewriting the document. For incompatible server
files follow the [fresh setup procedure](server-access.md).

## Project contracts in practice

The following sections define the target architecture. The preceding sections
describe the current implementation. [ADR-005](decisions/005-project-access.md)
records the access decision. The [extension design rules](extension-contract.md#target-project-contributions)
apply the same contracts to package authors.

### Two projects on one authority

Consider a local Studio server owned by Alice. Alice owns a Live project
and Bob owns a review board. Each is an active member of both projects.
Bob has Director in Live and Alice has Viewer on the board. Hosting the
same arrangement remotely requires separate pairing on that authority.

| Boundary | Built-in Live | Third-party review board |
| --- | --- | --- |
| Identity | One ProjectId with type `acheflow:live` | Another ProjectId with type `review:board`. Installing `notes` adds a view without creating another project. |
| Server | Composition service configuration and capture hardware mapping | Index provider installation and service configuration |
| Project | Scenes, named camera input and output profiles | Board data and selected review API and index versions |
| User and device | Bob's private filters follow his account. His phone and laptop retain independent view choices. | Alice's private filters use the board's ProjectId. Her device keeps its own panel layout. |
| Compatibility | Validate the Live data schema independently of the outer document and peer protocol. An unreadable project stays untouched. | Validate board data separately from the review package, service API and response schema. A failed service update preserves the working binding. |

[Registration examples](#example-registration-batches) show the minimal
definitions. The same type query resolves both projects. The host already
understands the project type and permission families, so adding
`review:board` and `review:inspect` needs no new enum variants. A manager
must explicitly grant inspection to the board's Viewer role. This grants
nothing in Live.

### Denied Live request

1. Bob calls publish directly from his phone. The server verifies his
   registration and Live membership, then resolves the operation against
   the target project. The publishing service is ready.
2. Assume Bob has the required server permission and his Director role
   grants project publishing. His phone's project allowlist contains only
   viewing. The [effective set](#scope-and-precedence) excludes publishing.
3. Reject the call before enqueueing work or contacting an output service.
   A visible control or a retry from the same phone cannot change the
   result. A laptop request gets its own check. An individual Live publish
   denial would block both devices.

### Missing review dependency

Extend the minimal `notes:queue` view with the required routed review API
from the [provider example](#worked-provider-selection). The review package
exports a read operation requiring `review:inspect`. The client renderer
calls it through the host. The server service requires an index and can
optionally use spelling support.

1. With no compatible index, report the path from queue to review service
   to index, including required and installed versions. Keep service and
   queue Blocked. Preserve the board, membership and settings. Live continues.
2. When a compatible index becomes ready, recheck the selected bindings
   and start the service before the queue. Missing spelling leaves the
   service Degraded. Alice can read only while her grant remains effective.
3. If the index disappears during use, withdraw affected bindings and cancel
   pending reads. Reject late events from the old generation. On recovery
   resolve fresh bindings and check access again. A grant revoked during
   the outage stays revoked even after the service returns.

## Project identities and ownership

Target contract for [Project architecture / ARCH-01](roadmap.md#1-architecture-and-contracts).
The current Workspace and network records above do not yet implement this model.
These are logical keys and constraints. Storage formats and authorization
precedence belong to later contracts.

### Keys and relationships

A Server is the authority for its own records. It creates a globally unique
opaque ServerId at initial setup and issues opaque, typed IDs within that
server. Persist all IDs across restarts and renames. Never reuse retired IDs.
Every reference below includes the same ServerId, even when implicit in a
local lookup. Reject unknown, wrong-kind or foreign references.

| Entity | Identity | Required relationships |
| --- | --- | --- |
| Server | ServerId | Exactly one active owner User on this server. Has one or more users and zero or more projects. |
| User | (ServerId, UserId) | One account on one server. Can own multiple projects, have zero or more devices and join zero or more projects. |
| Device | (ServerId, DeviceId) | One independently named registration bound permanently to one User. |
| Project | (ServerId, ProjectId) | One authoritative server, one type reference, one data schema version and exactly one owner User with active Membership in this project. |
| Membership | (ServerId, MembershipId) | One immutable pair of Project and User. At most one active membership per pair on a server. |

Names may repeat. Changing an endpoint, capability profile, project title,
role template or extension version leaves these keys intact. A workspace
file, session, invitation, hardware identifier or external provider account
cannot establish identity. The same installation can pair separately with
different accounts or servers. Each pairing has its own DeviceId.

Linked servers retain the originating keys on replicas. Resolve accounts
through an explicit verified link between qualified User keys (DIST-01).
[Account links](server-access.md#link-accounts-for-a-shared-project) are
directional and scoped to one project. The authenticated originating server
resolves the user and registration. The receiving server intersects the
result with the linked member’s permissions. Matching names or local IDs
confer no relationship. A replica references
the original project and its memberships. An independent copy gets new keys.

### Creation and access

1. Bootstrap the server and its first owner together. Local Studio uses a
   persistent local authority, initial user and paired device without an
   external server. Reopening uses those records. Connecting to a remote
   server requires its own account and pairing.
2. An authorized creator selects a project type and an active local user
   as owner. Commit the project and owner's membership together. Built-in
   and extension types use the same relationships. Missing dependencies
   can block opening a project while its identity, data and members survive.
3. Bind a paired session to its authenticated server, device and user.
   Resolve the user from the active registration on every protected
   operation. Reject a conflicting caller-supplied identity. Server grants
   and role assignments belong to the User. Project grants and roles belong
   to that user through the active Membership for the requested project.
   Device restrictions can only narrow access. Local execution consent
   remains independent.
4. Require active membership for project work, including through extension
   APIs. Server administration alone creates no membership. A client view
   cannot authorize an operation. Recheck affected sessions and subscriptions
   when a binding, grant or restriction changes.

### Ownership and lifecycle

Ownership is a protected reference. Editing or assigning an Owner role
template cannot transfer ownership. Server and project owners may differ.
Only the current owner can initiate transfer of that ownership, subject to
authorization and delegation limits. Validate the successor and replace the
reference atomically against the current owner. A project successor must
already be an active member. Transfer leaves ordinary role assignments
unchanged. Reject concurrent transfers based on a superseded owner.

- Reject removal or suspension of an owner until all affected ownerships
  have transferred. Likewise reject ending the current project owner's
  membership. Revoking a device leaves the owner's account intact.
- Revocation ends access for that device alone. Pairing again creates a
  fresh registration. Ending membership invalidates its assignments only.
  Rejoining creates a fresh MembershipId without earlier grants. Stale
  sessions or replicated updates cannot reactivate retired keys.
- Removing a user invalidates all their registrations and memberships.
  Explicit project deletion ends its memberships and leaves users, devices
  and other projects intact. Copying creates a new project with a new owner
  membership only. Never import access bindings from the source.
- On incompatible data, stop before writing and explain how to choose an
  empty location, bootstrap the owner, pair devices and recreate settings,
  projects and memberships manually. Never migrate, erase or overwrite the
  old data automatically.

### Worked identity checks

On a local server Alice owns Live and Bob owns an extension-defined
test project. Alice joins the test project as Viewer. Bob pairs a laptop
and a phone and joins Live as Director.

| Change or request | Expected outcome |
| --- | --- |
| Bob directs Live from a phone restricted to viewing | Denied. His laptop retains the Director assignment through the same membership. |
| Alice edits the test project using server ownership alone | Denied. Her Viewer membership supplies no edit grant. |
| Bob leaves Live and rejoins as Viewer | The old Director membership stays invalid. His test project ownership survives. |
| Bob tries to leave his test project | Blocked until he transfers ownership to an active member such as Alice. |
| The test extension disappears and returns | The same project and memberships remain available for reopening once requirements are met. |
| A second server presents the same local UserId as Alice | No membership resolves without a verified account link. |

## Server capabilities, project types, permissions and client views

Target contract for [Project architecture / ARCH-02](roadmap.md#1-architecture-and-contracts).
Today `ClientMode::permission()` maps a mode to a permission. In the target
model the server evaluates operations independently of how the client
presents them. The [identity rules](#project-identities-and-ownership) apply
to built-in and extension contributions alike.

| Concept | Question | Definition and runtime facts |
| --- | --- | --- |
| Server capability | Can this server provide a service now? | A service definition declares requirements. Each server reports configuration, current readiness and reasons for unavailability. |
| Project type | What work and data does this project support? | A type describes its schema, supported operations and mandatory and optional service requirements. Many projects can share one type with independent data and members. |
| Permission | May this actor perform this operation here? | A definition identifies a server or project scope. The server resolves effective access for the current user, device and target in that scope. New permissions start ungranted. |
| Client view | Which functions can this client present together? | A view declares its context, compatible types when applicable, required services, entry permissions and available actions. Each action can require additional checks. |

Use separate typed references for all four concepts. Matching display names
carry no implied relationship. A server profile only preselects service
settings. Registration alone neither starts a service nor grants a right.
The channel capabilities in the [extension contract](extension-contract.md)
describe provider operations and retain their own checks.

### Runtime service registry

The server builds `services::Registry` before serving requests. Trusted hosts
can register an installed package’s qualified service ID, dependencies and
implementation probes and pass the registry to `serve_registered`. Registration
does not enable the service or change any preset. The server validates the
selection and resolves readiness in dependency order. A running provider
reports readiness and active use independently. Server logic packages can register capabilities through
[manifest contributions](extension-contract.md#target-project-contributions).

[Runtime service settings](local-server.md#configuring-a-running-server)
control studio ingest, FFmpeg discovery, relay routes and moderation.
Client view preferences and device grants remain separate. The legacy
infrastructure-only entry point exposes its restricted network routes
without opening a studio store.

### Resolving a request

1. Resolve the authenticated actor and target on the server. For project
   work require active membership and resolve the stored type. Server-only
   operations such as configuring services need no selected project.
2. Resolve the operation from an active built-in or extension definition.
   It declares the applicable scope, supported targets, required services
   and permissions. Reject unknown operations and unresolved requirements.
   A caller cannot supply a weaker set of checks.
3. Require all applicable permissions, including device restrictions and
   any independent channel, platform or local consent checks. Check service
   readiness where the work executes. A configured but stopped service
   cannot satisfy a requirement. Recheck at execution and on changes to
   ongoing access. Apply the same rules to reads, commands, subscriptions
   and public APIs, including requests with no client view.
4. A missing mandatory service blocks running the project. Preserve the
   project and allow separately authorized inspection of its requirements.
   A missing optional service blocks only functions that depend on it.
   Report missing requirements only to actors allowed to inspect them.

### Selecting views

The client filters active view contributions by context, supported type,
available services and effective entry permissions. Filter each action
again using its own requirements. A permitted read-only view can remain
open without write controls. Revalidate a saved preference on open and
refresh on service, extension or access changes. Close invalid views and
subscriptions. If no view qualifies, show an explanation within the user's
access and allow a different selection. Never infer a grant from a visible
control or require a view to exist for an authorized API call.

### Contract examples

The names below illustrate relationships without fixing registry identifiers.

| Situation | Expected result |
| --- | --- |
| One server runs composition, relay and moderation | Live and Relay projects can coexist. Each can offer the same Moderation view when compatible. Switching views leaves project type and services unchanged. |
| A moderator can read chat but cannot publish | Chat opens on a compatible project. A direct publish request fails even when the publishing service is ready. |
| A linked node runs only moderation for a Live project running elsewhere | The node checks membership, chat rights and its moderation service. It needs no local compositor. The production node still checks Live requirements. |
| Optional moderation stops during Relay operation | Moderation subscriptions close. Relay continues if its own requirements hold. Restoring moderation adds no grants. |
| An extension registers a review project type using existing services, a review view and a project approval permission | The type needs no new server mode. A reviewer with read access can inspect items. Approval remains denied until granted and is checked again by the API. |
| Another extension adds a second review view | Both views can use the same authorized operations. Removing one leaves the type, other view and assignments intact. |

## Identifier namespaces and collisions

Target contract for [Project architecture / ARCH-03](roadmap.md#1-architecture-and-contracts).
These rules cover published definitions, including project types, capabilities,
permissions, role templates, views, actions and public APIs. They leave the
[opaque entity keys](#project-identities-and-ownership) and private package
fields separate. A role created from a template has its own identity.

### Names and owners

Use exactly one ASCII colon in `owner:key`. Match each component against
its entire pattern, with no case folding, trimming, decoding or normalization.

| Component | Target syntax | Authority |
| --- | --- | --- |
| Owner | `[a-z0-9][a-z0-9_-]{0,63}` | The host reserves `acheflow` for core definitions and `ui` for built-in presentation entries. Every extension, including a bundled one, uses its installed package ID. |
| Key | `[a-z0-9][a-z0-9_.-]{0,63}` | The owner assigns a stable local name. Dots are literal and confer no authority over other keys. |

Reject malformed input before lookup. Compare exact bytes. Derive ownership
from the trusted host registration or installed package binding. A manifest
claim alone cannot establish that binding. Reserve one package identity per
owner in each installation. On linked hosts verify the same package identity
before treating definitions as equivalent. Never use a label, path, version,
load order or matching name as evidence of ownership.

The [v2 entry contract](extension-contract.md) already uses package prefixes.
Its current validator accepts a wider alphabet, including uppercase letters.
The stricter grammar above applies to the target registries. A local field
such as a v2 permission toggle backing an entry creates no second definition.

### Definitions and references

A qualified name identifies one definition across all contribution kinds
and client and server parts of its owner. Store the expected kind with each
reference and check it on resolution. For permissions also verify the
declared scope. A different kind, scope or incompatible meaning needs a new
key. Keep package, API and schema versions separate from identity.

Declare a shared definition once. Other parts, runtime instances and
providers reference it. A reference can cross namespaces through a declared
dependency without acquiring ownership. For example, a package can attach
`review:queue` to the project type `acheflow:live` and require
`review:approve`. Another package can supply its own view for that type.
Several implementations may provide a common capability by referencing
its definition under distinct provider identities. Provider selection and
version compatibility are separate dependency checks.

### Collision handling

Validate a candidate change as a unit before publishing it. Check its own
declarations, active definitions and retained ownership records. Serialize
the final check and publication so concurrent installs cannot both claim
a name. Reject conflicting candidates together in an unordered batch.
On failure preserve the existing registry and report the qualified name,
reason, affected kinds and declaring packages to the administrator.

| Candidate | Expected result |
| --- | --- |
| Packages `review` and `notes` each define `queue` | Accept `review:queue` and `notes:queue` independently, even with identical labels. |
| Package `review` declares `acheflow:live`, `ui:studio` or `notes:queue` | Reject foreign ownership, even if the target is absent. |
| A second declaration of `review:queue` appears in the other part or as a permission | Reject the duplicate even if both declarations are identical. |
| A project type reference points to the view `review:queue` | Reject the kind mismatch. Never fall back to a short name. |
| A required reference is unresolved | Block activation of the dependent contribution. An optional reference only disables the dependent feature. |
| A different package claims a disabled package's ID | Reject the claim and keep its data and grants dormant. |

An authorized update of the same installed package may replace its own
compatible definitions atomically. Disabling or removing it withdraws live
definitions while retaining ownership and meaning for persisted references.
On reinstall require verified continuity before reconnecting stored data
or grants. If continuity cannot be established, leave them inaccessible.
Never recycle a retired name for an unrelated operation.

## Settings ownership and storage

Target contract for [Project architecture / ARCH-04](roadmap.md#1-architecture-and-contracts).
See [current persistence and export behavior](settings-persistence.md#where-settings-live)
for the existing format. In particular, current workspace JSON can contain
stream keys and passphrases. The export restrictions below apply to the
target format.

### Choosing the authoritative store

Give each setting one owner. Choose by what the change should affect.
A client editing a remote server setting writes to that server. A server
delivering a user's preferences still keeps them private to that account.
Use [qualified identities](#project-identities-and-ownership) for all keys.

| Scope and key | Authoritative store | Examples and propagation |
| --- | --- | --- |
| Server (ServerId) | Server configuration on that authority | Listener and public callback addresses, service configuration, installed server packages and server-wide defaults. Changes affect this server across projects. |
| Project (ServerId, ProjectId) | Project record on its authoritative server | Canvas, scenes, sources, audio routing, output profiles, relay routes, shared executor rules, enabled project extensions, shared channel bindings and type-specific settings. Authorized collaborators share the same revision. |
| User (ServerId, UserId) | Private account preferences on that server | Personal notification choices and default chat filters follow the user across paired devices. A project-specific personal filter adds ProjectId and requires active membership. |
| Local device (local client profile) | Native client storage or browser profile and origin | Language override, window layout, known endpoints, local server launch controls, drafts and local package installations stay on that client. Use system language when no override exists. |

Within device storage, partition account-specific values by ServerId, UserId
and DeviceId after pairing. Include ProjectId for the preferred view,
local source bindings, client extension settings, personal account selection
and client callback override for a project. Revalidate the preferred view
on open. Switching accounts or pairing again must never select another
registration's private values. Before pairing, keep drafts under a local
draft key. An endpoint is only a connection hint.

Separate shared intent from machine-specific bindings. For example, the
project stores a named camera input. The capture host maps it to local
hardware in its server configuration or paired device storage, keyed by
project and input. Copying the project requires a new mapping. Starting
a local server from Studio leaves its service settings under ServerId,
even when both processes run on one computer.

### Extension settings and protected state

- Each extension setting declares one scope and a stable key under its
  [package namespace](#identifier-namespaces-and-collisions). Include the
  part and binding identity when instances configure independently.
  Execution on the server alone does not make a project option global.
  Reject undeclared scopes and writes to another owner's record.
- Store provider credentials, stream keys and passphrases in protected
  storage on the executing host. Keep server and personal credentials
  separate as required by [ADR-004](decisions/004-extension-client-server-ownership.md).
  Bind secret slots to their owning context and purpose, including project,
  extension and account where applicable. Browser personal credentials
  remain in memory. Ordinary settings reads and exports omit secret values
  and usable credential handles.
- Memberships, role assignments, device restrictions and revocations are
  authoritative access records. Device consent stays local and independently
  revocable. Preferences, imported settings and cached views cannot supply
  any of these decisions. Keep runtime readiness and sessions out of durable
  configuration.

### Save, reopen and copy

Apply a change only to its declared scope. Validate identity, access and
schema there. Compare revisions per record and reject stale writes without
replacing newer settings. A local draft or cached snapshot cannot silently
become authoritative on reconnect. Explicit project apply sends only
project fields. Saving a user preference leaves the project revision intact.

Use declared defaults for absent values. A server default used to seed a
new project becomes an independent project value at creation. Changing
that default leaves existing projects unchanged. Never search another
scope for a same-named key. Preserve unavailable extension data under its
original owner without executing it or exposing it to a replacement.

| Scenario | Expected result |
| --- | --- |
| Same user opens a project on a second device | Shared scenes and personal filters follow. View choice, local account, hardware bindings and execution consent must be selected independently. |
| Another member opens the same project | Shared output settings match. Private filters and credentials remain isolated. |
| Studio reopens offline with its local authority | Local server, project, user and client records retain distinct keys. A disconnected remote draft stays local until explicitly applied. |
| Copy or export a project to another server | Transfer only portable project data, schema and dependency references. Allocate fresh destination identities and owner membership on creation. Rebind accounts, hardware and secrets before use. |
| A project is removed or membership ends | Stop access through scoped preferences and caches. Preserve unrelated projects, accounts and device settings. Never erase incompatible local data automatically. |

## Effective permissions and revocation

Target contract for [Project architecture / ARCH-05](roadmap.md#1-architecture-and-contracts).
The current Registry resolves server assignments and the optional assignment
for the single Studio project independently. It combines active role and
individual grants, removes denials and applies the [device ceiling and exclusions](server-access.md#manage-users-and-device-limits).
Sessions expose the combined result using distinct scoped IDs. Multiple
project memberships and centralized authorization remain in ACL-11 and ACL-12.
The target server derives
access for the authenticated [user and device](#project-identities-and-ownership)
on each operation. Apply the same decision to local and remote clients,
extensions, direct APIs, reads, commands and subscriptions.

### Scope and precedence

Resolve the operation and its requirements on the executing server. Reject
unknown operations, missing definitions, invalid sessions, disabled users
and revoked or mismatched devices before granting access. Use the current
[permission definition](#identifier-namespaces-and-collisions) to select
exactly one assignment source per requirement.

| Scope | Assignment source | Boundary |
| --- | --- | --- |
| Server | User on the target server | Applies only to that server. Server administration confers no project membership. |
| Project | Active membership of that user in the target project | Applies only to this membership. Require it for all project work, even when an operation also requires server rights. |

A role is an editable set of explicit permission grants in one scope.
Assignments reference the current role. Creating a role from a template
copies its contents once. Changing the template leaves existing roles alone.
New permissions start ungranted, including for administrators. Bootstrap
assigns explicit initial grants. Ownership remains a separate condition for
protected operations and supplies no automatic bypass.

For each exact scope and target compute the following sets from one
consistent authorization snapshot.

```text
granted   = union(all assigned role grants) ∪ individual grants
eligible  = (granted ∩ active permissions) − individual denials
effective = (eligible ∩ device ceiling) − device exclusions
```

An explicitly unrestricted device ceiling admits all active permissions
in that scope. An empty allowlist admits none. Missing or unreadable policy
fails closed. Never combine ceilings from different devices. Denials win
over every source of grants, independent of assignment order. Removing a
grant leaves other sources intact. Removing a denial exposes only remaining
eligible grants. Unavailable definitions keep dormant assignments subject
to the original identity and compatibility checks.

Require **every** declared permission in its own effective set. Evaluate
each affected project independently for multi-target operations. Reject
the entire operation if any required check fails. For example, publishing
may require server use of an output service and project publishing rights.
Permission to configure that service cannot satisfy either requirement.
Also enforce [operation requirements](#resolving-a-request), including
service readiness, channel grants, platform rights and device consent where
applicable. A successful UI query carries no authority for a later request.

### Changing authority

Require the applicable management permission. Validate the proposed change
against the actor's current effective rights in the same scope before
committing it. Never let a change authorize itself. Check all rights conveyed
by an assignment, including those temporarily masked by a recipient's device
limits or denials. Check role edits across all assignees, removal of denials,
relaxed device limits and pending invitations for newly enabled rights.
Reject delegation beyond the actor's authority. Recheck the issuer when an
invitation is redeemed. Preserve the ownership and transfer invariants.

Commit a policy change with a new authorization revision and an audit record
of actor, device, target, scope, change and outcome. Record rejected
administrative attempts without advancing policy. Keep credentials and
payloads out of audit records. Return a safe denial reason without revealing
inaccessible resources.

### Revocation during use

- Invalidate affected cached decisions at commit. Re-evaluate active sessions,
  subscriptions and running work immediately. Stop unauthorized delivery and
  cancel affected ongoing work without waiting for a reconnect. Keep unrelated
  access live. Device revocation terminates that registration's sessions.
  Ending membership invalidates its project access on every device.
- Order authorization against revocation at the point of effect. Recheck
  queued commands, retries and buffered deliveries before dispatch. If the
  revision changed, resolve current rights again. Discard pending work tied
  to a retired session or membership. Revocation cannot retract data already
  delivered or undo an external effect already dispatched.
- A linked executor must establish current authority before acting. Stop
  dependent work if a partition prevents verification. On reconnect obtain
  current policy before resuming. Reject stale updates and never resurrect
  a retired binding. Independent local authority remains usable offline.

### Decision examples

| Change or request | Expected outcome |
| --- | --- |
| Alice has two roles granting chat read in Live and only Viewer in Relay | Removing one Live role keeps chat read through the other. Relay rights do not change. |
| Alice also has a direct Live publish grant and an explicit publish denial | A direct publish call fails even on an unrestricted device. Removing the denial still requires all server and external checks. |
| Bob can publish in Live from a laptop. His phone allows only viewing | The phone cannot borrow laptop access. An unrestricted phone would still need Bob's own grants. |
| A manager lacking publish adds it to an assigned role | Reject the whole edit even if the recipient currently uses a restricted device. |
| Bob loses his last chat read grant while subscribed | Stop the feed and discard undelivered messages. A later retry must pass a fresh check. |
| A linked node loses contact while holding a queued publish command | Withhold dispatch. If membership ended during the outage, discard the command even after rejoining. |

## Common contribution registration

Target contract for [Project architecture / ARCH-06](roadmap.md#1-architecture-and-contracts).
Built-in descriptors and extension manifest declarations enter the same
validation and lookup path. The examples below describe logical records.
The [v2 contributions array](extension-contract.md#target-project-contributions) implements these families for server logic and binds surfaces to existing workspace entries.

### Registration inputs

The host supplies the owner binding, package or built-in release, declaring
part, execution context and activation generation. A guest cannot choose
these trusted values. Submit a batch of definitions and bindings for that
owner. A definition has four required fields.

| Field | Contract |
| --- | --- |
| `id` | Stable [qualified name](#identifier-namespaces-and-collisions) owned by the submitter. |
| `kind` | Host-supported descriptor family. Selects validation and the permitted operations on this definition. |
| `schema_version` | Positive, supported descriptor schema version for that family. |
| `spec` | Kind-specific public data. Each reference carries an expected kind, either explicitly or through its field schema. |

A display label or translation key is optional. Fall back to the qualified
name. Keep secrets, live handles, user assignments and readiness out of
definitions. The following table describes the minimum information a family
must convey, allowing empty lists where no such requirement applies.

| Family | Information |
| --- | --- |
| Project type | Data schema version, required and optional capabilities, settings and supported operations. |
| Capability and implementation | Define the service contract once. Each implementation references it and identifies its own provider and requirements. |
| Permission and role template | A permission declares one scope. A template lists same-scope permission references and creates no assignments. |
| Setting | Owner scope, value schema, validation and default policy under [settings ownership](#settings-ownership-and-storage). |
| View, tab or panel | Attachment context, compatible targets, entry permissions, required capabilities and client renderer binding. |
| Operation or action | Target and scope, input and result schemas, required permissions and capabilities, execution binding. |
| Public API | Independent service version and references to mediated operations. Exposing a method adds no authority. |

Bindings associate an implementation with an owner-local handler or renderer
in the correct part. Resolve them against host-known built-ins or the
declaring guest's supported interface. Never accept arbitrary host function
names. Adding an instance of a supported family requires only data and the
owner's implementation. A new family requires explicit host support.

### Publication and consumption

1. Stage the complete batch privately. Validate supported schemas, ownership,
   binding compatibility and collisions before resolving references so
   declaration order is irrelevant. Resolve against the candidate snapshot,
   including declared dependencies. Apply the [collision rules](#collision-handling)
   to optional and required references. Reject invalid batches without
   exposing partial changes. Return the failing ID, field and reason.
2. Publish validated catalog metadata atomically with a registry revision.
   Distinguish discoverable definitions from active bindings. Installation
   alone cannot start publishing events, assign roles or authorize calls.
   Only enabled live instances can publish effects.
3. Consumers list by kind and context or resolve an exact ID and expected
   kind in one snapshot. Return the revision, authorized public descriptors
   and availability reasons. On revision change refresh dependent selections.
   An unavailable definition can explain saved data without becoming callable.
4. Dispatch by resolved identity and current binding generation. Reject
   stale invocations and late effects after withdrawal or replacement.
   Enforce [effective permissions](#effective-permissions-and-revocation)
   at execution. A custom permission may gate the owner's operation but
   cannot replace a core or platform check on a requested effect. Treat
   v2 entry toggles as configuration only for this purpose.
5. Withdraw only the departing owner's bindings and contributions. Recheck
   dependents and preserve dormant data and assignments. Consumers must
   never retain a callable endpoint from an earlier snapshot.

### Example registration batches

Each array represents one owner. These illustrative project types have
no settings or operations of their own. The Live fragment assumes an
existing core composition capability. The review package declares no
media dependency.

```json
[
  {"id":"acheflow:live","kind":"project_type","schema_version":1,
   "spec":{"data_schema_version":1,"required":["acheflow:composition"],"optional":[],"settings":[],"operations":[]}}
]
```

```json
[
  {"id":"review:board","kind":"project_type","schema_version":1,
   "spec":{"data_schema_version":1,"required":[],"optional":[],"settings":[],"operations":[]}},
  {"id":"review:inspect","kind":"permission","schema_version":1,
   "spec":{"scope":"project"}}
]
```

A separate package declares a required dependency on `review` and supplies
a client renderer named `queue`. Its view references the existing project
type and permission. It never writes to the other package's descriptor.

```json
[
  {"id":"notes:queue","kind":"view","schema_version":1,
   "spec":{"context":"project","targets":["review:board"],"permissions":["review:inspect"],"required":[],"renderer":"queue"}}
]
```

Both types appear through the same project type query without adding a
type or permission enum variant. The permission appears in the project
role editor initially ungranted. A member needs that permission to enter
the view. Removing `notes` leaves the board and permission intact. Removing
`review` first makes the dependent view unavailable. Substituting
`review:inspect` as a view target fails validation even though the ID exists.

## Component dependencies and execution contexts

Target model for [Project architecture / ARCH-07](roadmap.md#5-extension-dependencies).
Stage 5 implements resolution. The [registration contract](#common-contribution-registration)
describes which definitions exist. A dependency graph answers which
implementations can run together for a particular request to activate them.

### Nodes and contexts

A component is an independently activatable built-in or package part,
including a service or library with no view. A graph node identifies the
owner, component, selected release, execution side, host and activation
scope. Multiple contributions can share a node. One package's client and
server parts occupy separate nodes even on one computer.

| Context dimension | Resolution rule |
| --- | --- |
| Host and side | Use the selected server authority or the specific client registration. Local Studio retains both boundaries. Never substitute another side because its package is installed. |
| Scope | A host-wide component can serve several projects if its contract allows sharing. A project instance requires the exact qualified ProjectId. A host-wide consumer cannot bind implicitly to one project's private provider. |
| Personal binding | Include the user and device for personal execution. Keep accounts, secrets and consent on that device. Never borrow another user's instance. |
| Route | Default to the same host and side. Crossing to a server or linked node requires an explicit supported service route and a verified target in the project context. Libraries execute on the consuming side. |

Separate the stable provider selection from the live binding. At dispatch
resolve the current host, instance, generation and operation from trusted
discovery. Reject expired or superseded bindings. Host-mediated calls validate
the declared interface, bound inputs and outputs, isolate guest memory and
enforce [current authority](#effective-permissions-and-revocation) at the
executor. A dependency neither delegates the provider's privileges nor
makes private guest functions callable.

### Current execution boundary

The [v2 dependency contract](extension-contract.md#runtime-dependencies)
resolves one installed release per package on each host. Server logic uses
the active project and live guest generations. Local native provider libraries
use the client installation and project-local device settings. Project files
carry exact feature bindings in extension settings. Older documents default
to empty maps. No live instance identifier is a saved grant. The callable
interface supports isolated stateless JSON requests on the same host.
Cross-host service routing and shared stateful services are outside this ABI.

### Dependency declarations

Each edge points from consumer to provider. Declare the consuming component
or feature, target, required or optional status, version constraints and
execution context. A conflict excludes a combination in the stated context
and creates no startup edge.

| Target | Match |
| --- | --- |
| Named package part | Exact owner and part with a release satisfying the declared SemVer range. A different package cannot substitute. |
| Capability | A registered implementation of the exact capability with a compatible contract. Several owners can implement it. |
| Public service API | Exact exported interface with a compatible API version. Check any package constraint separately. |

A provider advertises its implementation ID, supplied contracts and versions,
execution contexts and own dependencies. A package version alone cannot
prove API compatibility. Unknown versions cannot satisfy version bounds.
A reference to catalog metadata alone creates no execution dependency.
Declare the runtime edge when a consumer needs a live service.

### Resolving a project

1. Start from the requested components and project requirements. Expand
   required dependencies transitively against one catalog snapshot.
   Intersect constraints on each shared selection, including those from
   already active projects sharing that instance. Different contexts may
   resolve independently only where the host supports isolation.
2. Filter by identity, execution context, route and all applicable versions.
   Check conflicts in both directions. Consider alternative providers when
   a candidate's own dependencies are unsatisfied. Reject cyclic activation
   paths, including self-dependencies. A valid plan must satisfy the entire
   required graph.
3. Honor an explicit provider selection. Preserve a valid recorded selection
   on reopen. For a new unbound requirement choose the sole viable provider.
   If several remain, request a selection and show their differences.
   Never silently replace a recorded provider. Resolve optional branches
   after required ones. Drop a failing or ambiguous optional branch and
   explain which feature is unavailable without changing required bindings.
4. Save the selected provider IDs, exact releases, interface versions,
   contexts and edges per project. Keep device-private selections in the
   corresponding local partition. Revalidate on reopen and on catalog
   changes. Never persist runtime generations as proof of availability.
5. Preflight changes against affected projects before publication. Report
   the dependency path, requested and available versions, context, reason
   and affected consumers. Allow an incomplete installation to stay inactive.
   Reject an incompatible update before disturbing the working graph.
   Warn before disabling or removing a provider in use.
6. Start providers before consumers and require readiness before dispatch.
   Stop affected consumers before providers. Keep shared providers running
   for remaining consumers. A compatible installed provider may still fail
   readiness. See [component lifecycle](#component-lifecycle-and-dependency-loss).

### Worked provider selection

In one project, a client review panel calls a server service through an
explicit route. The service needs a local indexing capability. The ranges
below use inclusive lower bounds and exclusive upper bounds.

| Consumer | Target | Context | Constraint |
| --- | --- | --- | --- |
| Panel | Required review API | Project server | API ≥ 2.0.0 and < 3.0.0 |
| Review service | Required index capability | Same server and project | Contract ≥ 1.0.0 and < 2.0.0 |
| Review service | Optional spelling library | Same server and project | Package ≥ 4.0.0 and < 5.0.0 |

A review service at package 5.0.0 exporting API 2.1.0 qualifies. Of two
server indexes exporting 1.2.0 and 2.0.0, only the first qualifies. A client
index at 1.3.0 cannot substitute. Start the first index, then the service,
then the panel. Missing spelling support affects only spelling.

If the first index now requires the review service, report the cycle
through the service and index. A compatible independent index can satisfy
a fresh selection. For a saved selection show that alternative for explicit
rebinding. An update exporting only API 3.0.0 fails preflight for the
existing panel. Even with the original graph ready, a user without the
project permission cannot query the service.

## Independent contract versions

Target contract for [Project architecture / ARCH-08](roadmap.md#1-architecture-and-contracts).
Identify each compatibility check by contract family, stable owner and
contract ID. Add the operation and direction for request, response and event
schemas. Equal numbers on unrelated contracts imply nothing. Keep versions
out of [registry names](#identifier-namespaces-and-collisions).

### Version boundaries

| Boundary | Version and authority | Compatibility check |
| --- | --- | --- |
| Application and extension releases | Independent SemVer releases chosen by each publisher | Apply explicit package constraints during [dependency resolution](#resolving-a-project). A release number alone proves no interface or data compatibility. |
| Wire protocol | Positive integer per protocol family, such as readiness, peer messages, discovery or remote chat | Both endpoints must support the selected revision of that family before exchanging its payloads. |
| Host and guest | Separate positive integers for the guest ABI, manifest parts format and execution protocol | Check each applicable declaration against host support before loading or dispatching a part. An extension's public service version cannot satisfy an ABI requirement. |
| Public API or capability contract | Independent SemVer per exported interface, including host and extension services | The offered version must satisfy all consumer ranges for that binding. Check the actual operation schemas separately. |
| Registration and operation schemas | Positive integer per descriptor family or operation payload | Validate the descriptor before publication. Validate each payload against the exact selected schema before use. |
| Persistent data | Positive integer per storage format and owner | Check the outer document, project type data, settings and extension-owned subdocuments independently. Persist the qualified type ID alongside its data schema version. |

Publish a new package release when distributing changed code. Leave unchanged
contracts at their existing versions. For a stable public interface, raise
the major version for incompatible behavior, the minor for compatible
additions and the patch for compatible fixes. For pre-1.0 interfaces require
explicit consumer ranges. Never infer support for a new minor release.
An incompatible payload change also breaks an API promising the old payload
unless that payload remains supported.

For integer revisions, increment the affected contract when its encoding,
required fields or interpretation change. An optional addition can retain
the revision only if existing readers explicitly tolerate it and absence
preserves the previous semantics. Never reuse a revision for a different
layout. Changing a display label alone needs no schema bump.

### Checking compatibility

1. Read bounded version metadata before interpreting the body. Reject
   missing mandatory, malformed or unsupported versions. An unversioned
   package cannot meet a release constraint. Never substitute the application
   version, a sibling part's version or a default revision.
2. Where peers advertise supported protocol revisions, select the highest
   common revision for that family and bind it to the session. For a fixed
   envelope require exact support. With no common revision, stop that
   exchange. Never retry by silently dropping checks or fields.
3. Validate providers and consumers together before activation or replacement.
   Record the exact selected package and interface versions and relevant
   schema revisions with the project dependency selection. Recheck them on
   reopen, reconnect and replacement. Validate responses and events as well
   as requests. A matching version never supplies authorization.
4. Reject a change that would invalidate an active required binding before
   replacing it. Isolate unsupported optional features. Report the affected
   contract, required and offered versions, owner and dependent path without
   including payloads or credentials.
5. On an unsupported stored schema, preserve the original bytes. Block writes
   that would rewrite or discard unreadable data, including automatic saves.
   An isolated optional component may remain dormant only if its data can
   be preserved intact. Explain how to select a compatible provider or create
   a separate empty location and recreate records manually. The clean start
   requires no legacy readers, automatic conversion or deletion.

### Compatibility examples

These are illustrative versions for independent checks. All other
requirements in each row are assumed satisfied.

| Scenario | Required | Offered | Result |
| --- | --- | --- | --- |
| Live peer protocol | 2 or 3 | 1 or 2 | Select 2, regardless of the Studio release. |
| Live project data | 2 | 3 | Refuse to rewrite the project even if its outer document is readable. |
| Review package | ≥ 5.0.0 and < 6.0.0 | 5.1.0 | Accept the release constraint only. |
| Review API in that package | ≥ 2.0.0 and < 3.0.0 | 3.0.0 | Reject the replacement despite the compatible package release. |
| Review response schema | 1 | 2 | Reject the response even if the request schema matched. |
| Review manifest parts | 1 | 2 | Reject loading even if the guest ABI matches. |

## Component lifecycle and dependency loss

Target contract for [Project architecture / ARCH-09](roadmap.md#1-architecture-and-contracts).
Track desired activation separately from observed state for each
[component in its execution context](#nodes-and-contexts). Installing a
package makes metadata discoverable. Enabling a component requests activation.
Neither action guarantees readiness. A disabled component stays disabled
across restarts and dependency recovery.

### State transitions

The executing host serializes transitions for each instance. Report state,
reason, affected features, dependency path and available recovery action
to authorized observers. Keep secrets out of diagnostics.

| State | Meaning | Next states |
| --- | --- | --- |
| Inactive | Installed without an activation request. No live bindings. | Blocked, Starting, Removed |
| Blocked | Requested but a prerequisite is missing, incompatible or unauthorized. | Starting, Inactive |
| Starting | A fresh generation is initializing against validated bindings. No public dispatch yet. | Ready, Degraded, Stopping |
| Ready | All selected functions are available. | Degraded, Stopping |
| Degraded | Required dependencies are ready. Only affected optional functions are unavailable. | Ready, Stopping |
| Stopping | Admission is closed and the retiring generation is being cleaned up. | Inactive, Blocked, Failed |
| Failed | Startup, execution or cleanup failed. No live authority remains. | Starting, Blocked, Inactive |
| Removed | Installation is absent. Retained data has no active bindings. | Inactive |

A new installation enters Inactive. Reinstallation from Removed must verify
[ownership continuity](#collision-handling) before reusing saved records.
Disable a running component before removal. From Blocked or Failed, clearing
the activation request returns it to Inactive once cleanup is complete.
Only Ready and Degraded can accept work or publish, and only for currently
available functions with valid bindings and authorization.

### Activation and shutdown

- Resolve the graph and check [compatibility](#checking-compatibility) before
  starting providers in dependency order. A consumer waits for actual
  provider readiness. Publish its bindings together only after initialization
  succeeds and the host rechecks the requested state and dependency generations.
  A concurrent disable or loss wins over a late startup completion.
- On startup failure or timeout, enter Stopping and release partially acquired
  resources. Stop providers started solely for this attempt if no other
  consumer or independent activation still needs them. Preserve the last
  working graph when replacement fails preflight.
- For planned shutdown, close admission to the affected graph before stopping
  consumers in reverse dependency order. Invalidate retiring generations,
  withdraw operations, values, subscriptions and publishers, cancel tasks
  and release resources. Bound cleanup time. On timeout isolate the failed
  instance and prevent restart until exclusive resources are released.
  Repeated stop requests must be safe.

### Loss and recovery

| Event | Required response |
| --- | --- |
| Required provider crashes, loses its lease or becomes unreachable | Immediately invalidate its binding. Stop affected consumers through required edges until they reach Blocked. Report the missing path. Independent branches continue. |
| Optional provider disappears | Withdraw only dependent functions and their work. Keep the consumer Degraded while its required functions remain usable. Propagate loss to consumers of those specific functions. |
| Permission, account or local consent is withdrawn | Revoke affected access immediately. If the component itself needs that authority, stop it and block until restored. One user's denial alone cannot stop a shared service for everyone. |
| Project switch, disable or removal | Retire the affected context. Preserve other projects and shared providers still in use. Keep stored settings, project data and dormant assignments under their original owners. |
| Connectivity or a provider returns | Revalidate selection, current authority, compatibility and readiness before rebinding. Restoring an optional function requires a fresh binding. Return to Ready only when all selected functions work. |

Retry transient failures only while activation remains requested, with
bounded backoff and a retry limit. After exhaustion expose a manual retry.
Wait for changed prerequisites on missing credentials, incompatible versions
or missing dependencies. Never silently change provider or execution side.
Rebuild required paths from providers outward. A restarted instance receives
a new generation. Restoring service readiness alone cannot replay a user
command or restart an external broadcast.

### Work crossing a transition

Check the current binding generation and [access decision](#revocation-during-use)
at dispatch and before accepting results or events. Reject stale publications,
including buffered events after reconnect. Mark undispatched work cancelled.
If an external effect may already have occurred, retain its receipt and mark
the outcome unknown until reconciled. Never automatically resend it. Preserve
confirmed outcomes for duplicate requests.

In the [review example](#worked-provider-selection), losing spelling disables
only spelling. Losing the required index blocks both review service and panel.
After the index returns, start the service before the panel. If spelling is
still absent, the service stays Degraded and the panel can use its unaffected
API. A panel disabled during the outage stays Inactive.
