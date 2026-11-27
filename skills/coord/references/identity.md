# Agent Identity & Session IDs

Read this reference before passing explicit identity flags, running an unrecognized agent harness, Qoder, or nested subagents. See [SKILL.md](../SKILL.md) for the standard workflow.

- `session_id` is the `coord` lease ID used with `--id` and `--session-id`; `agent` and `agent_session_id` record the agent harness name and its native conversation ID. One agent conversation may open multiple `coord` leases over time—never pass the native conversation ID as `--session-id`. Identity fields are purely informational for traceability and dashboard resume actions, not authentication or liveness proof.
- **Agent name resolution order**: `--agent` → `AGENT_NAME` → configured `[agents.<name>]` `env_markers` in `config.toml` → built-in harness environment detection:
  - `pi`: `PI_SESSION_ID` or `PI_CODING_AGENT`
  - `codex`: `CODEX_THREAD_ID`
  - `qoder`: `QODER_SESSION_ID`
  - `agy` (Antigravity): `ANTIGRAVITY_CONVERSATION_ID` or `ANTIGRAVITY_AGENT`
  - `claude` (Claude Code): `CLAUDE_SESSION_ID`, `CLAUDECODE`, or `CLAUDE_CODE_ENTRYPOINT`
  - fallback: `unknown`
- **Native session ID resolution order**: `--agent-session-id` → `AGENT_SESSION_ID` → custom `session_env` in `config.toml` → built-in harness variable (`PI_SESSION_ID`, `CODEX_THREAD_ID`, `QODER_SESSION_ID`, `ANTIGRAVITY_CONVERSATION_ID`, `CLAUDE_SESSION_ID`) → `null` when absent. Never guess or scrape transcript directories. For unrecognized harnesses, pass both explicitly: `coord start --task "..." --scope src/app --agent custom --agent-session-id <NATIVE_ID>`.
- **Subprocess & nested agent caveats**: Qoder tool subprocesses do not always export `QODER_SESSION_ID`; pass `--agent qoder --agent-session-id <ID>` when known. When a parent agent spawns nested subagents that inherit the parent's environment variables (`CODEX_THREAD_ID`, `ANTIGRAVITY_CONVERSATION_ID`, `AGENT_NAME`, `AGENT_SESSION_ID`, etc.), pass `--agent` and `--agent-session-id` explicitly so the child does not impersonate the parent's conversation.
- `agent` and `agent_session_id` must be non-empty printable strings without whitespace or control characters. Identity is captured at `start` and preserved unchanged across `update`, `heartbeat`, and `finish`; missing `agent_session_id` serializes as `null` in JSON and `-` in the dashboard.
