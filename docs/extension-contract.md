# Extension contract v2: provider-neutral host

Status: accepted; the governing contract for client integrations and server logic.

Credential ownership targets [ADR-004](decisions/004-extension-client-server-ownership.md),
which refines [ADR-003](decisions/003-trusted-server-workspace.md). Part selection
and separate runtime authority are implemented, including authorized ZIP install,
server-only shared collection, direct device actions and host-specific settings.
Final real-device qualification is tracked by SHARED-08 in
[the roadmap](roadmap.md#shared-server-workspace). Connecting or enabling a client
never implicitly transfers credentials.

## Target project contributions

Server logic parts can now declare a `contributions` array alongside
[workspace entries](#registering-workspace-entries). The package must have a
SemVer release. Legacy packages without a release can only attach local
views, tabs or panels to Live and Relay without additional requirements.
Each of up to 64 definitions has a unique qualified `id`,
`schema_version: 1` and a typed `spec`. The host supplies the owner and live
generation. The SDK exports `guest_sdk::contributions::{Definition, Spec, Schema}`.

For example, a project provider can include these two definitions in its
server part. Other types can share the same package and capability.

```json
[
  {"id":"review:index","schema_version":1,"spec":{"kind":"capability","requires":[]}},
  {"id":"review:board","schema_version":1,"spec":{"kind":"project_type",
    "settings":{"version":1,"defaults":{"compact":false}},
    "data":{"version":1,"defaults":{"title":""}},
    "optional":["review:index"]}}
]
```

| Spec kind | Fields and behavior |
| --- | --- |
| `project_type` | `settings` and `data` are independent schemas. Optional lists `required` and `optional` reference services. `operations` references the type's action definitions. |
| `capability` | `requires` lists service IDs. Server configuration selects the service. Readiness also requires a live guest. |
| `permission` | `scope` is `server` or `project`. No project type is required. |
| `role` | `name`, `scope` and `grants` describe a copyable template using this owner's same-scope permissions. |
| `settings` | `target` identifies the project type. Store a JSON string matching `schema` under the definition ID in that package's project config. |
| `entry` | `target` identifies the type. Set `surface` to `view`, `tab`, `panel` or `action`. Bind `entry` to a local section/mode or, for actions, a command/action. List additional `permissions` and service IDs in `requires`. |

A schema has a positive `version` and a closed `defaults` object. All keys
are required and retain the default's JSON scalar type (string, number or
boolean). A type owner receives its own `project` document on guest input.
An augmenter receives its own `project_settings` keyed by definition ID.
For a foreign target such as `review:board`, declare a
[runtime dependency](#runtime-dependencies) with `target.package` set to
`review` and a compatible release range. Built-in targets `acheflow:live`
and `acheflow:relay` require no package dependency.

Authenticated clients read `GET /api/access/contributions` for `revision`,
`project_id`, `effective_permissions` after device limits and a
`contributions` list. Each row has an owner, release, definition, active
flag and nullable generation. Match the target and check permissions and
service availability before presenting an active entry. Refresh on project,
permission or lifecycle changes. A revision describes the catalog only.
The editor obtains active ACL definitions and templates from the access
directory. Saved assignments remain dormant during loss of the owner.
See [Projects and views](server-access.md#projects-and-views) for selection rules.

1. Declare each type, permission, service and view once under the
   [package namespace](architecture.md#identifier-namespaces-and-collisions).
   Use [typed references](architecture.md#common-contribution-registration)
   to augment another owner's type. Declare the dependency explicitly.
   The host validates the whole batch before publishing any part.
2. Declare a [storage scope](architecture.md#settings-ownership-and-storage)
   for each setting. Keep shared project options separate from personal
   device bindings. Keep credentials on the executing host. A configuration
   toggle cannot assign a server or project permission.
3. Describe [dependencies and execution contexts](architecture.md#component-dependencies-and-execution-contexts)
   per feature. Distinguish references used for discovery from services
   needed at runtime. Publish [interface and schema versions](architecture.md#independent-contract-versions)
   independently of the package release.
4. Declare the permissions required to enter a view and to call each
   operation. The executor checks [current access](architecture.md#effective-permissions-and-revocation)
   on every call, including calls without a view. A package permission
   cannot authorize a privileged host effect or replace a channel grant.
5. Bind publishers and subscriptions to a live generation. Follow the
   [withdrawal and recovery rules](architecture.md#component-lifecycle-and-dependency-loss)
   when a provider disappears. Stop affected work, keep unrelated functions
   running and reject late results. Revalidate before resuming.

See the [denied publish request](architecture.md#denied-live-request) and
[missing index example](architecture.md#missing-review-dependency) for the
resulting behavior.

## Run the counter project

The [counter manifest](../extensions/examples/counter/manifest.json) and
[SDK guest](../extensions/examples/counter/src/lib.rs) add a project type,
a settings schema, a project permission and a read-only view. The guest
reads the panel title from project settings and displays the count from
project data. Its startup dependency requires a running `sample` package
compatible with `^0.1`. The example lives outside the bundled catalog.

From the repository root, after fetching both Cargo workspaces, build a ZIP
in a new directory.

```sh
python3 extensions/build.py
example_dir=$(mktemp -d)
python3 extensions/package.py extensions/examples/counter --output "$example_dir/counter.zip"
```

On an isolated Full Studio server with Sample extension installed, use
[Server package installation](extensions.md) to review, install and allow
the ZIP. Activate a Live project. Enable Sample extension before Counter
project. Create a saved `counter:board` and check its initial settings
`{"title":"Project actions"}`. Disable Counter project and then Sample extension
before switching the active project. Enable both again in dependency order.
With the local owner credential, use **Owner grant** for `counter:read`
on this project before assigning it to members. The owner has no implicit
right to delegate custom permissions. Stopping Sample first should be rejected.

For a repeatable HTTP check on macOS, run these commands after building guests.
The script starts temporary loopback servers, verifies the panel and view
generation across restart and measures four service selections. It uses
the standalone debug binary and requires Python 3 and `ps`.

```sh
cargo build --locked -p acheflow-server
python3 crates/acheflow-server/tests/qualify.py
```

## Runtime dependencies

Declare `dependencies` on each selected part, or at the root of a single-module
manifest. A package that declares dependencies or exports needs a SemVer
`version`. The client and server resolve their own catalogs independently.
The following fragment belongs to a consumer with the `service_call` effect.

```json
{
  "dependencies": {
    "requires": {
      "lookup": {
        "target": {
          "package": "example-index",
          "release": ">=1.2.0, <2",
          "capability": "example.lookup",
          "api": "^3"
        }
      },
      "preview": {
        "optional": true,
        "target": {"capability": "example.preview", "api": "^1"}
      }
    },
    "conflicts": [{"package": "example-legacy", "release": "<2"}]
  }
}
```

Omit `package` to accept another implementation. Omit both `capability`
and `api` for a named startup dependency without a callable interface.
The host uses Rust SemVer requirements. An ambiguous required feature needs
a selection. Set the package explicitly or supply the feature binding in
the project's extension settings. A binding records `provider`, `release`,
`capability`, `api` and `host`. Reopening checks exact versions. To change
a recorded choice, review and replace that binding with the project settings.
Optional failures leave the feature out of the guest's `dependencies` map.

An example headless provider declares the following fields.

```json
{
  "capabilities": ["service_reply"],
  "dependencies": {
    "exports": {
      "example.lookup": {"version": "3.1.0", "callers": ["example-consumer"]}
    }
  }
}
```

A consumer emits `{"type":"service_call","feature":"lookup","value":"key"}`.
The host selects the interface from the binding, checks the caller list and
invokes a fresh provider instance with a `service` input carrying `caller`,
`capability`, `version` and `value`. Return one `service_reply` with a
`value`. The consumer receives `service_result` with the feature and value.
Each value is limited to 64 KiB of JSON. The service instance receives no
account, settings, storage, network access or device permits. Only the reply
effect is available. These calls are stateless and local to the execution host.

Install packages before enabling them. Execution consent remains separate.
Start required providers first when enabling individual parts. Applying a
project orders enabled logic parts automatically. Stop dependents before
replacing or removing their provider. The server accepts a reviewed digest
at `POST /api/extensions/packages/remove` with installation permission.
Removal unselects the installed version and preserves project settings and
account data. Client libraries use the local enabled catalog and run within
the lifetime of the consuming native provider.

## Ownership

Acheflow owns workspaces, channel discovery, merged chat, audience, donations,
polls, interactions, scenes, command routing and delivery state. Providers own
service URLs, OAuth scopes and flows, protocol parsing, subscription lifecycle,
rate-limit policy and mapping to/from the public domain API. There must be no
provider names, service URLs, OAuth response fields or transport implementations
in production server/UI code. Discover installations from manifests, not an
in-code list of providers. Provider code lives under extensions/.

## Discover live server instances

A part can declare up to 64 public `descriptors`. Each has a unique
`(kind, id)` within that part and a positive integer `schema_version`.
IDs use ASCII letters, digits, dots, underscores and hyphens (1–96 bytes).
Schema versions describe operation payloads independently of package and ABI
versions. A part without descriptors contributes no selectable operations.

```json
{
  "descriptors": [
    {"kind":"event","id":"chat.message","schema_version":1,"capability":"chat.read"},
    {"kind":"action","id":"chat.send","schema_version":1,"capability":"chat.send"}
  ]
}
```

Events require a declared chat or audience capability and the corresponding
channel grant. Actions must match their capability, subscription and supported
action. State, source and panel descriptors omit the channel capability and
require status, a matching visual source type or a panel declaration respectively.
The host also checks device permissions for each operation. Provider instances
require a running collector with a current channel registration and read access.
Local policy and the active project's shared executor rules can narrow access.

Send an authenticated `POST /api/server-membership/extension-instances` with
`{"version":1,"workspace_id":"<workspace-id>"}`. A standalone server returns
local instances. Workspace members also query authenticated peers through
the anchor transport using [project account links](server-access.md#link-accounts-for-a-shared-project).
Unreachable or unauthorized peers are omitted. The response contains
`version`, `workspace_id` and an `instances` array. Each entry contains
`host_id`, `instance_id`, `extension_id`, optional package `version`, opaque `generation`,
`expires_at_ms` (Unix milliseconds) and the permitted `operations`.
Credentials, account settings and guest subscription details stay on the host.

Replace the entire snapshot on refresh. Within a workspace, identify an
installation by host and instance together. Two servers may run the same
extension. Revalidate the generation and exact descriptor with
`Directory::resolve` on the latest snapshot before selecting a target.
Discard expired entries even while offline. A lease lasts at most 15 seconds
and ends sooner if the registration or device expires. Restarting or replacing
a guest invalidates its old generation. Discovery supplies metadata only.

## Route live events and commands

Use the authenticated peer subscription endpoint
`POST /api/server-membership/subscriptions/extensions`. The
[wire types](../crates/acheflow-media-api/src/routes.rs) define the body.
Copy the host, instance, generation and exact operation from discovery.
For a provider endpoint, optional `release` and `api` fields constrain the
package release and the host route service respectively using SemVer ranges.
For example, `"release": "^2.1", "api": "^1"` requires both constraints.
The instance advertises `route_api` separately from package `version`.
Missing constrained versions fail closed. The host supports route API 1.x
and checks operation schema 1 separately at dispatch. These routes expose
only declared events and actions. Guest library calls remain host-local.
For example, to read a provider's audience journal, send

```json
{
  "subscription": {
    "stream": {
      "workspace_id": "<workspace-id>",
      "project_id": "<project-id>",
      "origin": {
        "host_id": "<publisher-host>",
        "instance_id": "provider.<extension-id>",
        "generation": "<connection-id>",
        "operation": {
          "kind": "event",
          "id": "audience.sample",
          "schema_version": 1,
          "capability": "audience.read"
        }
      }
    },
    "cursor": null
  }
}
```

The current provider streams require the active project. Never drop a project ID
to widen a subscription. Only accepted publications from a server guest enter
the journal. The live channel lease, local grants and shared rules govern
publication. Both peers check the device's ChatRead for `chat.message` or
InteractiveView for `audience.sample`. Both schemas use version 1. The source
reads its own journal directly. Imported events never enter that journal.

Each response contains `page` and `commands`. Save `page.cursor` after processing
the page and pass it back unchanged. Poll again while `more` is true. Each
generation and operation has a separate sequence, up to 256 events and four
events per read. Events expire after 30 seconds. A missing range, including
an oversized payload above 12,000 serialized bytes, sets `gap`. Acknowledge
the discontinuity before advancing. Rules skip a page with a gap. Rediscover
after replacement and begin a new cursor. There is no cross-host takeover
of source history.

For a pull-driven rule, send the same request to the workspace leader with
a top-level `rule` containing stable `id` and `action_id`, a literal `text` and
a `target` shaped like `origin` with the selected action descriptor. The
first binding accepts `audience.sample` and invokes `chat.send` version 1.
Chat echoes cannot trigger another send. Each poll evaluates at most one
event. Polling owns the lifetime of the rule. InteractiveManage and
ServerChatSend are required in addition to the event permission.

The leader confirms its term through quorum. The broker commits the handoff
before releasing work. The worker checks the assignment, issuing device,
source event and live destination generation before enqueueing. An expired
event, missing quorum or withdrawn permission prevents new execution.
The command carries the event ID as its correlation ID. The stable
`delivery_id` binds workspace, project, event, rule and action across leader
changes. Use a distinct action ID for each independent effect.

For an uncertain result, send only `workspace_id`, `project_id` and
`delivery_id` to `POST /api/server-membership/subscriptions/extensions/receipt`
on the current leader. A null outcome means pending. The terminal states are
`sent` and `rejected`. An `unknown` result can still resolve through a late
receipt while the broker retains the job. Never issue a replacement action
to recover a missing acknowledgment.

## Package parts and compatibility

New packages use `api_version: 2`, `parts_version: 1` and an explicit `parts`
object. Declare `client`, `server`, or both; omitted parts are unavailable, never
substituted by the sibling. Only `id`, `name`, `version`, API/parts versions and `parts` belong
at package level. Mixing legacy runtime fields into this root is rejected.

```json
{
  "id": "example",
  "name": "Example integration",
  "version": "1.3.0",
  "api_version": 2,
  "parts_version": 1,
  "parts": {
    "client": {
      "kind": "provider",
      "module": "integration.wasm",
      "entry_point": "client_handle",
      "capabilities": ["http", "panel", "delivery"],
      "services": ["https://platform.example"],
      "supported_actions": ["chat.send"]
    },
    "server": {
      "kind": "provider",
      "module": "integration.wasm",
      "entry_point": "server_handle",
      "capabilities": ["http", "channel", "chat"],
      "services": ["https://platform.example"],
      "supported_actions": []
    }
  }
}
```

The root `version` is the package release in SemVer format. Change it in
`manifest.json` when releasing that package. Both parts, build reports, installed
package reviews and running inventories use this value. A missing version is
shown as unversioned. Cargo crate versions, the Acheflow release, the ABI,
parts format and operation schemas have independent lifecycles.
The [target versioning rules](architecture.md#independent-contract-versions)
also separate public service APIs, capability contracts and persisted data
from these package fields.

### Registering workspace entries

The [common contribution contract](architecture.md#common-contribution-registration)
defines the target registry for built-ins and extensions. Its example batches
are design examples. Current v2 manifests use the declarations below.

| Surface | Declaration | Host behavior |
| --- | --- | --- |
| Capture, mixer and visual sources | Built-in `acheflow:<kind>` or server logic `source_types` with local ID, name and public settings | Resolve schema 1, validate settings and bind by exact package and type. The guest receives matching sources and returns bounded visual documents. |
| Settings and credentials | Part-local `settings`, `application_setup`, `secret_fields` | Store by workspace, execution side and package. Credential capture stays with the authorized provider. |
| Provider channels and platform operations | `capabilities`, `subscriptions`, `supported_actions`, `descriptors` | Existing typed effects, channel grants and service restrictions apply. |
| Package channels, events and capabilities | `entries` with point `channel`, `event` or `capability` | Invoke the guest and display its latest validated public value for the running instance. |
| Commands and actions | Points `command` and `action` | Send a bounded invocation to one instance. Guest effects still require their own capabilities. |
| Views and panels | Points `section` and `mode`, optional child `section` reference, panel widgets | Select a view in the extension card without stopping media or provider tasks. |
| Permissions | Point `permission` and matching visible toggle with the same label and default `"false"` | Require an explicit host grant in this workspace. The grant cannot authorize a platform or Studio operation. |
| Links and delivery | `forwarding`, provider authentication and delivery declarations | Route by recipient and instance under the existing forwarding and execution checks. |

A client provider or server logic part can include this fragment.

```json
{
  "settings": [
    {"id":"example:manage","label":"Allow edits","toggle":true,"default_value":"false"}
  ],
  "entries": [
    {"point":"permission","id":"example:manage","label":"Allow edits","schema_version":1},
    {"point":"section","id":"example:library","label":"Library","schema_version":1},
    {"point":"command","id":"example:refresh","label":"Refresh","schema_version":1,
     "section":"example:library","permission":"example:manage"}
  ]
}
```

For the future project registries see [identifier namespaces and collisions](architecture.md#identifier-namespaces-and-collisions).
The following rules describe current v2 entries.

Use the package ID as the namespace. Each part allows up to 64 entries.
The host rejects duplicate IDs, foreign namespaces, missing references and
zero schema versions. It supplies the resolved descriptor as `entry` in a
`type: "entry"` input. The `call` contains `id`, `schema_version` and a string
`value` of up to 4096 bytes. To publish a channel, event or capability value,
declare the `entry` effect capability and emit `{"type":"entry","update":
{"id":"example:count","schema_version":1,"value":"12"}}` for a declared
entry of that kind. This data stays within the owning host and workspace.
Disabling or replacing an instance withdraws its operations and values.
Saved settings remain available for the next activation.

Shared projects preserve the existing source wire format. Transfer includes
appearance, extension identity and source type. The destination supplies
capture devices, stream keys, chat channels and local extension settings.
An unavailable extension source keeps its saved data so the user can restore
the package and re-enable it.

### Part capabilities

Each part independently declares `module`, `entry_point` (default `handle`),
`kind`, `capabilities`, `supported_actions`, `services`, `settings`, `secret_fields`,
`authentication`, `application_setup`, `forwarding`, `subscriptions`, `source_types`,
`entries`, `chat_presentation` and `unique_viewers`. There is no root/sibling inheritance.
Service origins, settings and captured secret slots are validated separately.
Actions are bounded to `chat.send`, `chat.delete`, `user.timeout`, `poll.create`,
`poll.close` and `interaction.trigger`. A declaration does not implement an action, authorize an
account or grant platform rights. The native provider instruction path rejects
personal writes absent from the selected part's declared actions. Channel/domain
capabilities still describe current availability and permissions.

A client part uses `kind: "provider"` (the local reactor interface), including for
local features without network capabilities. A server part uses `provider` for
the explicit trusted reactor or `logic` for the ordinary credential-free domain
host. Logic parts cannot request transport, credentials, OAuth setup or callback
forwarding. Visual source declarations remain server-logic functionality.

Loaders call `GuestManifest::select_part(ExecutionHost)` before opening the module,
settings or credentials. The resolved manifest contains only that part, records
its host in memory and cannot be reselected for another host. Server logic and
trusted providers have separate catalogs. A missing declared WASM export fails
loading; module paths remain bounded local filenames inside the installation.
`ProviderRuntime::new` opens client authority; `new_for_host` selects explicit host
authority. Local sessions and server account installation reject cross-host use.
Credentials/private storage remain host-owned: part names cannot choose another
host's vault namespace. Existing workspace and account fencing still applies.

The ABI remains JSON through `acheflow` imports and a no-argument WASM export.
`guest_sdk::export_part!(client_handle, State)` and the corresponding server export
create independent state; a package may use the same artifact or separate artifacts.
The host overwrites `execution_host` on every provider/auth turn; SDK authorization
selects the matching embedded manifest part. Never infer host authority from a
caller-supplied action or account identifier.

Legacy single-side manifests without `parts`/`parts_version` remain readable:
`execution_side: "server"` (the default) means pure server logic; `client` means
the provider interface. Only the explicit trusted server provider loader continues
to admit legacy client manifests during migration. New client-only packages are
not admitted there. Legacy actions omitted from manifests retain their existing
runtime checks. Unknown parts versions and mixed declarations fail closed. Older
hosts reject new package fields; update the host and rebuild guests together.

Bundling, guest builds and macOS packaging include declared part artifacts and
browser authorization modules. Generated WASM stays ignored and untracked. See [package installation](extensions.md#install-packages) for host approval and
client/browser limitations.

Both provider hosts use the bounded native reactor, opaque handles and declared
service origins with no redirects. Server bindings reserve collection authority;
opening a second client cannot create another subscriber for that channel. Server
snapshots distinguish provider execution status from pure logic extensions. Public
workspace settings contain binding references and grants, never credentials.
Server accounts live in the server's own workspace vault; personal accounts remain exclusively in
the originating device vault/session. A server authorizer uses a separate temporary
session and cannot open the device credential container.
Local auth panels and token exchange responses never enter server
snapshots or MCP events. Client account panels and manual secret inputs are emitted
by provider WASM guests; shared UI only renders their generic controls. OAuth flow,
permissions, validation and renewal stay under `extensions/`. Committed native Mac
credentials use the client's system vault; browser credentials remain session-local.
See [local authorization](extension-authorization.md) and the remaining executor
boundary in [client-executor.md](client-executor.md).

### Visual source documents

Server logic manifests may declare `source_types` with a local `id`, display
`name` and public `settings`, and request the `source` capability. Source instances
are workspace sources with `kind.type: "extension"`, an `extension_id`, `type_id`
and public settings. Each guest turn includes only that extension's `sources`.
Adding a source type requires no provider changes in server or UI code. The sample
extension's Action counter is a working example.

An enabled live guest publishes `{"type":"source","frame":{...}}`. The frame
contains `source_id`, `type_id` and `document` (`css`, `nodes`). The host supplies
the extension identity and rejects undeclared types, another extension's source,
inactive instances and late updates from replaced instances. Disabling the guest
withdraws its documents. Workspace changes discard the previous source state.

Nodes support only `div`, `span`, `strong` and `p`, bounded text, CSS classes and
children. Text is escaped. No scripts, raw HTML, attributes or external assets
are accepted. Documents are limited to 512 nodes, eight nesting levels and 192 KiB
of text; source CSS uses the same resource-free validator as layer CSS. Optional
`animation_at_ms`, `exit_at_ms` and `remove_at_ms` define absolute phase times;
the shared renderer applies `.entering`/`.leaving` and removes expired nodes using
the scene clock. Updates preserve existing animation timing.

The built-in Chat source consumes normalized merged chat through this same visual
document renderer; provider guests continue publishing domain chat events. It has
no transport credentials or provider-specific scene code. See
[live production](live-pipeline.md) for source editing.

### Native streaming transport

Client manifests may declare the `http_stream` capability; server manifests reject
it. The native runtime supports one owned streaming connection alongside its
WebSocket. An open effect contains `type: "http_stream"`, a bounded `id`,
`protocol: "grpc"`, a manifest-granted HTTPS `url`, optional secret-handle `headers`
and `body_base64` containing the provider's protobuf request (up to 64 KiB).
The host owns HTTP/2/TLS framing, certificate validation, a thirty-second opening
deadline and cancellation. Streaming services can defer initial response headers
until the first batch. It follows no redirects.
HTTP/2 uses fixed 64-KiB receive windows and 16-KiB frame/header limits. Guests cannot override Host,
framing/connection headers, Content-Type, TE or reserved `grpc-*` headers. Query
parameters and credential-capture mappings are not supported on this effect;
OAuth exchanges continue through bounded JSON HTTP and host credential capture.
Protobuf field numbers, service/method paths, subscriptions and retries remain
inside the extension. The host neither interprets provider protobuf nor forwards
raw streaming data through MCP.

After `http_stream_open { id }`, the guest requests the next piece with
`http_stream { id, read: true }`. It receives `http_stream_data { id, data,
end_message }`: base64-encoded pieces of at most 8 KiB from an uncompressed gRPC
message, whose complete size is limited to 512 KiB. The host retains partial
headers/body pieces across cancellation of a pending receive. It waits for another
explicit read before advancing, so a guest can drain its batch using ordinary
ticks without an unbounded queue or one oversized WASM call.

`http_stream_closed` carries only the stream ID, HTTP status, numeric gRPC status
and optional bounded `retry_after_ms`; provider diagnostic strings/trailer details
are suppressed. Failed opens may include a fixed `transport_error` category:
`network`, `tls`, `http2`, `request`, `timeout`, `protocol` or `invalid_request`.
These identify local failure stages without exposing raw errors or credentials.
The native host accepts protobuf gRPC content types with optional media-type
parameters, while rejecting gRPC-Web and non-protobuf subtypes.
A missing/truncated/compressed/oversized frame or missing final
gRPC status closes the stream with a generic protocol failure. A guest's close
effect (`http_stream { id, close: true }`), replacement stream or runtime drop
destroys its response body and aborts its HTTP/2 driver. Runtime receive timestamps
include elapsed waiting time before provider backoff is calculated. This is a
native library transport, not a browser gRPC shim. The selected native client or trusted server owns continuous runtime scheduling.
The wire framing follows the
[gRPC HTTP/2 protocol](https://github.com/grpc/grpc/blob/master/doc/PROTOCOL-HTTP2.md).

## Commands, events and lifecycle

Manifests may declare `forwarding` actions (`id`, `mode: event|callback`), up to 16
unique action IDs. Undeclared actions are rejected. Client callbacks require a
capability-checked `forward_wait` effect bound to a host-issued crypto nonce,
workspace and live instance; accepted callbacks are consumed once. Declared secret
fields are captured before local guest delivery. `forward_wait` may bind an exact
opaque `tail`; wrong-tail responses leave the valid request pending. Declared secret
fields never enter server payloads. Server guests support event
forwarding only, through private bounded per-instance queues. Forwarding does not
activate disabled guests or grant provider I/O to server logic. See
[forwarding addresses and delivery](forwarding.md).

A provider's `channel.id` is a stable platform channel identity, never a broadcast
or chat-session ID. Saved workspace permissions are keyed by provider, verified
account and that channel. An optional `channel.stream_id` identifies the current
broadcast for routing and display; it is not part of permission identity. A changed
broadcast withdraws the previous connection and creates a new generation. Chat,
audience and deletion effects retain the stable channel ID; audience `stream_id`
identifies the broadcast. This contract applies equally to all providers.

The server part of a provider can declare `chat_presentation.player_origin`,
a public HTTPS origin for its embedded player. Its live `channel` event may
include a public `player_url` at that exact origin. The URL must contain no
credentials, access tokens or ingest secrets. The host checks the origin and
surfaces the URL only for the active channel. Omit the URL when the broadcast
goes offline. Channel resets, extension shutdown and workspace changes remove
the matching preview option. This metadata grants no transport capability.

`prepare_action { channel_id, stream_id }` resolves a device action for that exact
channel and, when present, broadcast. The guest must verify the selected broadcast
belongs to that channel. The server's fresh action permission also pins the current
broadcast; a stale selection cannot silently send into a replacement broadcast.

A client guest can emit `channel { reset: true }` to withdraw its current local
channel before discovery/selection changes. This uses its declared `channel`
capability. The Studio executor unregisters the previous generation; late stream
events and pending messages must be discarded by the provider. Registration and
publication remain subject to the saved workspace policy.

Panels can use generic `row` and `disclosure` widgets to group controls. A button's
optional `primary` flag defaults to false. Layout stays guest-declared and the host
renders the same wrapping rows and keyboard-operated disclosures on both targets.
The 64-widget limit includes nested children; layout nesting is limited to 8 levels.
Local buttons can declare `requires` with up to 16 unique setting/credential IDs.
The host disables mouse and keyboard submission until every declared input is
present, within its length limit and without whitespace. Credential drafts are
checked locally without persisting or exposing their values. Saved credentials
are tested for presence only; unknown IDs keep the button disabled. These local
requirements cannot enable actions on a server panel. Guests still validate actions.

Client manifests may declare typed `application_setup` metadata from
`acheflow-extension-api::application_setup`: developer-console HTTPS links,
native/browser instructions, an optional active `callback_uri` or `origin` address,
public `settings` IDs and required native `secrets` IDs. References resolve only
against that installation's declared settings and secret slots; duplicates,
unknown IDs, browser application secrets and unbounded metadata are rejected.
Setup uses the discovered catalog and the workspace's enabled installations.
The guest emits `setting_input { id }` for public settings and
`copy_text { label, value }` for a read-only public address with a copy action.
The host binds public fields by extension/setting ID, retaining the manifest's
labels, limits and local persistence. Copy values are limited to 8192 bytes;
clipboard errors stay inside the control. Device flows can omit the address.
OAuth endpoints, scopes and flow decisions remain extension-owned; setup does
not mandate hosted callbacks or change the selected authorization transport.

Application setup fields are visible before Connect, including required native
application secrets. Registration instructions, console links and callback/origin
addresses stay in a disclosure. Application identifiers have no embedded defaults:
users select their own registered application and its quota. Secrets remain local
credential inputs; browser setup cannot request application secrets. After successful
authorization, a visible Disconnect replaces Connect and clears saved credentials
and pending callbacks. The host remains provider-neutral.

The local host supplies `environment.link` from the installed manifest ID as
`https://app.acheflow.com/fwd/<id>`, replacing caller-provided link bases. An
extension may declare `authentication.native_callback: "oauth/callback"`; the
SDK validates the installed route against this declaration. The host supplies
`environment.app_callback_uri` from its separately configured client/server
callback proxy URL. With this transport the guest emits
`browser { callback_uri, activation_uri, ... }` and a versioned callback envelope
in the correlation field; `activation_uri` is the declared installed route.
The native host verifies both the configured proxy and declared activation route
before opening the browser. The static proxy only restores the opaque nonce and
selects native versus browser delivery. The waiting client still checks exact
path, nonce, workspace, live instance and expiry. It never trusts a workspace
selection supplied by the proxy. Without the shared transport, legacy declared
app callbacks and owned ephemeral loopback listeners remain supported. Browser
SDK modules retain their own transport; direct browser callbacks remain same-origin.
The static envelope is not OAuth-specific: `/callback/` and `/callback/*`
serve the same router, and extensions may use a declared correlation field other
than `state`. Contextual paths do not select a workspace or authorize a request. No provider URL, credential or permission mapping belongs in shared
host code.

UI/MCP -> server domain command -> outbox -> client claim -> provider API -> receipt.
Provider -> client normalized typed event -> server logic -> shared native/browser UI.
Every delivery identifies workspace, extension instance, request/correlation ID,
channel and timestamp. Stop cancels I/O and rejects late instance effects. It
removes live channels and panels; saved configuration and historical data remain.
Subscribers receive only their declared command/event types. No arbitrary
provider-specific commands are introduced into the host API.

Manifests may declare optional `chat_presentation` metadata: `icon_path` is a
bounded SVG path in a 24×24 view box (no markup, scripts or URLs), and `help`
is plain tooltip text. The shared UI renders this metadata with channel labels
and capabilities; unknown extensions receive a generic chat icon.

Channels declare capabilities. An empty target list means all available capable
channels; an explicit unsupported/unavailable target fails visibly. Chat fanout
creates one local message with per-target delivery status. Provider receipts and
echo IDs reconcile that message rather than adding duplicate local echoes.
Native poll routing remains available for pure logic fixtures; client provider poll
instructions have not yet been added and are not advertised as available. Each
provider publishes initial, periodic and final votes with its external poll ID;
the host aggregates counts and retains per-target errors/partial completion.
There is no hidden replacement of native polls by chat commands.
Interactions may be registered by users or extensions and trigger the same
validated host scene/action API. Donation providers publish normalized monetary
amounts as integer minor units plus currency; the host does not infer exchanges.
If the provider supplies a correction, send the corrected donation in a
`donation` effect with a positive integer `source_revision` alongside the
normal `donation` object. Reuse the donation ID, channel ID and revision on
retry. The project journal retains each revision separately, including revisions
received out of order. Corrections enter history without emitting
`donation.received` or triggering donation actions.

## Development and compatibility

The versioned manifest defines settings, subscriptions, capabilities and origins.
Adding a provider must require no production server/UI edit. Public configuration
belongs to `workspace.extensions[id].config` for server logic and
`workspace.client_extensions[id].config` for client integrations. Apply/Start use a
server projection that excludes client settings. Known installed client providers
migrate from the older shared settings map on client load/import, preserving newer
client-scoped values when both formats exist. Legacy client_id migrates to config.
Draft ABI v1 is replaced explicitly by v2; build/install matching guest artifacts.
Rust guest sources compile to wasm32-unknown-unknown. WAT is only a sandbox test
fixture format, not the authoring workflow. Build guests before the host tests.

Required regression coverage: two different providers, generic settings/panels,
all/single chat dispatch and echo reconciliation, per-channel failures, poll
create/update/close, donation deduplication, interaction registration/trigger,
workspace isolation, stop/restart and late-event rejection, denied origins and
secret redaction. Live account testing is separate from provider-shaped fixtures.

## Trusted-server account validation

Provider guests supporting explicit server connection handle
`local_server_authorize` after `local_start`. The host stages only declared secret
slots and supplies public `config`, presence-only `secrets` and `now_ms`; it never
accepts a client-supplied storage object. The event must perform platform validation
through extension-owned HTTPS effects and commit credentials with `secret_commit`
and verified `storage.account`. An uncommitted/missing/empty account is rejected.
The shared authorization SDK implements this event using the manifest validation
request and identity/application/scope checks. Non-supporting packages fail closed.

This validation instance cannot open a browser or publish channels/chat, launch
subscriptions or execute commands. The host accepts only bounded panel/status and
HTTPS validation effects and suppresses arbitrary guest/platform errors in its API
response. A separate server runtime starts only after validation and durable save.
A provider can declare `chat_presentation.server_channel` on its server part.
`authorized` uses the stable channel ID returned by authorization, independently
of the account ID and current broadcast ID. Authorization can read that ID at
`authentication.validation.channel.path`, optionally after a declared HTTPS
`request`. The lookup may declare `optional: true` to accept a verified account
with no channel. With `allow_override: true`, the verified channel is the default
and an operator may supply a separate monitored channel. Clearing that override
restores the verified channel without replacing the credentials.
`chat_presentation.server_channel_hint` supplies the input format shown by the
studio when it asks for a target. `setting` names a public text setting
populated from the single channel selection in the connection form. Providers
without a declaration accept a manually entered channel ID. The server verifies
the authorized channel itself and passes the saved channel ID to the guest with
the `start` event.

An optional `authentication.target_channel` declaration lets the server resolve
target aliases using a bounded HTTPS GET with the bot's token. It supplies the
URL, query parameter, fixed query fields and response path. An optional
`client_id_header` forwards the configured application ID. The server persists
the canonical ID before starting collection. The ID is numeric by default, or
can declare `id_prefix` and `id_length`.

A guest can publish a `setting_options` panel widget with an `id` and an array
of `{value, label}` options for a public text setting marked `live_options: true`.
The server reports the choices only to users with configuration rights. Selecting
an option edits that setting and the existing save flow persists the value.
Changing the monitored channel also requires execution rights and keeps the
existing credential slot.

New server connections grant only `chat.read`; sending requires separate policy.
See [the connection flow](extension-authorization.md#connect-a-trusted-server-account)
for trust, migration and disconnect behavior.

## Device-local actions

Client sender parts declare `chat.send` in both subscriptions and supported actions.
They authorize the sender without opening read subscriptions. The action host
validates the committed account again, then calls `prepare_action {channel_id, stream_id, operation}`.
Preparation permits only bounded GET/HEAD metadata requests, private storage and
channel discovery; it rejects subscriptions and writes. It must resolve the exact
shared target and advertise the requested action. Cleanup-only transport closes are allowed.
The host calls a fresh server permission check immediately before one bounded
external write, then dispatches typed `command` with a correlated request ID.
No collector registration, server personal secret storage or server-account fallback
participates. Never repeat a write after losing its receipt.

For personal moderation declare `chat.delete` or `user.timeout` in both client
subscriptions and supported actions. Add a client toggle named exactly like each
action, defaulting to `"false"`. Check the toggle, account scopes and channel
before advertising it. A delete command carries `message_id`. A timeout carries
`user_id` and positive `duration_seconds`. Issue only a targeted operation and
return a correlated `delivery` after the platform responds. Report a permission
denial as a failure and an uncertain outcome as `sent: null`.

A client part that can run workspace interactions declares
`interaction.trigger` in its subscriptions and supported actions. It advertises
the capability on the selected channel connection. Once the operator grants
it, the host delivers a leased `command` with `name: "interaction.trigger"`,
`request_id`, `channel_id` and the extension-local `interaction_id`. Return a
`delivery` effect with the same request and channel IDs. The client handles
only interactions in its own extension namespace and keeps the receipt when
the same lease is delivered again.

## Bind a reward to a device and a scene

Use three roles in the same active project. They can run on separate hosts.
The server with the provider collects events, the workspace leader evaluates
the rule, and the selected Studio session runs the local action. The scene
can belong to another project member.

1. Enable a server provider advertising `reward.redeemed` version 1. The
   Twitch guest reads custom rewards attached to chat messages from its
   existing [chat subscription](https://dev.twitch.tv/docs/chat/send-receive-messages).
   Redemptions without a chat message are outside this binding.
2. On the scene host, select a spatial object under **Interactive → Chat
   commands**, name a new interaction and select **Save interaction binding**.
   Choose an object whose initial rotation differs from the saved one.
3. On the desktop device, open **Extensions → Client → Reward cue**, enable
   the extension and select **Allow local cues**. Leave the card open.
   The device needs ExtensionsRun and InteractiveManage. The local and shared
   executor policies must permit `interaction.trigger` for provider `cue`,
   account `device`, channel `pulse`. A server grant alone cannot activate
   this adapter. **Withdraw local consent**, closing the card or leaving the
   page ends the local session.
4. In another Studio session connected to the workspace leader, open
   **Interactive → Reward actions**. The operator needs ChatRead,
   InteractiveManage and ScenesManage. Select the reward source, enter the
   provider's reward ID, select the exact device and the scene interaction,
   then choose **Listen for rewards**. Leave this panel open. It starts at
   the live tail and displays separate device and scene outcomes for the
   four most recent matches. Re-select the target after a device reconnects.
   A missing acknowledgment can leave one outcome unknown even when the
   other succeeded. Check the original receipt before taking further action.

The server part declares the `reward` capability and a `reward.redeemed`
descriptor with `chat.read` for chat-derived rewards. Emit a normalized
`reward` containing `platform`, `channel_id`, `reward_id`, `redemption_id` and
`occurred_at_ms`. The workspace subscription accepts a
[RewardBinding](../crates/acheflow-media-api/src/routes.rs) in the top-level
`reward` field. Supply a stable rule ID, the matching reward ID and two
named actions. Copy their exact executor targets from `interaction_executors`.
The device requires a pinned client connection. The scene requires an
enabled server interaction with a scene action. The leader derives separate
delivery IDs from the rule, event and action slot.

The [cue guest](../extensions/cue/manifest.json) declares only `channel` and
`device_action`. It maps `cue:pulse` to a single typed host request.

```json
{"type":"device_action","request_id":"<instruction-id>","name":"pulse","args":{"count":1}}
```

The host validates the request against the current lease and the local
allowlist. Extra arguments, other counts and other action names fail.
No shell, executable path or viewer text is accepted. The client journal
reserves the instruction before execution and retains its receipt.
The host owns the result for this effect. Desktop Studio highlights the
local counter. A headless host can observe the same counter through
`ProviderRuntime::allow_local_pulse` without linking a windowing toolkit.
Dropping the returned handle withdraws that local permission.
