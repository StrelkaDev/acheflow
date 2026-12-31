# WASM extensions

Use [project contributions](extension-contract.md#target-project-contributions)
to add project types, schemas, scoped permissions, role templates, services
and entry bindings. The bundled `sample` server part attaches a panel to
Live. Its local setting toggle remains separate from ACL grants.

The [v2 contract](extension-contract.md) defines `api_version: 2` with
`parts_version: 1` packages containing client and/or server parts. Each part has
independent settings, auth, capabilities and WASM entry points. A trusted server
provider is separate from credential-free server logic; new client-only packages
are never substituted for a missing server part. Legacy single-side packages
remain readable under the documented compatibility rules.

The shared browser/native page has **Client / Server** tabs. Client contains this
device's sender account; Server contains separately authorized collector accounts
and logic. Server settings require extension configuration rights; authorization,
start/stop and approved module execution also require execution rights. New server
settings enable reading and leave sending/polls disabled. Optional manifest
`default_value` settings are applied consistently by panels and runtimes. Public
settings never contain credentials. The runtime/legacy manifest fields below
belong inside the selected part for new packages; identity/version fields belong
at package level.

Each account card shows its state and identity. Open **Account & settings** to
change authorization or features. Client panels remain mounted when switching
tabs, retaining the open account session and unsaved input. Package installation
and **Channel permissions** are separate secondary sections below the cards.

`acheflow-client` contains the native reactor and typed MCP adapter. See
[client executor setup and limitations](client-executor.md).

## Install packages

Build guests, then package manifest-declared artifacts:

```sh
python3 extensions/build.py
python3 extensions/package.py extensions/<extension> --output <package.zip>
```

In Extensions, choose Client or Server, expand package installation and select the
ZIP. Review its origins, capabilities and supported actions, confirm trust, then
install. **Allow execution** is a separate action. Upload, install and run are
independent server grants; installation neither grants capabilities nor starts a
new extension. A replacement stops the old instance and requires fresh execution
approval. Failed validation leaves the current installation intact.

Packages accept flat files or one wrapping directory, with declared artifacts
only. Limits: 8 MiB ZIP, 12 MiB expanded, 32 entries, 64 KiB manifest, 4 MiB module.
Traversal, links, encrypted/duplicate entries, unknown contract versions and invalid
WASM exports are rejected. Only the selected host's artifacts are persisted.
Accepted server packages survive restart. Native client packages load after
execution approval and client restart. Browser clients use their bundled client
parts; they can upload server packages, but cannot install arbitrary client WASM.

## Connect chat and send

Authorize the server account in **Server**, choose its channel and explicitly save
it to the trusted server. The server revalidates and stores those credentials in
its own vault. Its collector resumes with the saved workspace after restart even
when video output is inactive. Stop collecting and disconnect remain separate
actions. Changing the application Client ID requires reauthorization.

Every device reads the same permitted server feed. For personal sends, enable the
client part and authorize your account in **Client**. The composer shows this
device's sender and the selected shared channel. Before dispatch it checks current
Acheflow permission and validates the platform account; it sends directly to the
platform, never through the server account. Account changes, revocation and a
missing channel fail closed. Unknown delivery is never automatically retried.
Browser platform CORS/OAuth restrictions can prevent a direct action; use the
native client in that case. Personal tokens are never uploaded as a workaround.

Earlier server-held personal accounts can be listed/deleted in **Server → Clean
up old account copies**. Reauthorize on each device first. No
secret download or automatic deletion occurs. Linking Acheflow devices shares
identity and grants, not platform credentials.

macOS uses one provider credential container per workspace on each host, with
extension/application slots. Keychain display labels are **Acheflow (workspace name · suffix) Client**
and **Acheflow (workspace name · suffix) Server**. The stable server/workspace
identity produces the same short suffix for both roles; full IDs remain the storage
identity, so display names and shortened suffixes never determine account ownership. Names are display metadata; stable IDs
keep credentials attached when a workspace is renamed. Client containers use the verified server ID, so
endpoint aliases do not create new containers; matching old URL slots migrate
only after the destination is saved. Conflicting accounts are retained for
explicit recovery. The server is a separate trust boundary. Device login uses
one separate device-session container with endpoint-scoped sessions and its own
revocation lifetime. An in-memory cache reuses records, with a cross-process lock
and a nonsecret revision marker invalidating it before OS-vault writes.
Migration completion is stored in the workspace container so retired per-extension
records are not reopened. Saving identical account data does not rewrite the vault
or invalidate the shared cache. Returning to Client reuses an already bound session.
OS prompt count depends on Keychain access policy and signing; one record is not a promise
of one lifetime prompt. Browser platform tokens remain in the current session.

## Moderate chat

In **Network → Participants**, grant **Read chat** and the individual actions
**Delete chat messages** or **Timeout chat users**. Sending is independent.
On the moderator’s device, open **Extensions → Client**, enable the corresponding
switches for Twitch or YouTube under **Account & settings**, then reconnect
the personal account to approve the requested permissions.

In the shared chat, select **Moderate** beside a message. Check the displayed
account and channel, choose deletion or a five-minute timeout, then confirm.
The platform checks the account’s rights for the channel. The selected sender
in the composer has no effect on moderation. Shared history follows deletion
events from the collector. If the result is uncertain, check the platform
before taking any further action. VK Video Live does not expose these actions
in its Acheflow extension.

## Build and installation

```sh
rustup target add wasm32-unknown-unknown
python3 extensions/build.py
cargo run -p acheflow --locked -- --server
```

`extensions/` is a separate Cargo workspace. `guest-sdk` wraps the checked linear
memory ABI; `sample/src/lib.rs` is a minimal authoring example and
`twitch/src/lib.rs` contains the complete first provider. The build script installs
matching `.wasm` artifacts beside their manifests and creates the domain test
fixture. These files are generated locally, ignored by Git and excluded from
source control. Run the guest build on a fresh checkout before compiling or
testing the host; release packages include the generated modules.
WAT remains supported by wasmi
for low-level sandbox tests, but provider sources are Rust.

Install server logic directories containing `manifest.json` and a module beneath
`ACHEFLOW_EXTENSIONS_DIR`. Otherwise discovery uses `./extensions`, falling back
to `extensions` beside the executable or packaged `Contents/Resources/extensions`. Restart the server to discover new
installations. No provider list is compiled into the host. Only directories with
manifests are considered. Maximum: 8 installations, 64 directory entries inspected,
64 KiB manifest, 4 MiB module. Incompatible draft v1 manifests are rejected; build
v2 guests alongside the v2 host rather than silently reinterpreting the old ABI.

```json
{
  "id":"example", "name":"Example", "api_version":2, "module":"example.wasm",
  "execution_side":"client",
  "capabilities":["panel","http","status","channel","chat","delivery"],
  "services":["https://api.example.org"], "subscriptions":["chat.send"],
  "settings":[{"id":"application","label":"Application ID","max_length":128}]
}
```

Native provider discovery uses `ACHEFLOW_CLIENT_EXTENSIONS_DIR` when explicitly set;
otherwise it tries `./extensions`, then executable-relative or packaged extension
directories, then the client catalog bundled during compilation. An explicit unavailable directory
reports an installation error and does not silently fall back. Browser providers are
bundled automatically from client manifests in the guest workspace: after adding a
Rust guest/manifest and running `extensions/build.py`, rebuild the UI. No provider
names or protocol definitions are added to server/shared UI source.

Each workspace saves server logic under `extensions[id]` and local integrations under
`client_extensions[id]`, both with `enabled` and public `config`. The client migrates
known installed providers from the older shared map on load/import. Local settings
survive server-side merges and are omitted from Apply/Start; the server rejects any
nonempty client settings map submitted to it. See [persistence and conflicts](settings-persistence.md).
New/legacy entries default to disabled; disabled cards collapse and retain config.
Client toggles edit local workspace preferences without issuing server extension
commands. They do not grant server permissions or connect an account by themselves.
Server logic toggles retain their existing enabled-guest lifecycle and panel actions.
Provider WASM account panels support local Connect/Disconnect and declared
application setup. Continuous executor scheduling is separate; authorized executors
can register through MCP. Policy and live capabilities are shown separately.

## Commands and events

The public Rust contracts are in `acheflow-extension-api/src/integration.rs`,
`interaction.rs` and `audience.rs`; UI/MCP actions are in
`acheflow-media-api/src/control.rs`. All host inputs carry `api_version`,
`workspace_id`, `extension_id`, `instance_id`, `request_id` and `now_ms`.

Guest inputs: `start`, one-second `tick`, panel `action`, `command`, subscribed
`event`, `http_result`, `websocket_open`, `websocket`, `websocket_closed`, `gap`.
`config` contains only this workspace's public settings. Network inputs and secret
handles are available exclusively in the client runtime. `storage` is private
per-extension session metadata; `secrets` lists available opaque handle names.
Only scene-capable guests receive a scene/revision snapshot.

| Host command name | Routed payload |
|---|---|
| `chat.send` | `channel_id`, `text`; `request_id` identifies the send intent |
| `chat.delete` | Personal action with `channel_id`, `message_id`, `request_id` |
| `user.timeout` | Personal action with `channel_id`, `user_id`, `duration_seconds`, `request_id` |
| `poll.create` | `channel_id`, `poll_id`, `question`, ordered `options`, `duration_seconds` |
| `poll.close` | `channel_id`, `poll_id`, `cancel` |

Guests publish capability-checked effects:

| Effect `type` | Payload |
|---|---|
| `channel` | `channel: {id,label,capabilities,constraints?}`; host supplies `extension_id` |
| `chat` | `message: ChatMessage` with provider message ID and normalized roles |
| `audience` | `sample: AudienceSample`, including optional scoped unique metric |
| `delete` | `platform`, `channel_id`, `message_id`, `all` |
| `delivery` | `request_id`, `channel_id`, `sent: true/false/null`, `external_id`, `error` |
| `poll` | `update: {poll_id,channel_id,external_id,state,votes,error}` |
| `donation` | `donation: {id,channel_id,display_name,amount_minor,currency,decimal_places?,message,occurred_at_ms}` |
| `interaction` | `action: register`, `interaction: {id,label,enabled,action?}`; or `action: trigger`, `id`, unique `event_id` |
| `status` | `state`, optional public `account` and `error` |
| `panel` | `panel: {extension_id,title,widgets}` |
| `failure` | bounded human-readable `message` |
| `scene` | `scene_id`, full `spatial`, snapshot `expected_revision`, stable `request_id` |

Channel capabilities include `chat.send`, `chat.delete`, `user.timeout`, `poll.create` and `interaction.triggered`.
A channel may advertise constraints such as `chat.max_chars`, `poll.max_options`,
`poll.min_duration_seconds`, `poll.max_duration_seconds`, `poll.max_question_chars`
and `poll.max_option_chars`; the host validates selected channels before dispatch.
Read subscriptions use `read.chat`, `read.audience`, `read.poll`, `read.donation`
or `read.interaction`, in addition to the explicit topic subscription. Domain
notifications include `chat.message`, `chat.deleted`, `chat.delivery`,
`audience.updated`, `poll.updated`, `donation.received`, `interaction.registered`, `interaction.triggered`
and `channel.updated`. Guests never consume their own emitted notification.

The channel registry drives UI selectors. `send_chat.targets=[]` selects all live
chat-capable channels; otherwise use their qualified keys `extension_id:local_id`.
One outgoing message contains per-target `pending/sent/failed/unknown` deliveries.
Receipts reconcile provider echo IDs. Cursor reads publish updated delivery rows
and echo tombstones (`merged_into`); incremental clients merge by message identity
and remove entries marked as merged. Full snapshots omit those tombstones. Retrying the same command intent does not
resend. An uncertain network outcome is never automatically retried as a send.

Polls use actual provider polls. Providers retain external IDs, periodically
publish votes and publish a final result after `poll.close` or native expiry.
`active/completed/failed` updates apply only to targeted channels of that provider;
completed targets are immutable. The host sums votes and preserves each target's
state/error. Missing final results show a visible warning after a 30-second grace, while
known external IDs remain available for recovery and closure.
It never substitutes chat voting. Interactions are namespaced; a user may register
an Acheflow interaction or bind an extension-declared interaction to a validated
scene/object rotation. Replayed trigger IDs do not repeat the action.

## Transport, credentials and sandbox

`http` effects declare `id`, `url`, optional `method`, `headers`, `query`, `body`
or `form`, and optional `capture` mapping secret names to JSON pointers. The result
contains `id`, numeric `status`, bounded `payload`, `retry_after`; transport errors
use status zero. Protocol-specific status handling/backoff belongs to the guest.
Manifest `secret_fields` maps handle names to JSON pointers and is always applied
to every response, even if a guest omits request-level capture. Additional request
captures may be declared for one operation. Captured string fields are stored by workspace + extension and replaced by null
before delivery. Example: `"capture":{"access":"/access_token"}`. Request values
may reference `{"secret":"access","prefix":"Bearer "}`; substitution happens
only in the host after origin validation. Do not put credentials in config/panels.

`websocket` opens an allowed WSS URL or closes with `close:true`. The host transports
JSON and answers protocol pings. `send` transmits JSON on the existing socket and
returns `websocket_sent` (transport acceptance, not provider delivery); optional
handshake headers and JSON messages support opaque secret references. Requests,
including substitution, are bounded before allocation; reserved transport headers
cannot be overridden. Connections/sends have ten-second deadlines. Service welcome/reconnect/keepalive messages are
interpreted by the guest. No redirects, HTTP, userinfo URLs or ungranted origins.
`storage` stores a JSON `value` up to 64 KiB for this workspace/extension/session.
Neither local storage nor credentials enter UI/MCP snapshots or exported workspaces.
The native execution runtime uses local credential handles, one workspace/account
per instance. macOS account panels commit credentials to Keychain and can restore
them into a matching runtime; browser account credentials remain in memory. Secret stores allow at most 32 handles of 8 KiB.
Credential replacement is local to the executor; dispose the old runtime and withdraw
its registration before connecting another account/generation.

The server accepts only declared public settings and rejects `secret: true` settings,
removed manual token fields and unknown extension configuration. There is no manual
Save on server / Remove credential UI, `set_extension_secret` action or
`configured_secrets` snapshot field. Client OAuth and local account panels are not
forwarded by the typed MCP adapter. Account UI is local to the client and does not
start an executor by itself.

wasmi 2.0.0 limits each call to 10 million fuel, 16 MiB linear memory, 1 MiB
input/output and 64 effects. Host JSON/copy/template work also consumes fuel. Queues
are bounded at 512; cursor gaps become visible errors. Stop cancels pending I/O,
drops subscriptions and rejects late instance publications. Streaming survives
extension failure. Guest HTML/JavaScript, filesystem access and media/GPU objects
are outside the ABI. Panels support labels, metrics, buttons, text inputs, choices
and HTTPS links restricted to declared service origins.

Export `memory` and `handle: () -> ()`; import from `acheflow`: `input_len() -> i32`,
`read_input(ptr:i32,capacity:i32) -> i32`, `emit_json(ptr:i32,len:i32)`. The Rust SDK
encapsulates pointer operations. Legacy low-level `matches`/`emit` template imports
remain testable, but are not the provider authoring path.

## Required verification

```sh
python3 extensions/build.py
cargo test --manifest-path extensions/Cargo.toml --locked
cargo test -p acheflow-client --locked
cargo test -p acheflow-control --locked
cargo test -p acheflow-server --locked
cargo test -p acheflow-ui --locked
```

Host integration tests load one real WASM fixture under independent provider IDs
and exercise fanout, receipts/echoes, partial failures, periodic/final polls,
donations, interactions, configuration, restart, cancellation and stale-instance
rejection. A boundary test rejects references to installed provider protocols in
production host/UI source. Provider-shaped fixtures do not prove live account access.


The client bridge currently forwards chat, audience, deletion and clear-chat events.
The shared `send_chat` command uses exclusive client instructions, with receipts and
merged echoes. Native provider poll commands, donations and provider interactions
have not yet been added to this bridge; they remain tested as pure server domain
logic and are not advertised as live client capabilities. Client runtime tests cover
real provider startup without authorization, two independent WASM fixtures through
real MCP, local identity/expiry/replay checks and cancellation of a real pending
transport connection. They do not prove live OAuth or provider access.
