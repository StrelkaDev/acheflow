# Acheflow

Acheflow is a Rust studio for content creators. Build scenes, mix audio and
prepare horizontal and vertical broadcasts in one workspace. Work locally on
the desktop or join a shared project from the desktop or a WebGPU browser.

Use **Studio** to compose a program from multiple sources. Use
[**Relay**](docs/live-pipeline.md#relay) to forward a publisher's stream to
multiple destinations. Relay uses stream copy by default, so compatible
destinations receive the original encoded stream without re-encoding.

## What works today

- Receive RTMP and SRT sources at their native resolution and add local macOS
  cameras as separate scene sources. SRT requires an FFmpeg build with SRT input.
- Route a macOS microphone or audio from a selected application per scene.
  Overlay a track-driven audio indicator on an independent static image.
- Compose scenes with CSS layout, crop, animation, WGSL effects and 3D viewports.
- Add merged chat and extension visual sources, with message CSS and entry/exit animations.
- Mix audio from multiple sources and tracks with scene buses, stereo controls
  and per-track sync modes.
- Broadcast horizontal and vertical formats to independent RTMP and SRT destinations,
  with CBR/VBR profiles, encoder selection and per-output restart and reconnect.
- Create local drafts or [saved server projects](docs/getting-started.md#create-a-shared-project).
  Assign project roles and limit individual devices. Choose a view for each project.
- Join a server or distribute work across servers.
  Inspect task hosts, previews and traffic. See [network setup](docs/server-access.md).
- Author client integrations and server logic as sandboxed Rust/WASM extensions.
  Try the [counter project example](docs/extension-contract.md#run-the-counter-project).
- Connect provider accounts locally and expose authorized application control via MCP.

The server collects shared chat with its own account. Personal sends and moderation
run on the originating device. Browser support depends on provider OAuth and CORS.
See [integration boundaries](docs/client-executor.md) before relying on chat,
audience or automation for a production broadcast.

## Start the desktop studio

For a packaged macOS installation, copy `Acheflow.app` to Applications and open it.
The desktop starts its local server when needed. Settings / Local server provides
connection state, ports and Start/Stop/Restart. FFmpeg is required for media work;
the application can open without it. See [installation](docs/desktop-installation.md).

## Build from source

Start with the [platform prerequisites](docs/getting-started.md#prerequisites).
Run these commands from the repository root with rustup and Python 3 on PATH.
Fetch both workspaces first because the extension builder runs Cargo offline.

```sh
cargo fetch --locked
cargo fetch --manifest-path extensions/Cargo.toml --locked
python3 extensions/build.py
cargo build -p acheflow --release --locked
./target/release/acheflow --version
```

Choose one launch mode. The desktop can start its own server on the default ports.

| Goal | Command or guide |
| --- | --- |
| Open Studio | `./target/release/acheflow` |
| Run a standalone server | `./target/release/acheflow --server` |
| Serve the browser UI | [Build browser assets](#run-a-server-or-browser-client) before starting the server |
| Build a macOS app or distribution ZIP | [macOS packaging](docs/desktop-installation.md#build-a-distribution-maintainers) builds the executable, extensions and browser assets together |

For camera and microphone permission prompts on macOS, launch the app bundle.
For development builds and tests, see [Development](docs/development.md).

## Run a server or browser client

The standalone server listens on HTTP `127.0.0.1:21295` and RTMP
`127.0.0.1:1935` by default. To use its browser interface, run the following
after the source build. Install Trunk once.

```sh
cargo install trunk --version 0.22.1 --locked
trunk build
./target/release/acheflow --server
```

Open [localhost:21295](http://localhost:21295) in a WebGPU browser.
Trunk writes the UI to `dist/`. The server serves those files from the same
origin as its API. See [Getting started](docs/getting-started.md) for live
UI rebuilds, device pairing, custom ports, HTTPS and the first broadcast.

## One executable, explicit link recipients

`acheflow` opens the desktop; `acheflow --server` runs only the server.
An independent server can add `--native-links` to receive local links on Unix.
The desktop's owned server uses the same executable.

- `acheflow://client/fwd/<extension>/<action>/...` targets the desktop.
- `acheflow://server/fwd/<extension>/<action>/...` targets the local server.

HTTPS forwarding uses `app.acheflow.com`, with `/fwd/...` for the client and
`/server/fwd/...` for the server. OAuth callbacks stay client-only. Hosted fallback
pages and installed handlers must be deployed together; signing and verified
HTTPS app association are separate installation work. See [forwarding](docs/forwarding.md).

## Documentation

Start with the [documentation index](docs/README.md).

| Topic | Guide |
| --- | --- |
| What's new in each version | [Release notes](docs/release-notes.md) |
| Installation, source builds and launch commands | [Getting started](docs/getting-started.md) |
| Sources, scenes, effects and broadcast outputs | [Live production](docs/live-pipeline.md) |
| Audio tracks, mixing and meters | [Audio](docs/audio-capabilities.md) |
| Provider applications and local account setup | [Provider setup](docs/provider-setup.md) |
| Project structure and trust boundaries | [Architecture](docs/architecture.md) |
| Build, checks and contribution workflow | [Development](docs/development.md) |
| Product direction and current gaps | [Roadmap](docs/roadmap.md) |

Acheflow is under active development. Workspace exports contain RTMP keys and
should be handled as sensitive configuration. Personal accounts stay on each
device. The server stores its own authorized provider credentials separately.
[Pair each device](docs/server-access.md) to use the Studio API. Use trusted
HTTPS for remote access.
