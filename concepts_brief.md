# zeron-dc-bot v2 Completion, Live VM Verification & Streaming/Organiser Features

* **Author:** Swapnil
* **Date:** 2026-11-29

## Overview

This effort completes `zeron-dc-bot` v2 on the `feat/v2-native-rust-os` branch by building release binaries through GitHub Actions, deploying them to the live VM `systemd` service (`zeron-dc-bot`), and verifying all message, thread, attachment, MCP, and cron workflows in Discord using `bot-tester` without adding any test-harness backdoors to the binary. It also adds two new user-facing features: throttled live streaming progress cards (Components V2) and a workspace auto-organiser.

## Analysis

* **Discord Rate Limits on Streaming Cards:** Discord rate-limits message edits (`PATCH /channels/{id}/messages/{id}` at roughly 5 requests per 5 seconds per channel). Token-by-token edits will trigger HTTP 429s and stall agent turns. The updater must use a single-flight debounced loop (e.g., 1.2s interval with a dirty flag, plus immediate flush on phase transitions) and reuse the progress message in-place for the final response when it fits within 2,000 characters (falling back to `MessageChunker::chunk` for longer replies).
* **Workspace Auto-Organiser Safety:** Moving or reorganizing files automatically carries risk if run unsolicited or outside a project root. It must be restricted to `SessionOrigin::Spawn` directories and gated behind a dry-run preview with `[Apply]` / `[Skip]` buttons via `InteractionBridge` (`oneshot` + `APPROVAL_TIMEOUT_SECS`).
* **Modular `bot-tester` Harness:** Because Discord's API forbids one bot from invoking another bot's `/slash` commands or clicking its buttons/modals, a strictly isolated, modular test-harness module (e.g., `src/test_harness.rs`) will be included. It is gated by `ENABLE_BOT_TESTER_HARNESS=true`, restricted to `bot-tester`'s user ID (`1576297012297474108`) and `#test` channel, and structured so it can be deleted in a single commit once verification is complete.
* **Live VM Blast Radius:** Running `bot-tester` against the live VM writes to the production `./zeron.db` and calls the live Magpie `/v1` gateway. All live tests must be isolated to a dedicated `#test` channel/category and cleaned up afterward.

## Goals vs. Non-Goals

* **In-Scope Goals:**
  * Compile Linux release binaries via GitHub Actions and deploy to the live VM `zeron-dc-bot` service.
  * Verify `@mention` sessions, `thread_create` forking, multimodal attachments (image OCR, voice STT, files), `/mcp` (`rmcp 3.12`) actions, and cron routines end-to-end using `bot-tester`.
  * Implement throttled Components V2 live streaming progress cards.
  * Implement a workspace auto-organiser scoped to `Spawn` project directories with `InteractionBridge` confirmation.
* **Out-of-Scope Non-Goals:**
  * `/doctor` diagnostic command (deferred).
  * Mutation checkpoint & `[Undo Last Server Change]` rollback (dropped).

## Alternatives Weighed

* **Local macOS-to-Linux Cross-Compilation:** Rejected by author in favor of GitHub Actions, avoiding local C-toolchain setup for `rusqlite` (`bundled-full`) and `aws-lc-rs`.
* **Separate Staging Bot Instance:** Rejected by author; testing runs directly against the live VM service.

## Key Decisions & Staging for Next Steps

* Use GitHub Actions for release builds and deploy directly to the VM `systemd` unit, verifying `/healthz` (`127.0.0.1:7690/healthz`).
* Gate workspace auto-organiser mutations through `InteractionBridge` with a dry-run summary card.
* Keep `MessageChunker::chunk` as the final-output boundary for all replies exceeding 2,000 characters.
