---
id: caller-session
title: "Caller session: attributing every MCP call to the agent session that made it"
type: spec
status: ready
tier: data
depends_on: [pkb-server]
tags: [spec, mcp, otel, observability, sessions]
---

# Caller session: attributing every MCP call to the agent session that made it

## Giving Effect

- PKB MCP server (Rust, `nicsuzor/mem`): `src/otel/client_context.rs` resolves caller session and client identity per request, and `src/mcp_server/mod.rs` records attribution on server spans, strips envelope keys centrally, and forwards extracted context to handlers while allowing unattributed calls.

## Purpose

Every PKB read and write is attributed to the calling agent's active session or client identifier via stateless MCP requests (`2026-07-28`, `2025-11-25`, and `2025-06-18`), so the task graph and trace store can answer which session performed every operation. The server never carries sticky transport sessions across requests (`NeverSessionManager`).

## Requirements

### US-1 Every call carries its caller's session

Every PKB call is stamped with the caller's session ID and exported on the server span (`session.id`, `gen_ai.conversation.id`, and `aops.session.source` in `header`, `meta`, `argument`, or `none`).

- **AC-1.1** `ClientContext::extract` checks sources in precedence order:
  1. `_meta` (`baggage["session.id"]`, `session_id`, or `sessionId`) (`source = "meta"`).
  2. HTTP headers (`baggage["session.id"]`, `x-session-id`, or `session-id`) (`source = "header"`).
  3. `arguments["_meta"]` (`baggage["session.id"]` or `session_id`).
  4. `arguments["_session"]["session_id"]` (preferred argument envelope) or deprecated legacy top-level `arguments["session_id"]` (`source = "argument"`).
  5. Allowlisted conversation ID fallback (`antigravity.google/conversation_id`).
- **AC-1.2** No published tool schema declares `session_id` in `inputSchema.properties`; all 20 published tools declare `"additionalProperties": false`. `execute_tool_call` centrally strips `_session`, `_meta`, `_client`, `_baggage_session_id`, and legacy `session_id` before unknown-parameter validation and handler dispatch, while forwarding the extracted `session_id` context to lifecycle handlers (`claim_task`, `release_task`, `create_task`) and recording `mcp.deprecated.session_id = true` telemetry when legacy top-level `session_id` is sent.
- **AC-1.3** Given `x-agent-id` / `_meta.agent_id` or `x-prompt-id` / `_meta.prompt_id`, the server span exports `agent.id` and `prompt.id`.
- **AC-1.4** Any W3C `traceparent` in HTTP headers or request `_meta` parents the server span under the caller's span.

### US-2 Unattributed calls remain allowed under stateless MCP

Because every request on the stateless `/mcp` endpoint is independent and sessionless:

- **AC-2.1** Calls without a `session_id` succeed on reads and writes rather than failing with `-32602`, while emitting `aops.session.source = "none"` and `aops.session.missing = true` on the server span.
- **AC-2.2** `ServerHandler::supported_protocol_versions()` advertises `2026-07-28`, `2025-11-25`, and `2025-06-18` (supporting stateless `initialize` + `notifications/initialized` returning `202 Accepted` alongside `2026-07-28` `server/discover`), echoes `MCP-Protocol-Version` on HTTP responses, and keeps `get_info()` instructions 100% byte-static.
- **AC-2.3** `src/remote.rs` emits `Mcp-Param-Project` / `Mcp-Param-Id` HTTP routing headers and does not inject deprecated `session_id` into tool `arguments`.

### US-3 Stateless client identity

- **AC-3.1** Client identity (`client_name`) is extracted per request from `_meta["io.modelcontextprotocol/clientInfo"]["name"]` (with `x-client-name` header fallback) so `overwhelm-dashboard` calls can perform attributed human edits (`set_by: "nic"`) statelessly without persistent transport sessions.
- **AC-3.2** Caller-supplied `_client` in tool arguments is always stripped by `execute_tool_call` so agents cannot spoof dashboard identity.
