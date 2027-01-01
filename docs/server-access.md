# Server device access

The studio HTTP API requires an authenticated device, including on loopback.
Static UI assets, `/healthz` and minimal `/api/server/info` discovery remain public.
Acheflow device sessions are separate from provider accounts and OAuth scopes.
After authentication, clients follow the server workspace. Devices without full
Apply grants receive a display projection with keys, transport URLs, extension
configuration and capability policy removed; scene/source details also require
studio or scene-control rights.

The server separates users and devices. Personal provider credentials stay on
each originating device; sending requires both current Acheflow `acheflow:chat_send` and
platform permission. Shared chat reading grants neither sending nor
moderation. The server collector has its own independently authorized service
account. See [extension ownership](extensions.md#connect-chat-and-send).

## Find your way around Network

- **Overview** shows the current device, workspace server and connection state.
  Administrators also see the coordinator, the registered servers, their roles
  and anchors. Recent discovery announcements indicate which servers were seen.
- **Servers** has one card per server and holds the anchor settings, server
  invitations, coordinator connection and server configuration.
- **Devices** shows your current device and profile. Administrators can remove
  devices connected to this server. You can also sign in with this device
  on a coordinator your server has already joined.
- **Participants** manages server users, grants, device limits and invitations.
- **Synchronization** shows saved projects, the shared catalog, project copies and workspace groups.

## Select a workspace

Open the workspace name in the sidebar. **Local drafts** opens an editable
copy on this device and stops following the server project. Changes stay
local until explicitly applied. Use **Workspace settings** to import,
export or save a draft. Choosing a project never publishes it or stops a
running stream.

**Network workspaces** shows the connected server's saved project when
available. Desktop also checks the joined coordinator and previously paired
studio endpoints advertised in the current network. Each studio must confirm
the device session and project identity. Selecting the entry resumes following
that project. Resolve conflicting edits before applying a change.

**Moderation** opens a network project without replacing the editor draft.
The coordinator must allow discovery and the studio must separately authorize
the device. Enter the studio's trusted HTTPS address if the directory does
not supply one. Browser clients need the studio to allow their origin.
Only actions permitted by both sessions and the platform are available.
**Return to workspace moderation** leaves this view.

## Link accounts for a shared project

Upgrade the participating servers together. Anchored project requests and
program frames use revision 2 of their respective transports. Configure a
directional account link on every potential receiving host, including each
candidate leader. The owner can do this through the authenticated access API.
Verify the originating server and user IDs with that administrator using
`GET /api/access/session` on the originating account. Check the project ID on
both sides. Choose a local project member in `GET /api/access/users` whose
permissions set the receiving limit. Use a dedicated account with the minimum
rights required. Never exchange device tokens.

Send `POST /api/access/links` on the receiver with the usual authenticated
request headers and a JSON body like this one.

```json
{
  "server_id": "<origin-server-id>",
  "user_id": "<origin-user-id>",
  "project_id": "<shared-project-id>",
  "local_user": "<receiving-user-id>"
}
```

Review links with `GET /api/access/links`. To withdraw a link, submit the
same keys with `local_user` set to JSON `null`. Repeat for each project.
Matching names, shared server membership and discovery grant no account
access. A link cannot log in locally or authorize a personal device.

Anchored discovery, subscriptions, job listings and catalog requests use
a live return trip to the originating registry. It resolves membership,
roles, denials and device restrictions for the request. The receiver applies
its own member's current limits. Role definitions remain local. Missing
confirmation blocks the request. Refresh after reconnection. Program frames
also require a matching project link and a current requesting session at
delivery. A queued chat or interaction command needs its original authority
and the current executor assignment. Changes to the originating user's
policy invalidate older pending commands even if access is later restored.
Standalone projects continue to use local access rules.

## Edit a shared project

With workspace voters configured, open **Network → Synchronization → Shared
projects** on a studio in the workspace. A device with workspace management
permissions can **Refresh catalog** and **Publish local project** once per
project identity. The workspace leader commits the layout through the voter
group. Keep the leader and a majority reachable. Remote requests also require
the authenticated anchor transport.

Choose a project to open its current revision. Select a scene to edit its
primary viewport with the Studio canvas and layer inspector. You can also add
horizontal or vertical scenes, rename or delete scenes, and undo layer edits.
The canvas uses placeholders for local inputs. **Save project** checks the
revision you opened. If another editor saved first, keep a separate note of
your changes, then use **Discard changes** to reload and reapply them. The
catalog accepts up to 64 projects and a serialized save command of up to
24 KiB per project.

For a rendered preview, activate the required inputs on this studio and
select a compatible local source for each missing binding. Automatic matching
requires the same project and source identity. For a different project, choose
each binding explicitly. Bindings apply to this run only. Ingest credentials,
device settings and output destinations stay on the studio.

Stop Live before starting a shared preview. Relay can continue. Save edits,
then choose **Preview** beside the scene. The preview uses the selected
revision and local inputs without starting output encoders. Opening another
project or saving changes leaves that preview running. Use **Stop shared
preview** before starting another run. After reconnecting, refresh the catalog
to see the current run. Use **Project copies** for explicit imports.

### Job status and remote frames

Changing the project view affects only the current client. Use **Overview**
to check the workspace, project and connected server. **Network → Servers**
also shows load for other saved endpoints of the same workspace when this
device has media management permission on those servers. A hosted browser
uses its own server. Changing servers or losing access clears the graph.

Workspace managers can compare **Task hosts** across the workspace. An
unavailable host may still be running jobs. The read-only
`/api/server-membership/jobs/hosts` POST accepts the same target as the local
query below. In reward bindings, choose the source by server and instance.
Check the executor before triggering an interaction on another device.

On the target studio, POST the active `workspace_id` and `project_id` to
`/api/server-membership/jobs` with workspace management permissions. The reply
identifies the host and lists local job IDs, generations and health. Match
the target and host as well as the generation when comparing observations.

In a workspace with voters, the host reserves each render orientation,
publishing destination index within that orientation, and relay input protocol
and port through the workspace quorum before starting workers. Each project
has its own reservations. A leadership change preserves them. Existing media
can continue without a majority. New starts require a committed reservation.

To move a job, stop it on the owning studio before starting it on the new
studio. If a studio crashed or stopped while disconnected, restore its saved
server identity and reconnect it. POST the affected `workspace_id` and
`project_id` to `/api/server-membership/jobs/reconcile` on that studio with
workspace management and media management permissions. A 204 response
confirms the quorum accepted the current local jobs and released unused
reservations. Retry after quorum recovery if unavailable. An unreachable
owner retains its reservations until it can confirm the stop.

POST to `/api/server-membership/jobs/rules` with `action` set to `start` and
`poll` set to an extension subscription with one rule or reward binding.
Use the workspace leader for command dispatch. The worker rechecks the
initiating device grant on each poll. To stop it, send `action` set to
`stop`, the returned `id` and `generation`, and the project `target`.
Workers survive client navigation. The workspace quorum records the cursor,
source identity, owner and generation. After a restart or leadership change,
start the rule again on the current leader with a valid device grant. For
the same rule and source generation, polling resumes at the later of the
saved and supplied positions. A different source generation starts a new
cursor. The previous leader cannot advance the checkpoint.

For a rendered snapshot, POST `workspace_id`, `project_id`, the rendering
studio’s `server_id` and the current `run_id` to
`/api/server-membership/program-frame` on a connected peer. This requires
workspace management, **View studio** and **Read chat**. The studio polls
the anchor over an outbound connection. A dedicated encrypted frame request
returns one JPEG up to 320 × 180 pixels. This endpoint provides no audio.
The original compressed Relay preview remains available on the relay host.


## Connect devices

The desktop that launches its own server reads its protected local owner authority
and connects as **Local server owner**. On macOS the desktop also attempts to save this authority in the
OS vault for reconnection to a detached server. A busy vault does not block
access to the child in the current desktop session. Merely discovering an unrelated
server on localhost grants neither authority nor process ownership.

In **Network → Devices**, use **Your profile & devices** to change your
display name or **Link my other device**. A device link attaches another device to
your user with the issuing device’s current permissions. Use it only on your own
devices: linked devices share an Acheflow identity. Platform accounts remain device-local,
and linking never combines device permissions.

To add someone else, open **Network → Participants** and use **Invite a participant**, choose a preset and select
**Create invitation**. This always creates a separate user, even if names match.
Quick invitation presets copy individual grants into their respective scopes.
For ongoing role assignments, create a user under **Server users** first.
Viewer and Scene operator open Live. Chat and Moderator open Moderation.
Relay operator opens Relay. Operator and Administrator include all three view grants.
Under **Customize permissions**, select **Project view permissions** and the individual
actions the participant needs. For example, grant Moderation and Read chat
for read-only chat. Deleting messages also requires Delete chat messages and
the corresponding platform rights.

### Projects and views

Open the workspace switcher to choose a local draft or a network workspace.
**Saved server projects** lists projects the current device can inspect.
Open one to see its type and revision. Editors can update the JSON settings
of an inactive project. Save before switching. **Make active on server**
changes the shared project and starts following it on this client.
A running production or active extensions can prevent this change.
Creating a project requires server configuration and workspace management
rights. Check required services next to each type before creating it.

Live and Relay projects open their respective studios. Both can offer
Moderation. The sidebar selects an available view automatically. Use
**Project view** when several qualify. The selection applies to this
user, device and project. A grant alone is insufficient. The view also
needs a compatible project, [ready services](local-server.md#configuring-a-running-server)
and a usable section. Extension views require a live instance. When
access changes the client checks the selection again. Network and Settings
remain available if no view qualifies.

Server APIs still check each action independently.

For an audio monitor, grant Live, studio viewing and audio monitoring.
Mixer shows levels and monitoring controls. Editing the mix requires
workspace management permissions. A viewer with only Live and studio
viewing has no mixer controls.

The server requires access store version 9 and active workspace store version 3. An older or incompatible file
blocks startup and remains untouched. Keep the existing directory private.
Start the local server with a fresh configuration in an empty directory,
bootstrap the owner, recreate settings and projects, then invite users and
pair each device again. The new server has a different identity. No external
server is required.

Share the code privately. Open the server in a browser to see **Connect this
device** and the language selector. Enter a device name and the code, then select
**Connect device**. The browser then shows the pages and controls available to
that device. Disconnecting or losing access returns it to the pairing screen.
On the desktop, enter the device name and code in **Network → Devices**.
Codes expire after ten minutes and work once. Pairing accepts ten attempts per
peer IP per fifteen minutes; reverse-proxy clients share the proxy's peer budget.
Forwarded headers do not grant trust.

Remote browser clients need trusted HTTPS, for example a Tailscale Serve HTTPS
address. Native authorization accepts HTTPS or loopback HTTP and does not follow
redirects or use an HTTP proxy. Browser sessions use a host-scoped
`HttpOnly; Secure; SameSite=Strict` cookie with a thirty-day lifetime. Same-origin
pages restore it after reload. Static clients on a different explicitly allowed
UI origin keep a Bearer token in memory and need a new invitation after reload.
No token is put in a URL, workspace export, localStorage or IndexedDB. macOS native
sessions use one separate OS-vault container with endpoint-scoped entries, inaccessible
through provider workspace storage. Linux and Windows retain device tokens
in memory only, even when [provider credentials](extension-authorization.md#storage-and-lifetime)
persist across restarts.
Native device-session reads and writes run off the UI executor so an OS-vault
permission prompt does not block the studio interface.

For a standalone headless server, obtain `owner_key` locally from its private
access file: settings `server.json` use `server.access.json`. Use the setup key in
the pairing form to create an administrator device. Subsequent devices should use
participant invitations or explicit own-device links. The setup key is never printed to startup logs or served over HTTP.
The file contains recovery authority and session/invitation hashes; protect it and
its backups as administrator credentials. On Unix it must be a regular private
file (0600). On Windows keep its directory private through inherited ACLs. Startup
fails closed on corruption or unsafe Unix permissions rather than resetting access.

## Run a dedicated coordinator or anchor

Start `acheflow --server --infrastructure-only --config network.json` or
`acheflow-server --infrastructure-only --config network.json`. Use the same
config path on restart to retain the server identity and network directory.
Include the flag on every launch. Omitting it starts the full studio server.
Join the network and assign anchors as described below. The flag does not
assign a network role or grant any device moderation permissions.

The node serves device access, the directory, anchor transport and authorized
moderation APIs. It leaves the local project and installed extension packages
unopened. It runs no RTMP listener, media processing, workspace voters,
extension guests, client executors or MCP service. Use studio servers for
workspace voting and execution. If switching an existing studio, first move
its workspace voting assignments to other servers to preserve quorum.

Authenticated `GET /api/workspace` reports `infrastructure_only: true` and an
empty project. The public `/api/server/info` reports RTMP port zero. Older and
full studio servers omit the workspace flag.

## Install and recover a studio network

1. Start a standalone studio with a new configuration directory. Pair the
   owner locally, import the project once and check its IDs in **Overview**.
   Restart with the same configuration. Confirm the saved revision before
   enabling integrations or starting outputs. See [v2 storage](settings-persistence.md).
2. For a network, run a full studio on the public integration host if it will
   collect chat. Configure trusted HTTPS. Keep capture devices and output
   credentials on the local production server. Join the production server
   and optional Relay as described below. Each host needs its own directory
   and identity. Use the same workspace and project IDs for shared work.
3. Pair the desktop with the server that will receive its executor offers.
   Enable the client extension and approve its specific action. Grant a
   moderator access separately on each monitored server. Check the program
   preview, interaction status and output at the receiver before going live.
4. Save private backups of the stopped server's configuration directory,
   including the access file, project, journals and both Raft directories.
   Preserve the platform credential vault. Restore only to the same stopped
   host identity. Never run two copies with the same voter identity.
5. If the coordinator goes offline, keep existing outputs running. Check
   the actual receiver and each task owner. A workspace with a reachable
   majority can still make decisions. Otherwise wait for quorum before
   changing assignments. Restore the coordinator at its original address
   with its existing files. Confirm the roster and job generations, check
   command receipts and reconcile stopped jobs as described above. An
   unknown receipt needs investigation before repeating any external action.

Upgrade the coordinator, anchors and members together. Enrollment checks
membership protocol 2 before sending an invitation. The coordinator and
members exchange the `X-Acheflow-Membership` header during enrollment,
discovery and roster reads. A proxy must preserve it in both directions.
HTTP 426 indicates incompatible versions. Check all versions and proxy
headers before retrying. Keep existing access files and invitations private.

## Connect servers

1. On the coordinator, open **Network → Servers**, select the
   participating server's role and select **Invite server**. Share the one-use
   code privately. It expires after ten minutes.
2. On the participating server, sign in as the server owner. Open
   **Network → Servers → Join a coordinator** and enter the coordinator's
   address, a name for this server and the server invitation code. Select
   **Join coordinator**. Use trusted HTTPS for a coordinator on another machine.
   Loopback HTTP accepts literal loopback IP addresses.
3. Use the coordinator's **Servers** list to change a member's role or remove
   it. Members refresh their saved roster automatically. While a coordinator is
   unreachable, the panel labels the saved list accordingly. When a member
   learns its access was revoked, it clears the list.

To leave from the participating server, select its local workspace, sign in
as its owner and open **Network → Servers → Disconnect from coordinator**.
Check the coordinator address and confirm. This works from a saved roster
when the coordinator is offline. The server discards its local link and keeps
its projects and device access. An administrator must separately remove the
old member on the coordinator before inviting the same server again.
Remove anchor and voting responsibilities before leaving the network.
For pending or revoked connections use **Clear saved connection**.

The participating server keeps its dedicated coordinator credential in its
private access file. Protect this file and its backups as administrator
credentials. Server membership roles describe the members in the roster. Use
the **Project view** menu to change the view on this client.

To manage the directory from a participating server, sign in to the
coordinator with **Manage device access**. In the desktop app, open
**Network → Devices → Coordinator access**, enter a device name and select
**Sign in with browser**. The browser opens the coordinator, where you need
an active session with **Manage device access**. Check the profile and device
name and compare the code shown in both apps. Select **Allow sign-in** or
**Decline**. Approval links the desktop to the browser's Acheflow profile
with the permissions of the approving device. The request works once and
expires after five minutes.

To enter a device invitation instead, sign in as an administrator on the
coordinator. Open
**Network → Participants → Invite a participant**, enable
**Manage device access** under **Customize permissions** and create a device
invitation. Return to the participating server and open
**Network → Devices → Coordinator access**. Enter a device name and the device
invitation code, then select **Sign in to coordinator**. Use **Network → Servers**
to issue server invitations, change roles and remove members. For cross-origin
browser sessions, the coordinator must trust the UI origin through
`ACHEFLOW_UI_ORIGINS`.

Open **Network → Synchronization** to compare projects. The panel shows the saved project and revision on both servers. In **Project
copies**, an administrator with workspace management permissions can review the
coordinator project and save a copy on the participating server. The review
lists scenes, sources and missing local bindings. Saving checks both server
revisions and the revision of the existing copy. Review again after a conflict.

The copy contains scene layouts, source identities and canvas settings. Each
server keeps its ingest endpoints and keys, outputs, device bindings, extension
settings, account credentials and local channel permissions locally. Saving a copy
leaves the running workspace and editor drafts intact.

Open **Configure local bindings** on the saved copy. For each shared source,
choose a compatible source already saved on this server. Matching source IDs
are preselected. Each local source can be used once. Add missing inputs in
Studio and save the workspace before returning to the copy. Source settings
stay local and scene references keep the shared source IDs. Unused local
sources are preserved and get a new ID only if their old ID is taken by the copy.

**Apply saved copy** is a separate action. Use the same project ID, stop Live or
Relay, and deactivate connected inputs and running extensions before applying.
**Restore previous copy** swaps the two saved revisions. Apply the restored
revision explicitly if it should replace the saved workspace.

Workspace voters and device permissions remain shared across projects.
Each project has its own execution rules, assignments and delivery receipts.
Switching projects withdraws the previous project's executor registrations.
Open **Shared executor rules** on the active workspace leader when workspace
voters are configured. For a workspace without configured voters, open the panel
on the coordinator. Select the permitted provider, account and channel
combinations and their capabilities.
These rules limit registered server and client executors and preserve their
local grants and provider authorization. An empty list blocks registered
execution. **Local permissions** uses the server's own settings. The rules
use stable channel IDs across broadcasts. Personal chat sending uses its
separate authorization flow.

In the platform chat composer, use **Sender** to choose your device account
or an authorized executor. Fresh announcements for the same project list
eligible executors on connected servers, labeled by server. A channel can have
one chat collector and senders using distinct accounts. Selection is bound to
that server process, connection and generation. If it disconnects, restarts or
loses sending permission, select a sender again. Commands without a sender use only local
executors and require an unambiguous executor for each target channel.

The coordinator hands each remote send to its designated server once and
returns the executor's result to the origin. Both servers check the active
project. The coordinator checks the current shared rules and the destination
checks the selected connection and its local authorization before queuing the
send. Each server keeps its 256 most recent outgoing remote sends and their
results in a private per-project journal. The coordinator records each handoff
before replying and keeps routing records for ten minutes. The sending server
keeps collected receipts until the coordinator acknowledges them.

After a coordinator restart, commands still waiting for handoff are rejected.
Handed-off commands without a recorded receipt show an unknown outcome and
are never issued again. A restart of the origin alone restores its pending
sends and queries the same coordinator records using the original request IDs.
Stored sends and receipts are scoped to their original coordinator.
Check the platform before submitting a new send with an unknown outcome.

Joined servers receive shared rules at the next successful discovery refresh
for the same active project. They persist the applied rules and keep them
during a temporary disconnection. A revoked capability cancels queued
instructions. Work already handed off can have an uncertain outcome. Newly
granted capabilities are checked at the next executor registration.

Project copies show the rules that were current when the coordinator exported
them. Applying or restoring a layout preserves the active rules. Managed server
collectors currently require chat read.

When multiple joined servers configure the same platform channel, the
coordinator assigns one collector. A server needs an enabled extension and its
own authorization for the channel. The provider card shows **Waiting for channel
assignment** while another server holds the assignment or the coordinator
cannot grant one. A replacement can take over after the previous assignment
expires. Servers following the same saved project ID receive the common feed,
single-message deletions and channel-wide clears. A clear applies to messages
before its position in that channel's shared feed.

A member can catch up after reconnecting, including after a coordinator restart.
The coordinator retains up to 2,000 events or 8 MiB of recent history for its
active shared project and remembers recent event identities for deduplication.
Its private chat journal is stored beside the server access file. Protect it
and its backups as chat history.

In **Moderation → Event history**, users with interactive view or management
access can browse donations, interaction requests and results, and platform
polls for the active project. **Client execution** shows each accepted device
receipt with the action, provider and result. The authenticated device must
hold the current execution lease in the active project. Client execution
records omit message text, account details and provider receipt IDs. An interaction request
appears separately from its result. Poll history shows state and vote-count changes per channel,
including the final result when the provider reports it.
When a donation provider reports a correction, **Donations** retains the
original and shows the correction with its source revision.
**Live formats** shows when each horizontal or vertical format starts and stops,
including preview runs. Each record identifies its originating server.
**Relay routes** records the start and stop of a route in the project that
started it. The history shows the input protocol and port and omits destinations
and stream credentials.
Without anchors, connected servers forward observations to the coordinator.
The sender stages observations on disk before delivery. Pending observations
resume after restart when the same network, workspace and project are active.
With anchors, each server records its observations locally and queues encrypted
delivery to servers that advertise event support in the same active workspace.
A recipient acknowledges an observation after storing it. The sender retries
pending deliveries after restarting. Earlier coordinator history remains
available under **Coordinator project history** while the coordinator has the
same active project. The journal keeps up to 1,000 records within 4 MiB per
project and deduplicates recent events after retry and restart.

In **Moderation**, use **Monitor server** to select the workspace server or
enter the address of a Live or Relay server. Pair with a device invitation
from that server. For browser access, the remote server must trust the UI
origin through `ACHEFLOW_UI_ORIGINS`. Preview and analytics require
**View Studio**. Remote interaction status requires interactive view or
management permission and is read-only. The remote server must have the same
active workspace. Chat and event history use the workspace server.

Select **Platform chat** in the same panel to browse the coordinator’s shared
chat history with the chat read permission. Deletions and channel clears appear
as separate entries. Earlier pages hide the authors and text of messages
removed by moderation. Chat history uses the retention limits of the shared
chat journal above.

Select **Team chat** in the same panel to exchange messages with people on
servers in the same workspace, including those running different projects.
Grant **Read team chat** and **Send team chat** independently when inviting
devices. The sending server takes the author from the device’s signed-in
profile. The coordinator confirms the write and stores the message in the
workspace team chat journal. If confirmation is lost, retry the same draft to reuse its
message ID. Confirmed messages survive a coordinator restart within the journal
retention limits. Drafts are held in the open chat panel.

Server reports for platform chat, team chat, donations, interactions and polls use one
versioned message envelope. The sender supplies the project, message ID, topic,
source timestamp and payload. The coordinator authenticates the sender and
routes supported topics to their handlers. Each handler validates its payload
and keeps its own history position. Unsupported topics have no effect on a
receiver, and action commands use their existing authorization paths.

Nodes advertise their active workspace ID, protocol versions and message topics
every five seconds while connected. Switching the active workspace triggers an
immediate refresh on a participating server. The coordinator shares current
announcements with members and expires them after twenty seconds without renewal.
The **Active workspace groups** section in **Network → Synchronization** groups fresh server
announcements by workspace. **Supported server messages** shows the individual
announcements. The network roster continues to synchronize across groups.
Project chat, events and remote chat execution currently use the group with the
coordinator's active workspace. A remote chat receiver checks the workspace on
each assigned command before execution. Remote chat commands require protocol
version 4 on both servers. Without voters, the coordinator holds the
handoff while it challenges the originating server through its outbound
polls. The answer must match the pending request and current device policy.
A coordinator issuing its own command checks its local registry directly.
The executor checks the [account link](#link-accounts-for-a-shared-project)
and current channel authorization before dispatch. A missing confirmation
can leave an unknown outcome. Check the original receipt before retrying.

Under **Active workspace groups**, select **Configure workspace voters** on
the coordinator or sign in to it from a member with **Manage device access**.
Select servers currently active in that workspace. A configured voter stays
on the list after it disconnects, changes workspace or is removed from the
network roster. The majority is half the configured list rounded down plus one.
The initial voter configuration starts a Raft group for that workspace.
The leader commits shared executor rules and command assignments with the
configured majority. If the leader goes offline, the remaining majority can
elect a successor and continue editing. Configured workspaces start with an
empty shared grant list until the leader saves a policy. Shared policies are
available on the voters and servers already following the workspace log.

Edit an existing voting set on the active workspace leader. The workspace
logs the requested set, synchronizes new servers as learners and lets OpenRaft
commit the new membership. The leader stays in the requested set. Switch to
the server hosting the workspace to see the committed revision. Changes keep
the shared rules and existing command assignments, including assignments to
servers that stop voting and remain enrolled.

To remove the current leader from the voting set, open **Transfer workspace
leadership** on that server and select another voter. The target must be
reachable and caught up. Once the target commits an entry as leader, open
the voter settings on that server to remove the former leader. A second
transfer request is rejected while a transfer is in progress. If the selected
server drops out before committing, the remaining majority can elect a
leader and resume editing with the committed rules and assignments.

On the active workspace leader, open **Automatic voter replacement** to set
the offline interval and authorize standby servers in order of preference.
The initial interval is 30 seconds. An empty list disables replacement.
An eligible standby first follows the workspace log as a learner. After a
voter has been unavailable for the configured interval, the leader proposes
one replacement using a caught-up standby. The current voting majority must
commit the proposal before OpenRaft changes the voting set. The size of the
voting set stays the same, and a promoted server is removed from the reserve
list.

The same policy is available through
`GET /api/server-membership/workspaces/{workspace_id}/voter-replacement` and
`PUT /api/server-membership/workspaces/{workspace_id}/voter-replacement`. Send
the last returned `revision`, `offline_after_secs` between 10 and 3600, and
`standby_ids` in preference order.

Administrators can read or replace the assignment map through
`GET /api/server-membership/command-assignments` and
`PUT /api/server-membership/command-assignments`. Use the active `workspace_id` and `project_id`,
the last returned `revision`, and an `executors` map from command names to
server IDs in the workspace voting set.

For `chat.send`, an assignment limits remote chat senders to the selected
server. In a workspace with a quorum, participants exchange remote chat work
with that workspace's leader through the anchor transport. The server receiving
a command confirms its assignment revision with the leader before issuing a
local send instruction. The leader, sender and receiving server must be active
in the same workspace and project.

The workspace quorum records the command identity before handing off remote
chat, then replicates executor acceptance and the delivery result. The
receiving server can report to the next leader using the original handoff
identity. A handoff with no confirmed outcome expires as unknown. A later
receipt can resolve that outcome. Message text stays out of the replicated
receipt log.

In a workspace with a quorum, **Interactions** shows available server and
client executors. Select a destination when several executors support an
interaction. An `interaction.trigger` assignment limits the selection to
one server, including its authorized clients. Server bindings must be enabled
on the selected server. Client extensions must advertise and have permission
for `interaction.trigger`. A command targets the selected client generation
and connection. The workspace quorum records the handoff and result under
one command identity across leadership changes.

In **Servers**, enable **Anchor server** beside any server with a stable HTTPS
address and save that address. You can mark multiple servers. The network
roster distributes the addresses independently of broadcast roles and
workspace voters.

Admins can test the anchor route with `POST /api/server-membership/anchor-probes`
on the sending server and a JSON body of `{"server_id":"<recipient-server-id>"}`.
Both participants must have the same active workspace. The response identifies
the relay that queued the probe. Read `GET /api/server-membership/anchor-probes`
on the destination to confirm receipt by probe ID. Participants make outbound
requests and anchors queue encrypted probes in memory. The network coordinator
issues short-lived transport credentials. Without configured anchors, remote
chat for a workspace quorum uses the network coordinator's mailbox. Chat in
workspaces without a quorum and project events retain their existing
coordinator routes on networks without anchors.

On a network with anchors, senders try the configured anchors first. If none
accepts within the routing deadline, the network coordinator can queue the
same encrypted packet on its known membership endpoint. Recipients check
both types of queues so they can finish deliveries that were sent during
an outage. Relay priority does not change the network directory authority.

An anchor also stores a read-only replica of the network directory. In
**Network → Overview**, its connection status shows the replica's roster revision and
whether it matches the most recently confirmed coordinator state. The replica
holds membership, anchor addresses, workspace voter lists and peer credential
verifiers. The coordinator retains its pending invitations, device credentials
and transport signing key locally. A network revocation removes the peer from the
next replica. Removing a server's anchor designation clears its local replica.
In the original configuration the coordinator manages the directory and
issues credentials. Directory voters are separate from workspace voters.
After legacy writes are sealed, recovery requires a matching checkpoint,
a ready anchor and a certificate from a majority of directory voters.
A verified replica alone cannot authorize writes. A certified leader can
commit membership changes. Losing the issuer before sealing remains a
[recovery gap](roadmap.md#multi-server-operation).
The directory keeps a stable network ID separate from the coordinator's
server identity. Existing directories retain their original network ID.
Transport credentials and outgoing journal deliveries use that ID across
restarts. An unexpected coordinator or network identity in a roster refresh
is rejected. Members pin the directory signing key and verify later snapshots.

Each server also has a signing key for quorum traffic. During discovery,
the coordinator verifies possession and includes the public key in the signed
directory. A restart or planned transfer preserves the keys. Removing a
server removes its key from the next roster. Members retain their last verified
public-key directory during an outage.

To move the directory, open **Transfer network coordination** on the
coordinator, select a configured anchor and confirm. The destination must
answer a signed readiness check with its current replica and own signing key.
After confirmation, the previous coordinator serves the signed transition
while the anchor takes over. Keep the previous endpoint reachable until the
members have reconnected. A member can follow consecutive signed transitions
if the intermediate endpoints are still reachable. The former coordinator keeps
its local workspace. Shared project journals are governed separately.

On a network with anchors, **Team chat** saves messages and the delivery queue
on the sending server. The queue includes peers that advertise team chat
support in the same active workspace when the message is sent. Upgrade the
participating servers before enabling this route. Each recipient acknowledges
the message after storing it. The sender retries outstanding deliveries after a
restart and the recipient deduplicates messages within its journal retention
window. The confirmation in the composer means the message was queued locally.
To view earlier messages still stored on the coordinator, choose
**Coordinator chat history** when it has the same active workspace.
Project observations have their own journal view and delivery capability.
Execution commands continue to use the coordinator routes.

For `GET /api/project-events`, supply `workspace_id` and `project_id`.
For workspace team chat, use `kind=team_chat` and omit `project_id`.
Each journal has its own cursor, retention limit and duplicate detection.

A joined server can pull an active project and a selected set of topics through
`POST /api/server-membership/subscriptions`. It submits the returned cursor on
the next request, including after a reconnect. One cursor carries independent
positions for platform chat, team chat and project events. Use a fresh subscription when changing
projects, coordinators or topics. Responses identify unsupported topics and
history gaps so the recipient can distinguish an empty page from missing history.

## Permissions

Grants are independent. **Manage device access** does not imply other rights;
administrators can invite/revoke only within their own permissions. Revocation
invalidates issued invitations and withdraws the device's Studio executor
registrations. New requests then fail; provider writes already in flight cannot
be undone. A device may disconnect itself. Local recovery authority cannot be
revoked remotely. Any authenticated user can list their own active devices and
revoke a linked device, including one with more permissions; this does not grant
the caller any of those permissions. Changing a display name never changes
ownership or permissions.

### Manage users and device limits

In **Network → Participants → Server users**, select **Create user**, enter
a name, choose grants and save. An empty set is valid. **Refresh** reloads
the directory. Use the user ID to distinguish identical names. Under
**Manage**, save any changes before choosing **Invite device to this user**.
Give the code only to that user. Anyone redeeming it joins their account
and inherits future grants. The participant enters a separate device name.

Open **Roles and templates** and choose the server or project section.
Create a role with a name and explicit grants, or open a template, enter a
role name and choose **Create role from saved template**. Save any changes
to template permissions before copying. Editing a template leaves existing
roles unchanged. Editing a role changes access for all assignees. Confirming
removal clears its assignments. A role name never conveys ownership.

Under **Manage**, select any number of roles in each section. **Server
permissions** cover administration, package installation and upload, team
chat and project view permissions. For users with several project assignments, select a project ID and save the changes before editing another membership. **Studio project access** enables a separate set of
roles and permissions for the current Studio project. Turning it off and
saving removes only that membership. The editor shows the active project ID.
Switch projects and refresh the directory to edit another membership.
The same user can direct one project and have read-only access to another.
Grant access to the view separately from the actions a participant needs.

Session permissions combine server rights with rights for the active
project only. The server checks the current registration, roles, denials
and device restrictions again on each request. Losing access ends affected
audio and Relay preview streams. An invitation with project grants keeps
the project ID from issue time, even when redeemed after a switch.
A server-only invitation creates no project membership. A project change
during a request can require a refresh.

The server owner retains built-in Studio recovery permissions across
projects. Device limits still apply to paired owner devices. Only the local
owner credential can change those limits or grant new custom permissions
to the owner. The owner account cannot be removed through user management.

**Individual grants** add to the union of assigned roles. **Explicit denials**
block the selected actions from every source in that scope. Removing one
role leaves other sources intact. Removing a denial restores only rights
still granted and allowed on that device.

Open a device by name and ID to restrict it. **Use an allowlist** limits
access to selected permissions. An empty list blocks every grant.
**Remove allowlist** restores inheritance. **Device exclusions** always win.
Save device limits to apply them. A device can never gain a permission
the user lacks. Self-service links and desktop browser approvals start with
an allowlist of the rights selected or approved at pairing.

Administrators can manage another non-owner user only when their effective
permissions cover the previous and proposed assignments in every affected
project. This includes denied grants, role changes and device restrictions.
Server administration alone gives no authority to assign project rights. Changing grants cancels
pending codes issued by or targeting that user. Changing device limits
cancels codes issued by that device. **Remove user** requires confirmation
and revokes all registrations for that user. Personal bindings remain
inaccessible under the retired ID. To revoke just one registration use
**Devices**. Pairing again creates a fresh device ID.

User identities remain after device revocation for stable future account ownership.
The store limits retained users to 1,024 and active devices to 128.

| Permission | Operations |
| --- | --- |
| View studio | Counters, image previews, public scenes and visual documents |
| View interactive | Polls, rules, donations and interactive state |
| Read chat / Send chat | Independent merged-chat read and typed send rights |
| Delete chat messages / Timeout chat users | Independent `acheflow:chat_delete` and `acheflow:user_timeout` grants for [personal moderation](extensions.md#moderate-chat). Both require Read chat. |
| Send chat as the server | Send through a shared integration, or claim and report delegated sends from a Studio executor that can run extensions |
| Control scenes | Existing spatial-scene commands |
| Start / stop media | Stop/restart outputs and refresh encoder capabilities |
| Manage Relay | Create and stop relay routes and see their connection details |
| Listen to live audio | Open an audio monitor when View studio is also granted |
| Apply workspace configuration | Full Apply/Start, together with scene/media/extension configure/run grants |
| Control interactive | Create/close polls; scene-driven rules/actions also need scene control |
| Configure extensions / Run extensions | Separate public configuration and enable/disable/executor rights |
| Upload extensions / Install extensions | Independent staged ZIP upload and activation grants; execution requires separate approval |
| Manage device access | Invitations and revocation for other users |
| Configure server | Read and change server listener settings |
| Read server logs | Read server diagnostics |

Full Apply/Start contains sources, outputs and extensions, so it requires every
corresponding management grant. A narrowly granted scene operator uses scene
commands rather than replacing the entire configuration. Generic guest panel
events require configure/run, server chat send, scene and interactive management because
panels can invoke their declared effects.

Read and command responses are filtered on the server. Viewers do not receive
extension settings/account details, raw chat or private errors without the
corresponding rights. Studio preview includes rendered overlays: chat-read denial
cannot hide text already visible in video pixels. Provider tokens and stream keys
are never included in device/session responses.

The server persists and synchronizes its shared workspace. Explicit server-owned
integrations execute once on the trusted server; existing local accounts remain
on clients unless an administrator explicitly uses the
[trusted-server account connection](extension-authorization.md#connect-a-trusted-server-account).

## HTTP and MCP

Native/API clients send `Authorization: Bearer <DEVICE_TOKEN>`. Mutations also need
`X-Acheflow-Request: 1`; JSON endpoints need `Content-Type: application/json`.
Browser origins must match the public HTTPS host or be explicitly configured with
`ACHEFLOW_UI_ORIGINS`. Loopback HTTP origins are permitted for local development.
Preserve `Host` through a reverse proxy, or configure the actual UI origin
explicitly. `X-Forwarded-*` never authorizes requests. CORS permits the explicit
request/auth headers for allowed origins, without cross-origin cookie credentials.
Access responses are non-cacheable. Unknown API routes are denied by default.

| Endpoint | Operation |
| --- | --- |
| `POST /api/access/pair` | Exchange `{code, name}` for a session and secure cookie |
| `GET /api/access/session` | Read user/device/server identity, expiry and exact grants |
| `PUT /api/access/profile` | Update the caller’s display name with `{name}` |
| `POST /api/access/link-invitations` | Create `{permissions: [...]}` for the caller’s own user; grants must be a nonempty subset of the issuing device |
| `GET /api/access/my-devices` | List the caller’s active linked devices without tokens |
| `POST /api/access/invitations` | Administrator: invite a new participant with `{permissions: [...]}`; return the code once |
| `GET /api/access/users` | Read the audit, active project ID, owner ID, actor permissions, active definitions, roles, users and active device/limits pairs |
| `POST /api/access/users` | Create a user with `{name, server, projects}` and return the user ID |
| `PUT /api/access/users/{id}` | Replace name and both assignments together |
| `POST /api/access/roles` | Save, copy or remove a role or template and return its ID |
| `DELETE /api/access/users/{id}` | Remove a user and revoke all their devices |
| `POST /api/access/users/{id}/invitations` | Issue a one-use code for an existing user |
| `PUT /api/access/devices/{id}` | Set `{"ceiling":{"only":["acheflow:chat_read"]},"exclusions":[]}` or use `"unrestricted"` as the ceiling |
| `GET /api/access/devices` | List paired devices and grants without tokens |
| `DELETE /api/access/devices/{id}` | Revoke a device and its outstanding invitations |
| `GET /api/access/personal-accounts/{workspace}` | List only the authenticated user’s personal account metadata |
| `POST /api/access/personal-accounts/{workspace}/{provider}` | Retired: returns 410; reauthorize locally on each device |
| `DELETE /api/access/personal-accounts/{workspace}/{provider}` | Disconnect the caller’s binding with `{expected_version}`; report credential cleanup separately |
| `POST /api/access/server-accounts/{provider}` | Revalidate and connect a workspace account; ExtensionsConfigure + ExtensionsRun required |
| `DELETE /api/access/server-accounts/{provider}` | Remove server credentials after stopping collection; ExtensionsConfigure + ExtensionsRun required |
| `POST /api/access/personal-send/{workspace}/{provider}/{channel}` | Retired: 410, with no external write |
| `POST /api/access/actions/authorize` | Verify the specific device permission, workspace, channel and broadcast. Moderation also checks the message and author. Return short-lived authority metadata without credentials. |
| `GET /api/extensions/server-providers` | ExtensionsConfigure: list public server manifests |
| `GET /api/extensions/server-providers/{provider}/module` | Configure + Run: load approved server authorizer WASM, with no saved secret state |
| `GET /api/access/server-accounts/{provider}` | Configure: read that provider’s public binding/settings and revision, without output/ingest keys |
| `PUT /api/access/server-accounts/{provider}` | Configure: save public settings; changing enabled state additionally requires Run, with expected workspace revision |
| `GET /api/extensions/packages` | Upload, Install or Run: inspect package metadata |
| `POST /api/extensions/packages/stage` | Upload: bounded ZIP validation and staged review |
| `POST /api/extensions/packages/install` | Install: atomically activate reviewed package with execution disabled |
| `POST /api/extensions/packages/allow` | Run: approve execution of the exact installed digest |
| `POST /api/access/logout` | Revoke the caller's session and clear its cookie |

Native pairing adds `X-Acheflow-Client: native` to receive its new token in the
response body. This controls delivery format, not authority. Permission identifiers
use the shared API namespace, for example `acheflow:studio_view`, `acheflow:chat_read` and
`acheflow:access_manage`. Invalid/revoked sessions return 401, denied grants 403 and rate
limits 429.

Use `server` for the server assignment and `projects` for a map keyed by
project ID. Each assignment uses `{"roles":[],"grants":[],"denials":[]}`.
Send `"projects":{}` for server-only access. A user update replaces the
map, so preserve memberships for other projects. The directory includes
the active `project_id` and the latest 1,024 audit entries. Entries identify
the time, actor, device, operation, target and active project. Access changes
are persisted with their audit entries. For assignment, role and device
edits, `access.add` and `access.remove` identify changed attributes by
target ID, scope or project ID where applicable, and attribute path. Other administrative HTTP operations
record the method and route template after success. No credentials or request
bodies are included.

A role request uses
`{"action":"save","id":null,"role":{"scope":"project","name":"Reader","template":false,"grants":["acheflow:chat_read"]}}`.
Use the returned ID to update that role. Copy with
`{"action":"copy","template":"<template-id>","name":"Reader"}` or remove
with `{"action":"remove","id":"<role-id>"}`.

An embedding host can pass package, permission ID and scope to
`acheflow_server::run_with_permissions`. The built-in server needs no
external registry. Manifest discovery is tracked under EXT-04. Registration
grants nothing. Only the local owner credential can initialize or revoke
a custom owner grant through **Owner grant** or
`{"action":"owner_permission","permission":"review:inspect","grant":true}`
on the roles endpoint. Paired devices cannot bootstrap grants. Missing
definitions stay dormant until registered again under the same ID and scope.

The separate loopback MCP listener retains its explicitly configured operator,
reader and workspace-pinned executor credentials. Device tokens do not become MCP
operator credentials. Reader snapshots use the same read projection as combined
studio/interactive/chat viewers. Executors cannot call operator tools. Executor
IDs beginning with `studio-` or `server-` are reserved for internal actors. See
[executor configuration](client-executor.md).

Cookie behavior follows [MDN's Set-Cookie reference](https://developer.mozilla.org/en-US/docs/Web/HTTP/Reference/Headers/Set-Cookie).
