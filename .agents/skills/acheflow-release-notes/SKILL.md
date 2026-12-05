---
name: acheflow-release-notes
description: Update Acheflow's GitHub-visible release notes when bumping its workspace version, or when asked to draft or backfill Acheflow patch notes. Applies to Acheflow version changes and release notes.
---

# Acheflow release notes

Keep the version change and its notes together. Use `docs/release-notes.md` as the GitHub-visible source, linked from the root README and documentation index.

1. Read the newest notes and the workspace version in `Cargo.toml`. Use `git log -- Cargo.toml` to find the previous version boundary. Review the relevant commits since that boundary and pending changes included in the new version. Include work that landed while the previous version number was still in place.
2. Add or update one section for the new version at the top, using the existing `## VERSION — YYYY-MM-DD` format and the date of the version change. Write concise English bullets describing only user-facing changes in that version. Verify each claim against the source or current guides. Keep upgrade steps, usage instructions, and configuration examples in the relevant guides.
3. For a version bump, check that `Cargo.toml`, the workspace package entries in `Cargo.lock`, and the newest release notes heading agree. Check the notes' links and run `git diff --check`. For a backfill, use the historical version boundary and keep newest-first order.

The Markdown update is sufficient for a version bump. A GitHub Release, tag, or push requires a separate user request. Follow the repository's commit authorization rules.
