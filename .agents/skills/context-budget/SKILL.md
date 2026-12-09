---
name: context-budget
description: Keep context bounded during sustained or multi-phase repository work, especially long continuations, repeated tool reads, or work approaching compaction.
---

# Context budget

- Work in phases with a verifiable outcome. Establish what is current, make the smallest complete change, and verify it through its normal entry point. On a continuation, use the relevant roadmap section and existing evidence. Open a separate plan or spec when the next outcome or a material design decision needs it.
- Use one precise Repowise query for an unfamiliar symbol, its callers, or change impact. Verify implementation against the working tree. If indexing is stale, unavailable, or misses the target, use a targeted `rg -n` and read the matching sections. Reuse earlier results unless the files or question changed.
- Batch independent reads. Start with about 1,000–2,000 tokens of output per combined read. Save long build logs outside the repository and return the exit code and relevant excerpts. Expand only to resolve a specific unknown. Reuse successful checks on unchanged code and run the checks required by the repository.
- Count top-level tool calls within the current phase approximately. Around 30, if substantial work remains, prepare a compact handoff with the current objective, applicable constraints, changed paths, actual checks and failures, and next action. Include only facts needed to resume. Finish the current verification safely and close the phase around 50 calls. Treat the thresholds as review points so a necessary fix or check can complete.
- When a fresh context would save substantial rereading, use a supported compaction mechanism. If unavailable to the agent and the interface supports `/compact`, give the user the concise handoff and request compaction only when needed. Otherwise carry the handoff forward and continue. After compaction, use the saved state and validate only what may have changed.
