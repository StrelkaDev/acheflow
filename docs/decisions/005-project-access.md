# ADR-005: Project identity and access independent of client modes

## Status

Target for Project architecture / ARCH-01 and ARCH-02. Current runtime behavior
remains documented in the [architecture guide](../architecture.md).
[ADR-004](004-extension-client-server-ownership.md) still governs ownership
of personal and shared extension execution.

## Context

A mode-level permission cannot express a user who can moderate two different
project types, direct only one project and use a second device for reading
only. A mode also cannot establish that a configured service is running.

## Decision

Use [server-scoped identities](../architecture.md#project-identities-and-ownership)
and make membership the link between a user and a project. Keep ownership
independent of editable roles so changing a template cannot orphan a project.
Separate [services, types, permissions and views](../architecture.md#server-capabilities-project-types-permissions-and-client-views)
so an extension can add a view without redefining the project or changing
access to its API.

## Consequences

The server must resolve operations even for clients without a UI. Clients
must handle changes to both service availability and access while a project
is open. Local operation needs the same authority and identity rules.
