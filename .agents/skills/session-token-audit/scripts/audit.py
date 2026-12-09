#!/usr/bin/env python3
"""Summarize explicitly selected Codex rollout JSONL files without emitting transcript text."""

import argparse
import collections
import json
from pathlib import Path
import re
import statistics

FIELDS = ("input_tokens", "cached_input_tokens", "output_tokens", "reasoning_output_tokens")
SEARCH = re.compile(r"(?<![\w-])rg(?:\s|--)")


def output_size(value):
    """Count UTF-8 bytes and media blocks in structured tool output."""
    if isinstance(value, str):
        return len(value.encode()), 0
    if isinstance(value, dict):
        if value.get("type") in {"image", "input_image", "audio", "input_audio", "video"}:
            return 0, 1
        value = value.values()
    elif not isinstance(value, list):
        return 0, 0
    text_bytes = media = 0
    for part in value:
        size, count = output_size(part)
        text_bytes += size
        media += count
    return text_bytes, media


def audit(path, skip_latest):
    turns = collections.OrderedDict()
    calls = {}
    tokens_seen = set()
    root_turn = None
    compactions = 0
    invalid_lines = 0
    with path.open(encoding="utf-8") as source:
        for line in source:
            try:
                event = json.loads(line)
            except json.JSONDecodeError:
                invalid_lines += 1
                continue
            payload = event.get("payload", {})
            if not isinstance(payload, dict):
                continue
            kind = event.get("type")
            item = payload.get("type")
            if kind == "compacted":
                compactions += 1
            if kind == "turn_context":
                root_turn = payload.get("root_turn_id") or payload.get("turn_id")
            if kind == "token_usage_record":
                turn_id = payload.get("root_turn_id") or payload.get("turn_id") or root_turn
                if not turn_id:
                    continue
                turn = turns.setdefault(turn_id, collections.Counter())
                usage = payload.get("usage", {})
                response = payload.get("response_id")
                if isinstance(usage, dict) and (not response or response not in tokens_seen):
                    if response:
                        tokens_seen.add(response)
                    for field in FIELDS:
                        turn[field] += usage.get(field) or 0
                    turn["usage_records"] += 1
                continue
            if kind != "response_item" or not root_turn:
                continue
            if item in {"function_call", "custom_tool_call"}:
                turn = turns.setdefault(root_turn, collections.Counter())
                arguments = payload.get("arguments") or payload.get("input") or ""
                if not isinstance(arguments, str):
                    arguments = ""
                categories = [name for name, match in (
                    ("repowise", "tools.mcp__repowise__" in arguments),
                    ("rg", bool(SEARCH.search(arguments))),
                    ("web", "tools.web__run" in arguments),
                    ("cargo", "cargo " in arguments),
                    ("git_status", "git status" in arguments),
                    ("log_excerpt", "tail -n" in arguments),
                ) if match] or ["other"]
                turn["tool_calls"] += 1
                turn.update(f"calls_{category}" for category in categories)
                calls[payload.get("call_id")] = (root_turn, categories)
            if item in {"function_call_output", "custom_tool_call_output"}:
                previous = calls.pop(payload.get("call_id"), None)
                if previous is None:
                    continue
                turn_id, categories = previous
                turn = turns[turn_id]
                # Approximate tool-output size, not token attribution.
                size, media = output_size(payload.get("output"))
                turn["tool_text_bytes"] += size
                turn["tool_media_blocks"] += media
                turn["largest_text_output_bytes"] = max(turn["largest_text_output_bytes"], size)
                turn["text_outputs_over_8kib"] += size > 8192
                for category in categories:
                    turn[f"bytes_{category}"] += size

    if skip_latest and turns:
        turns.popitem()
    totals = collections.Counter()
    steps = []
    for turn in turns.values():
        totals.update(turn)
        steps.append(turn["tool_calls"])
    totals["largest_text_output_bytes"] = max((turn["largest_text_output_bytes"] for turn in turns.values()), default=0)
    if totals["usage_records"]:
        totals["uncached_input_tokens"] = max(0, totals["input_tokens"] - totals["cached_input_tokens"])
    return {
        "turns": len(turns), "compactions_in_file": compactions, "invalid_lines": invalid_lines,
        "tool_calls_median": statistics.median(steps) if steps else 0,
        "tool_calls_max": max(steps, default=0),
        "turns_over_30_calls": sum(step > 30 for step in steps),
        "turns_over_50_calls": sum(step > 50 for step in steps),
        "totals": dict(totals),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("rollout", type=Path, nargs="+")
    parser.add_argument("--skip-latest-turn", action="store_true", help="Exclude the newest turn, usually the audit itself")
    args = parser.parse_args()
    for path in args.rollout:
        print(json.dumps(audit(path, args.skip_latest_turn), ensure_ascii=False, sort_keys=True))


if __name__ == "__main__":
    main()
