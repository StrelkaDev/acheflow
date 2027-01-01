# Team workspace UX references

These are temporary design examples for the [roadmap](../roadmap.md#team-workspace-and-project-tools).
The Russian labels, people, identifiers and measurements are illustrative.
Use the scenarios to check behavior, not exact pixels. Remove a reference and
its image link together after the corresponding work is accepted. Keep current
behavior in the [user guides](../README.md).

## Shared shell and overview

Keep the workspace, project switcher, catalog, open tools, operations,
notifications, team chat and profile in one shell. Reuse the [view registry](../../crates/acheflow-ui/src/dashboard/views.rs).
The project type, active extensions, available services, user grants and
device restrictions determine what opens. A project can have no live tools.
A user may combine roles. Keep personal pins and layouts separate from shared
project state. On a narrow screen show the user's pins and the catalog.

Use the [original logo](../../crates/acheflow-ui/assets/achedev-logo.svg) at its native
aspect ratio. Reuse the [dashboard palette](../../crates/acheflow-ui/src/dashboard.css)
for primary actions (#E54C00 with #100A06 text), hover (#FF6417) and dark
selection (#FF975C on #2D1D16, border #9A360C). Use #BD3C00 for small accent
text on white. Pair status labels with icons or shapes. Distinguish green
success, yellow warnings, red on-air badges and destructive actions. Keep
media colors unchanged across themes.

Show personal results first and offer a team scope only with permission.
Lead with actionable failures, then active projects and jobs. Keep inactive
projects compact. Open member, device, resource and server details on demand.
Show the initiator separately from the executor. If a host disappears, show
the last observation and unknown state. Reconcile with the authoritative host
before retrying. On a revision conflict, show the changed target before reapplying.

Only aggregate compatible, authorized samples. Show scope, period, platform,
freshness and partial coverage. Follow the [audience rules](../controls.md#audience).
Content trends and comparisons need module data. Omit unsupported metrics.

![Team overview and live health in dark mode](references/overview-dark.png)

![Same overview and sample data in light mode](references/overview-light.png)

![Personal overview, chat and active session on a phone](references/overview-mobile.png)

## Project tools and editing

Let people pin, collapse, move and detach panels. Switching or closing a view
must not implicitly stop server work. On loss of access, close subscriptions,
hide restricted content and recheck permissions before restoring state.
A director can prepare a scene, check the mixer and explicitly take one format
while another operator monitors the second output.

![Project catalog and multi-output control desk](references/project.png)

Pick an object in the collection or 3D view. Move, rotate or scale it while
checking the scene camera. Opening chat overlays the inspector by default.
Keep a compact project and message indicator in full-screen editing.

![Same camera and selection before and after opening team chat](references/world.png)

Open the selected screen's contents to reorder, resize, crop and style sources.
Use scene layers for the primary viewport and local layers for other viewports.
Return to the same world selection. For future bindings persist scoped stable
IDs across renames. Display type, name and optional tags. Reject ambiguous
single-name lookups and require explicit group actions for tags. Authorize
commands independently of any open editor.

![Viewport layers and properties in both themes](references/layers.png)

## Two conversations

Keep audience moderation and internal messages separate from the rendered
chat overlay. In compact moderation, filter by channel and open the selected
author's history. Confirm the target, channel and duration before a timeout.
Only offer supported actions with effective permission.

Where allowed, keep team chat and its unread and mention counts available in
every tool. Label both composers and send only from the focused one. Preserve
scroll, channel and drafts by identity and conversation across tool switches.
Never silently retarget a draft. Project channels and direct messages are
examples of possible future scopes.

![Audience and team messages with separate recipients](references/chats.png)

Use available width to choose a side overlay or a resizable bottom sheet.
Allow explicit docking on wide screens. Expand to a full messenger and return
in one action. Keep one input above the keyboard and preserve both counters.

![Audience feed, internal sheet and full messenger](references/chats-mobile.png)

![Mobile control desk and content list with an optional chat sheet](references/touch.png)

### History boundaries

The [current journals](../server-access.md) are bounded. The following guarantees
require storage and authorization work beyond the shell.

- Retain the complete workspace team conversation independently of live sessions.
  Default each member's visible history to their latest join. An authorized
  administrator may set an earlier or later start for that member in the relevant
  workspace, project or channel. Show the effective date. On re-entry start a
  new boundary unless explicitly overridden. Apply changes to reads, search,
  files, quoted previews, links, notifications and export. Enforce the boundary
  on the server, invalidate connected access on revocation and reauthorize before
  offline clients resume. Reading and sending remain separate permissions.
- Store public messages during the active process, before recent history rolls
  over. Scope by workspace, project, session, platform and channel. Identify
  authors by platform user ID and deduplicate by source message identity.
  Preserve deletion and clear events. The authoritative writer seals and verifies
  the session dump before releasing active data. On failover reconcile late
  events and retries without duplicate archives. Enforce authorized archive
  reads, redaction and a configurable public retention period.

## Optional module workflows

Keep a running session visible while someone edits a publication or a template.
Show project, initiator, host, resource, output and permitted actions. Use
per-target results and distinguish submitted requests from confirmed completion.

![Content library and active poll with the team panel open](references/operations.png)

Separate template editing, explicit launch and event rules. Test a preview
without publishing. Bind an allowed chat command to a registered action with
role checks and cooldowns. Show executor dependencies. Template edits must not
alter a running instance. Expose only supported quick actions. These examples
do not commit the shell to a publishing backend, new provider integrations,
quizzes or a general automation engine.

![Poll template and event rule beside an independent live session](references/rules.png)

Open decisions include cross-project tabs, layout synchronization between
devices and the presentation of concurrent edits to the same object.
