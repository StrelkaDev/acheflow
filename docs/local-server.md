# Desktop-owned local server

The native `acheflow_client::server` service launches and monitors a child server
for the desktop studio. Settings / Local server uses it for lifecycle controls and exit
policy. Browser clients show connection state without local process controls.
The production desktop and server share the `acheflow` executable.

## Desktop settings

Open **Settings / Local server** to start, stop or restart the local process,
configure ports and network access, and check its status, version, PID and errors.
To switch the workspace to that server, choose **Network / Servers / Use local server**.
Stop remains available during startup. A superseded launch cannot overwrite a later stop or
the connection of a workspace switched while startup was pending. Starting a
local server automatically connects a matching local/default workspace after
readiness; a remote target remains configured until Use local server is chosen.

Under **Server services**, choose the startup configuration and edit individual
services. Restart the owned process to use these local preferences. Older catalog
selections are converted on read. [Participant permissions](server-access.md)
are independent of these settings.

| Preset | Initial selection |
| --- | --- |
| Full Studio (default) | Media engine, Live, Relay and Moderation |
| Relay Server | Media engine and Relay |
| Moderation Server | Moderation |
| Custom | Empty selection, administration remains available |

Live and Relay require the media engine. Only Live opens the studio RTMP
listener. Relay opens its own input ports as routes start. Moderation alone
skips FFmpeg discovery and studio ingest. No profile name is stored.

## Configuring a running server

Connect to the intended server in Settings. With **Configure server** permission,
edit the service selection and choose **Apply services**. The change applies
immediately. Stop active streams, previews, routes or collectors before removing
their services. A dependency error or a busy service rejects the selection.
Saved projects and access grants are retained.

The authenticated `PUT /api/server/settings/services` takes the complete JSON
array of service IDs, for example `["acheflow:moderation"]`. Use the usual
request-intent header. Successful updates save the selection beside the server
configuration in `acheflow-server.services.json` for the default filename.
A standalone launch can override this file with `ACHEFLOW_SERVICES` using
the same JSON format. Desktop launches always override it with the local
startup selection. To keep a runtime change across such launches, update the
startup selection too.

Read `services` in `GET /api/server/info` for each ID, dependencies, state
and diagnostic reason. Only `ready` means usable. A configured service can
be `failed` (for example a busy RTMP port) or `blocked` by a failed dependency.
After fixing the cause, apply the selection again. Unselected services are
`disabled`. A zero RTMP port means there is no studio listener.

## Settings / Logs

The separate **Logs** tab in Settings switches between **Client** and **Server**.
It updates once per second while open, with Pause/Resume and case-insensitive
search. Client history includes connection changes, media commands and native
extension runtime status/errors, including chat transport failures. It belongs
to the current client session and remains available across workspace switches.

Server history comes from `GET /api/server/logs` on the selected workspace server,
including remote and independently started servers. It contains startup records,
API operation results, failed API requests and output encoder lifecycle/errors.
Successful status polling and log reads are omitted. The endpoint uses the same
operator access boundary and trusted browser origins as the existing server APIs;
keep it within that boundary. Older or unreachable servers show an explicit error.
In **Settings / Local server**, **Local process output** retains the owned server's stdout/stderr
as a separate fallback when startup fails before the HTTP API is ready.

Each structured history retains at most 500 records and 128 KiB of event text;
individual messages are capped at 2048 bytes, and consecutive identical events
show a repeat count. URLs and credential-field values are redacted. Request
bodies, authorization headers, OAuth callbacks and chat message text are not
captured. Histories are in memory and reset on process restart; no log files
are created. Timestamps are shown in UTC. Server responses disable HTTP caching.

## Desktop preferences

The workspace catalog stores global HTTP/RTMP ports, `allow_network`,
`start_with_client` and `keep_running_on_exit` preferences. All three boolean
preferences default to false, including catalogs saved before this feature. A configured local/default target
starts a server on desktop startup if none is available, regardless of the opt-in
preference; that preference also starts a local server for remote workspaces.

Enable **Allow connections from other devices** to listen on all IPv4 interfaces
for both HTTP and RTMP. With it disabled, only this computer can connect through
localhost. The choice is saved globally and takes effect on the next Start or
Restart, including automatic startup. On a phone or another computer on the same
network, use the server computer's network IP and configured port, for example
`http://<server-ip>:21295`. The desktop itself keeps using `127.0.0.1` in either
mode. Wildcard binding also accepts connections on other reachable interfaces.

Independent servers are inspected without adoption. These preferences stay outside
workspace exports.
Set **FFmpeg executable** to an absolute path when the local server needs a
specific build. Save the path and restart the managed server to apply it.
See [FFmpeg discovery and SRT](ffmpeg.md#discovery).
The managed data directory is `server` beside the native workspace catalog.
The owning Tokio runtime outlives the UI tree and awaits the exit policy after
the window closes. Browser clients never apply these process preferences.

## Launch and ownership

`LaunchConfig::bundled(directory)` reuses the installed `acheflow` executable
(`.exe` on Windows), including the macOS `Contents/MacOS` layout in the
[desktop distribution](desktop-installation.md). Development `acheflow-ui` resolves
a fixed `acheflow` sibling. Explicit `server_args` select `--server`, plus
`--native-links` on Unix, independently of the filename. There is no PATH search or shell. Tests/custom callers
can supply an explicit absolute binary and its mode arguments. Missing binaries fail with an actionable
status. Data/configuration uses an explicit absolute application-data directory,
never the Finder/caller working directory.

`LocalServer::new()` runs inside a Tokio runtime. `start(config)` first checks
`acheflow --server --version`, with a three-second deadline and bounded output;
the version must exactly match the client's package version. It then checks the
requested HTTP port and, for Live, the RTMP port, spawns the child with argument-array invocation,
and waits for readiness. HTTP defaults to `127.0.0.1:21295`, RTMP to
`127.0.0.1:1935`. Both ports are configurable and distinct. The process loads
`acheflow-server.json` from its data directory, while launch arguments override
both listeners to loopback or `0.0.0.0`, according to the desktop network-access
preference. Managed mode rejects TLS settings; standalone/remote
servers retain their existing HTTP(S)/RTMP(S) configuration.

Standalone listener/TLS/config and MCP credential environment overrides are
removed from the child's environment. FFmpeg discovery/PATH and existing
extension installation discovery remain available. The lifecycle manager neither
stores nor sends provider credentials.

## Readiness and state

`GET /api/server/info` returns `ServerInfo`: `protocol_version` (currently 1),
package `version`, `process_id`, optional `managed_instance`, and actual HTTP and
RTMP socket addresses. `desktop_attached` indicates an attached desktop parent;
it is false for ordinary or released servers. Ordinary servers return
`managed_instance: null`.
The managed launch supplies a fresh 128-bit correlation ID through
`ACHEFLOW_DESKTOP_INSTANCE`; this is public identity metadata, not an access or
shutdown credential. A successful `/healthz` or another process on the port
cannot establish ownership.

Readiness requires the expected protocol/version, exact child PID, launch ID,
and configured addresses. Startup defaults to 30 seconds and is configurable
from 100 milliseconds to 60 seconds after spawning. Local probes bypass proxies,
follow no redirects, have a 400-millisecond total request timeout, and accept at
most 4 KiB of JSON. The manager polls process/API state every 300 milliseconds;
it reports `Starting`, `Ready`, `Unavailable`, `Stopping`, `Stopped`, `Exited`
or `Failed`. An owned process with a temporarily unavailable API stays owned and
can be stopped. `inspect_local(port)` reads identity without ever adopting a
process. A conflict or identity mismatch never signals the external process.

`status()` returns a snapshot; `subscribe()` returns a watch receiver. Exit/error
state and the last identity remain available for diagnostics, while `pid` is
cleared once the owned child is reaped. `diagnostics()` retains at most 64 KiB and
128 records of stdout/stderr, continuously draining fixed-size reads even when
the child emits unbroken lines or invalid UTF-8. Control characters are removed.
Start clears the previous run's output; stop keeps the final output.

## Stop, restart and cancellation

The server's explicit `--desktop-managed` mode observes its private stdin pipe;
EOF, an unrecognized byte, or a read error initiates existing graceful shutdown.
The private `D` command releases parent lifetime monitoring and changes
`desktop_attached` to false. Managed lifetime stdin conflicts only with `--forward-stdin`; native link
reception uses a separate private socket. Ordinary standalone server stdin
behavior is unchanged. A standalone server opts in with `--native-links`.

`stop()` closes only the captured child pipe, waits up to twelve seconds, and
force-kills/reaps that same `Child` if needed (a further two-second wait).
`forced_stop` distinguishes fallback termination. `restart(config)` awaits stop
before starting a fresh instance. `shutdown()` follows the exit preference: stop
by default, or send `D` and confirm the same child's detached identity over its
API before disarming the ownership guard. A failed confirmation falls back to
stopping the owned child and reports `DetachFailed`; an unready child is stopped.
Explicit Stop/Restart always stop the owned process regardless of exit preference.
Detached children are reaped while the client runtime lives and deliberately
survive its shutdown. Server diagnostics tolerate a closed stderr pipe without
panicking. Pipe output after detachment is discarded; the bounded HTTP log
remains available while the server runs, without an unbounded log file.

Dropping the sole lifecycle handle asks its worker to apply the same policy.
An unexpected parent crash before the detach handshake closes the pipe and stops
the server. Applications should await `shutdown()` before shutting down Tokio;
the final owned-child drop guard prevents abandonment if its worker is aborted.
Tokio's child ownership/cancellation behavior is documented in its
[process API](https://docs.rs/tokio/latest/tokio/process/struct.Child.html).

Canceling the caller's `start()` future does not discard ownership: its worker
continues the bounded startup and accepts a subsequent stop. The API owns no PID
obtained from an HTTP response or a persisted file. A second manager may inspect
the first manager's server, but cannot stop it.

## Verification

`cargo test --locked -p acheflow --test owned_server` exercises
the unified production executable for readiness, matching identity/version, saved-listener
overrides, loopback/network binding and switching services on restart, graceful
stop/restart, owner drop, crash and cross-manager isolation.
Small real executable fixtures exercise incompatible versions, startup timeout,
large diagnostic output, canceled startup, wrong launch identity and forced
termination. Tests use temporary directories and ephemeral loopback ports;
socket-restricting sandboxes need explicit local-test permission. The bounded
diagnostic reader is also checked in the client library without sockets.
