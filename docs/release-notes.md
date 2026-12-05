# Release notes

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
