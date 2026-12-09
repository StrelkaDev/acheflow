---
name: session-token-audit
description: Audit local Codex rollout metrics when asked where tokens went, whether Repowise was used, which workflows repeat, or whether context-saving changes helped.
---

# Session token audit

Locate the exact rollout for the requested chat, or use a small set of explicitly selected, comparable rollouts. Match the chat ID in the filename and avoid a broad transcript search. From the repository root, run:

```sh
python3 .agents/skills/session-token-audit/scripts/audit.py <rollout.jsonl>
```

Add `--skip-latest-turn` when auditing the active chat to exclude the audit turn from per-turn metrics. The compaction count still covers the complete file. Compare top-level tool calls per turn, counts above 30 and 50, large text outputs, model input, cached input, and model output. Input sums describe repeated model requests rather than unique text. Reasoning tokens are part of recorded output. Local counters do not reveal billing or subscription limits. Tool categories are heuristic and can overlap. Text bytes measure volume, not token attribution, and structured media blocks are counted separately.

Investigate only the patterns that explain a significant result. Count references to specific skills, check whether their workflows duplicated decisions or reads, and verify current Repowise failures against the working tree before changing routing. Favor tighter triggers for overlapping workflows and retain project-specific requirements. Share aggregates and concrete workflow changes. Keep raw transcripts, identifiers, commands containing private data, and payloads out of tool output and repository documents.
