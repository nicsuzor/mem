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

- PKB MCP server (Rust, `nicsuzor/mem`): `src/otel/client_context.rs` resolves caller session and client identity per request, and `src/mcp_server/mod.rs` records attribution on server spans, strips envelope keys centrally, propagates caller attribution and active trace IDs into event-feed records (`src/event_feed.rs`), and forwards extracted context to handlers while allowing unattributed calls.

## Purpose

Every PKB read and write is attributed to the originating caller session or client identity on stateless MCP requests, so the PKB owner can answer which workflow session or client surface initiated every operation in the trace store. The server never carries sticky transport sessions across requests. Protocol negotiation is in [[pkb-server]].

## Requirements

### US-1 Caller session attribution for PKB owner audits

As a PKB owner reviewing task history and trace logs, I want every MCP read and write stamped with the originating caller session ID and exported on the server span (`session.id`, `gen_ai.conversation.id`, and `aops.session.source` in `header`, `meta`, `argument`, or `none`) so I can trace any change back to the run that produced it.

- **AC-1.1** `ClientContext::extract` checks sources in precedence order:
  1. `_meta` (`baggage["session.id"]`, `session_id`, or `sessionId`) (`source = "meta"`).
  2. HTTP headers (`baggage["session.id"]`, `x-session-id`, or `session-id`) (`source = "header"`).
  3. `arguments["_meta"]` (`baggage["session.id"]` or `session_id`).
  4. `arguments["_session"]["session_id"]` (preferred argument envelope) or deprecated legacy top-level `arguments["session_id"]` (`source = "argument"`).
  5. Allowlisted conversation ID fallback (`antigravity.google/conversation_id`).
- **AC-1.2** No published tool schema declares `session_id` in `inputSchema.properties`; all published tools declare `"additionalProperties": false`. `execute_tool_call` centrally strips `_session`, `_meta`, `_client`, `_baggage_session_id`, and legacy `session_id` before unknown-parameter validation and handler dispatch, while forwarding the extracted `session_id` context to lifecycle handlers (`claim_task`, `release_task`, `create_task`) and recording `mcp.deprecated.session_id = true` telemetry when legacy top-level `session_id` is sent.
- **AC-1.3** Given `x-agent-id` / `_meta.agent_id` or `x-prompt-id` / `_meta.prompt_id`, the server span exports `agent.id` and `prompt.id`.
- **AC-1.4** Any W3C `traceparent` in HTTP headers or request `_meta` parents the server span under the caller's span.

### US-2 Unattributed read and write access for PKB operators

As a PKB operator querying or updating notes over stateless MCP without an active session envelope, I can call PKB read and write tools directly on `/mcp` while missing attribution is recorded explicitly in telemetry:

- **AC-2.1** Calls without a `session_id` succeed on reads and writes, while emitting `aops.session.source = "none"` and `aops.session.missing = true` on the server span.

### US-3 Client identity extraction over stateless transport

As a PKB operator, I want stateless `/mcp` calls to carry verified client identity for telemetry while tool argument envelopes remain tamper-resistant:

- **AC-3.1** Client identity (`client_name`) is extracted per request from `_meta["io.modelcontextprotocol/clientInfo"]["name"]` (with `x-client-name` header fallback) and recorded on server telemetry spans statelessly without persistent transport sessions.
- **AC-3.2** Caller-supplied `_client` in tool arguments is always stripped by `execute_tool_call` so callers cannot spoof client identity.
- **AC-3.3** User-Agent (`user_agent`) is extracted from HTTP headers preferring `x-forwarded-user-agent` with fallback to `user-agent`, recorded on server spans as `user_agent.original` and persisted on event-feed records.
- **AC-3.4** Every MCP mutation event persisted to `.events.db` records nullable `client_name`, `user_agent`, `session_id`, and active `trace_id` (from the active server span or valid parent `traceparent`). Event `actor` uses an explicit tool `assignee` when supplied and otherwise falls back to verified transport/protocol caller identity (`_meta.caller`, `_meta.agent_id`, header/protocol `_meta` `baggage["agent.id"]`, `x-agent-id`, verified `session_id`, or verified `client_name`). Tool argument envelopes (`_client`, `arguments["_meta"]`, `arguments["_session"]`, legacy `session_id`, or `arguments["caller"]`) never populate `actor`, `client_name`, or `user_agent`.
