/**
 * Cloudflare Worker: Discord Embedded Activity Reverse Proxy (Magpie Web UI, VM Terminal & Dashboard)
 *
 * Provides a permanent HTTPS entrypoint (*.workers.dev) for Discord Activities.
 *
 * Security:
 * - Direct internet access is unconditionally blocked (HTTP 403).
 * - Master session cookie (MAGPIE_COOKIE) is only injected into Discord proxy traffic for Magpie.
 * - Dashboard requests (/dashboard/*, ?mode=dashboard, or channel_mode=dashboard) route to
 *   DASHBOARD_ORIGIN with Authorization: Bearer <DASHBOARD_SECRET> (no Magpie cookie).
 * - Terminal requests (/terminal/*, /ws) route to the terminal bridge with Authorization: Bearer <TERMINAL_SECRET>.
 * - Optional cryptographic Ed25519 verification when DISCORD_PUBLIC_KEY is configured.
 * - Strips iframe-blocking headers (X-Frame-Options, Content-Security-Policy).
 */

function hexToBytes(hex) {
  const clean = (hex || "").trim();
  const bytes = new Uint8Array(clean.length / 2);
  for (let i = 0; i < bytes.length; i++) {
    bytes[i] = parseInt(clean.substring(i * 2, i * 2 + 2), 16);
  }
  return bytes;
}

function decodeSignatureBytes(sig) {
  const clean = (sig || "").trim();
  if (/^[0-9a-fA-F]{128}$/.test(clean)) {
    return hexToBytes(clean);
  }
  const stdB64 = clean.replace(/-/g, "+").replace(/_/g, "/");
  const padded = stdB64 + "=".repeat((4 - (stdB64.length % 4)) % 4);
  try {
    const bin = atob(padded);
    return Uint8Array.from(bin, (c) => c.charCodeAt(0));
  } catch (_) {
    return new Uint8Array(0);
  }
}

// Verify Ed25519 signatures (Discord Proxy Authentication or HTTP Interactions)
async function verifyDiscordSignature(request, rawBodyBuffer, publicKeyHex) {
  const signature = request.headers.get("X-Signature-Ed25519");
  const timestamp = request.headers.get("X-Signature-Timestamp");
  const proxyPayload = request.headers.get("X-Discord-Proxy-Payload");

  if (!signature || !timestamp || !publicKeyHex) {
    return { ok: false, reason: "missing_header_or_key" };
  }

  try {
    const keyBytes = hexToBytes(publicKeyHex);
    const sigBytes = decodeSignatureBytes(signature);
    if (keyBytes.length !== 32) {
      return { ok: false, reason: `bad_key_len_${keyBytes.length}` };
    }
    if (sigBytes.length !== 64) {
      return { ok: false, reason: `bad_sig_len_${sigBytes.length}` };
    }

    const cryptoKey = await crypto.subtle.importKey(
      "raw",
      keyBytes,
      { name: "Ed25519" },
      false,
      ["verify"]
    );

    const encoder = new TextEncoder();
    const timestampBytes = encoder.encode(timestamp);
    const dotBytes = encoder.encode(".");
    const rawBodyBytes =
      rawBodyBuffer && rawBodyBuffer.byteLength > 0
        ? new Uint8Array(rawBodyBuffer)
        : new Uint8Array(0);

    const concat = (...parts) => {
      const total = parts.reduce((acc, p) => acc + p.length, 0);
      const out = new Uint8Array(total);
      let off = 0;
      for (const p of parts) {
        out.set(p, off);
        off += p.length;
      }
      return out;
    };

    const messagesToTry = [concat(timestampBytes, rawBodyBytes)];
    let decodedProxyBytes = null;
    if (proxyPayload) {
      const stdB64 = proxyPayload.replace(/-/g, "+").replace(/_/g, "/");
      const padded = stdB64 + "=".repeat((4 - (stdB64.length % 4)) % 4);
      try {
        const bin = atob(padded);
        decodedProxyBytes = Uint8Array.from(bin, (c) => c.charCodeAt(0));
      } catch (_) {}
      const rawProxyBytes = encoder.encode(proxyPayload);

      if (decodedProxyBytes) {
        messagesToTry.push(concat(timestampBytes, decodedProxyBytes));
        messagesToTry.push(decodedProxyBytes);
        messagesToTry.push(concat(timestampBytes, dotBytes, decodedProxyBytes));
      }
      messagesToTry.push(concat(timestampBytes, rawProxyBytes));
      messagesToTry.push(rawProxyBytes);
      messagesToTry.push(concat(timestampBytes, dotBytes, rawProxyBytes));
    }

    for (const msg of messagesToTry) {
      if (await crypto.subtle.verify({ name: "Ed25519" }, cryptoKey, sigBytes, msg)) {
        return { ok: true };
      }
    }
    let decodedKeys = null;
    if (decodedProxyBytes) {
      try {
        const parsed = JSON.parse(new TextDecoder().decode(decodedProxyBytes));
        if (parsed && typeof parsed === "object") {
          decodedKeys = Object.keys(parsed);
        }
      } catch (_) {}
    }
    return {
      ok: false,
      reason: "verify_mismatch",
      sigLen: signature.length,
      sigBytesLen: sigBytes.length,
      decodedProxyLen: decodedProxyBytes ? decodedProxyBytes.length : 0,
      decodedKeys,
    };
  } catch (err) {
    return { ok: false, reason: `exception: ${err?.message || String(err)}` };
  }
}

// Check if an incoming request genuinely originates from Discord's Activity Proxy
function isDiscordRequest(request) {
  const cfWorker = request.headers.get("cf-worker") || "";
  const fwdHost = request.headers.get("X-Forwarded-Host") || "";
  const fwd = request.headers.get("Forwarded") || "";
  const via = request.headers.get("Via") || "";
  const referer = request.headers.get("Referer") || "";
  const origin = request.headers.get("Origin") || "";
  const userAgent = request.headers.get("User-Agent") || "";

  return (
    cfWorker.includes("discordsays.com") ||
    fwdHost.includes(".discordsays.com") ||
    fwd.includes(".discordsays.com") ||
    referer.includes(".discordsays.com") ||
    referer.includes("discord.com") ||
    origin.includes("discordsays.com") ||
    origin.includes("discord.com") ||
    via.toLowerCase().includes("discord") ||
    userAgent.toLowerCase().includes("discord") ||
    request.headers.has("X-Discord-Proxy-Payload") ||
    request.headers.has("X-Signature-Ed25519")
  );
}

// RFC 6455 compliant WebSocket close helper that ignores invalid/reserved status codes (e.g. 1005, 1006)
function safeCloseWs(ws, code, reason) {
  try {
    if (!ws) return;
    if (code && code >= 1000 && code < 5000 && code !== 1004 && code !== 1005 && code !== 1006 && code !== 1015) {
      ws.close(code, reason || "");
    } else {
      ws.close(1000, "Normal closure");
    }
  } catch (_) {
    try { ws.close(); } catch (_) {}
  }
}

// Encode UTF-8 text into base64 safely for HTTP header transport
function toBase64Utf8(text) {
  const bytes = new TextEncoder().encode(text);
  let bin = "";
  for (const b of bytes) {
    bin += String.fromCharCode(b);
  }
  return btoa(bin);
}

// Extract Discord channel_id from request URL query params or Referer URL
function extractChannelId(request, url) {
  const direct = url.searchParams.get("channel_id")?.trim();
  if (direct) return direct;

  const referer = request.headers.get("Referer");
  if (referer) {
    try {
      const refUrl = new URL(referer);
      const fromRef = refUrl.searchParams.get("channel_id")?.trim();
      if (fromRef) return fromRef;
    } catch (_) {}
  }
  return null;
}

async function resolveTerminalOrigin(env) {
  return (
    (await env.TERMINAL_KV?.get("origin_url")) ||
    (await env.MAGPIE_KV?.get("terminal_origin_url")) ||
    env.TERMINAL_ORIGIN
  );
}

async function resolveDashboardOrigin(env) {
  return (
    (await env.DASHBOARD_KV?.get("origin_url")) ||
    (await env.MAGPIE_KV?.get("dashboard_origin_url")) ||
    env.DASHBOARD_ORIGIN
  );
}

function getCookieValue(request, name) {
  const raw = request.headers.get("Cookie");
  if (!raw) return null;
  for (const part of raw.split(";")) {
    const eq = part.indexOf("=");
    if (eq === -1) continue;
    const k = part.slice(0, eq).trim();
    if (k === name) {
      return decodeURIComponent(part.slice(eq + 1).trim());
    }
  }
  return null;
}

// Query Sidnorez's live in-memory activity mode for zero-lag mode/port resolution (bypasses KV propagation delay)
async function resolveLiveActivityMode(env, channelId) {
  if (!channelId || !env.DASHBOARD_SECRET) return null;
  const dashboardOrigin = await resolveDashboardOrigin(env);
  if (!dashboardOrigin) return null;

  try {
    const endpoint = new URL("/__activity_mode", dashboardOrigin);
    endpoint.searchParams.set("channel_id", channelId);
    const resp = await fetch(endpoint.toString(), {
      headers: { Authorization: `Bearer ${env.DASHBOARD_SECRET}` },
      signal: AbortSignal.timeout(800),
    });
    if (!resp.ok) return null;
    const data = await resp.json();
    if (data && typeof data.mode === "string") {
      return {
        mode: data.mode,
        port: data.port !== undefined && data.port !== null ? String(data.port) : null,
      };
    }
  } catch (_) {}
  return null;
}

async function handleBackendOriginUpdate(request, env, primaryKv, magpieFallbackKey) {
  if (request.method !== "POST") return new Response("Method Not Allowed", { status: 405 });

  const auth = request.headers.get("Authorization");
  if (!env.UPDATE_SECRET || auth !== `Bearer ${env.UPDATE_SECRET}`) {
    return new Response("Unauthorized", { status: 401 });
  }

  try {
    const { origin } = await request.json();
    if (!origin || typeof origin !== "string" || !origin.startsWith("http")) {
      return new Response("Invalid origin", { status: 400 });
    }

    if (primaryKv) {
      await primaryKv.put("origin_url", origin);
    } else if (env.MAGPIE_KV) {
      await env.MAGPIE_KV.put(magpieFallbackKey, origin);
    }
    return Response.json({
      success: true,
      updated_origin: origin,
    });
  } catch (err) {
    return new Response(`Bad request: ${err.message}`, { status: 400 });
  }
}

// Forward pending command directly to terminal bridge so it avoids KV edge-cache delays
async function pushPendingCommandToBridge(env, channelId, command) {
  if (!env.TERMINAL_SECRET) return;
  const terminalOrigin = await resolveTerminalOrigin(env);
  if (!terminalOrigin) return;

  try {
    const endpoint = new URL("/__pending_command", terminalOrigin);
    await fetch(endpoint.toString(), {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${env.TERMINAL_SECRET}`,
      },
      body: JSON.stringify({
        channel_id: channelId,
        command: command || null,
      }),
      signal: AbortSignal.timeout(600),
    });
  } catch (_) {}
}

export default {
  async fetch(request, env, ctx) {
    const url = new URL(request.url);

    // 1. Health check (GET /__status)
    if (url.pathname === "/__status") {
      const activeOrigin = (await env.MAGPIE_KV?.get("origin_url")) || env.TARGET_ORIGIN;
      const hasActiveCookie = Boolean((await env.MAGPIE_KV?.get("active_cookie")) || env.MAGPIE_COOKIE);
      const terminalOrigin = await resolveTerminalOrigin(env);
      const dashboardOrigin = await resolveDashboardOrigin(env);
      return Response.json({
        status: "healthy",
        worker: "magpie-activity",
        active_backend_origin: activeOrigin,
        active_cookie_synced: hasActiveCookie,
        terminal_backend_origin: terminalOrigin || null,
        terminal_backend_configured: Boolean(terminalOrigin),
        dashboard_backend_origin: dashboardOrigin || null,
        dashboard_backend_configured: Boolean(dashboardOrigin),
        ed25519_verification_enforced: Boolean(env.DISCORD_PUBLIC_KEY),
        timestamp: new Date().toISOString(),
      });
    }

    // 2a. Self-healing origin & cookie update from VM daemon for Magpie (POST /__update_origin)
    if (url.pathname === "/__update_origin") {
      if (request.method !== "POST") return new Response("Method Not Allowed", { status: 405 });

      const auth = request.headers.get("Authorization");
      if (!env.UPDATE_SECRET || auth !== `Bearer ${env.UPDATE_SECRET}`) {
        return new Response("Unauthorized", { status: 401 });
      }

      try {
        const { origin, cookie } = await request.json();
        if (!origin || !origin.startsWith("http")) return new Response("Invalid origin", { status: 400 });

        if (env.MAGPIE_KV) {
          await env.MAGPIE_KV.put("origin_url", origin);
          if (cookie && typeof cookie === "string" && cookie.startsWith("magpie_web_")) {
            await env.MAGPIE_KV.put("active_cookie", cookie);
          }
        }
        return Response.json({
          success: true,
          updated_origin: origin,
          updated_cookie: Boolean(cookie),
        });
      } catch (err) {
        return new Response(`Bad request: ${err.message}`, { status: 400 });
      }
    }

    // 2b. Self-healing origin update from VM daemon for Terminal Bridge (POST /__update_terminal_origin)
    if (url.pathname === "/__update_terminal_origin") {
      return await handleBackendOriginUpdate(request, env, env.TERMINAL_KV, "terminal_origin_url");
    }

    // 2b-2. Self-healing origin update from bot/VM daemon for Dashboard (POST /__update_dashboard_origin)
    if (url.pathname === "/__update_dashboard_origin") {
      return await handleBackendOriginUpdate(request, env, env.DASHBOARD_KV, "dashboard_origin_url");
    }

    // 2c. Update active activity mode for channel (POST /__set_launch_mode)
    if (url.pathname === "/__set_launch_mode") {
      if (request.method !== "POST") {
        return new Response("Method Not Allowed", {
          status: 405,
          headers: { "Cache-Control": "no-store" },
        });
      }

      const auth = request.headers.get("Authorization");
      if (!env.UPDATE_SECRET || auth !== `Bearer ${env.UPDATE_SECRET}`) {
        return new Response("Unauthorized", {
          status: 401,
          headers: { "Cache-Control": "no-store" },
        });
      }

      let payload;
      try {
        payload = await request.json();
      } catch (err) {
        return new Response(`Bad request: ${err.message}`, {
          status: 400,
          headers: { "Cache-Control": "no-store" },
        });
      }

      const { channel_id, mode, command, port } = payload || {};

      // Validate channel_id: Discord snowflake (string of 15-22 digits)
      if (
        !channel_id ||
        (typeof channel_id !== "string" && typeof channel_id !== "number") ||
        !/^\d{15,22}$/.test(String(channel_id).trim())
      ) {
        return new Response("Missing or invalid channel_id", {
          status: 400,
          headers: { "Cache-Control": "no-store" },
        });
      }

      const cleanChannelId = String(channel_id).trim();

      // Validate mode: strictly 'terminal', 'magpie', 'dashboard', or 'preview'
      if (
        !mode ||
        (mode !== "terminal" && mode !== "magpie" && mode !== "dashboard" && mode !== "preview")
      ) {
        return new Response("Invalid mode", {
          status: 400,
          headers: { "Cache-Control": "no-store" },
        });
      }

      // Validate port when mode === 'preview'
      let cleanPort = null;
      if (mode === "preview") {
        const parsedPort = Number(port);
        if (!Number.isInteger(parsedPort) || parsedPort < 1024 || parsedPort > 65535) {
          return new Response("Missing or invalid preview port (1024-65535)", {
            status: 400,
            headers: { "Cache-Control": "no-store" },
          });
        }
        cleanPort = String(parsedPort);
      }

      // Validate optional initial terminal command
      let cleanCommand = null;
      if (command !== undefined && command !== null) {
        if (typeof command !== "string") {
          return new Response("Invalid command", {
            status: 400,
            headers: { "Cache-Control": "no-store" },
          });
        }
        const trimmedCmd = command.trim();
        if (trimmedCmd.length > 1000) {
          return new Response("Command too long", {
            status: 400,
            headers: { "Cache-Control": "no-store" },
          });
        }
        if (trimmedCmd.length > 0) {
          cleanCommand = trimmedCmd;
        }
      }

      // Check mode store availability
      const kv = env.TERMINAL_KV || env.MAGPIE_KV || env.DASHBOARD_KV;
      if (!kv) {
        return new Response("Mode store unavailable", {
          status: 503,
          headers: { "Cache-Control": "no-store" },
        });
      }

      const cmdKey = `channel_command:${cleanChannelId}`;
      const portKey = `channel_preview_port:${cleanChannelId}`;

      try {
        const ops = [kv.put(`channel_mode:${cleanChannelId}`, mode, { expirationTtl: 3600 })];

        if (mode === "preview" && cleanPort) {
          ops.push(kv.put(portKey, cleanPort, { expirationTtl: 3600 }));
        }

        if (mode === "terminal" && cleanCommand) {
          ops.push(kv.put(cmdKey, cleanCommand, { expirationTtl: 120 }));
          ops.push(pushPendingCommandToBridge(env, cleanChannelId, cleanCommand));
        } else {
          if (typeof kv.delete === "function") {
            ops.push(kv.delete(cmdKey));
          }
          if (typeof ctx?.waitUntil === "function") {
            ctx.waitUntil(pushPendingCommandToBridge(env, cleanChannelId, null));
          }
        }

        await Promise.all(ops);
      } catch (putErr) {
        return new Response(`Failed to persist launch mode: ${putErr.message}`, {
          status: 500,
          headers: { "Cache-Control": "no-store" },
        });
      }

      // Note: We intentionally avoid setting a global mode fallback (`last_launch_mode`).
      // Cloudflare KV is eventually consistent. Writing a global fallback introduces a race condition
      // where two channels concurrently launching different activities cross-contaminate.
      // Each channel is strictly isolated by channel_id.

      const respPayload = {
        success: true,
        channel_id: cleanChannelId,
        mode,
      };
      if (mode === "terminal" && cleanCommand) {
        respPayload.command = cleanCommand;
      }
      if (mode === "preview" && cleanPort) {
        respPayload.port = Number(cleanPort);
      }

      return Response.json(respPayload, {
        status: 200,
        headers: {
          "Content-Type": "application/json",
          "Cache-Control": "no-store",
        },
      });
    }

    // 3. Security gate: Block all direct public internet access
    if (!isDiscordRequest(request)) {
      return new Response(
        "Access Denied: Direct internet access is blocked. Launch this activity directly from Discord (/magpie, /terminal, or /open).",
        {
          status: 403,
          headers: {
            "Content-Type": "text/plain",
            "Cache-Control": "no-store",
          },
        }
      );
    }

    // 4. Cryptographic Ed25519 verification if signature & public key are present
    const signature = request.headers.get("X-Signature-Ed25519");
    let rawBody = null;
    if (request.method !== "GET" && request.method !== "HEAD") {
      rawBody = await request.arrayBuffer();
    }

    if (signature && env.DISCORD_PUBLIC_KEY) {
      const verifyResult = await verifyDiscordSignature(request, rawBody, env.DISCORD_PUBLIC_KEY);
      if (!verifyResult.ok) {
        return Response.json(
          {
            error: "Unauthorized: Invalid Discord cryptographic signature (Ed25519)",
            debug: verifyResult,
          },
          {
            status: 401,
            headers: { "Cache-Control": "no-store" },
          }
        );
      }
    }

    // 5. Resolve active backend origin (Dashboard first, then Terminal, then Magpie)
    let backendOrigin;
    let injectTerminalAuth = false;
    let injectDashboardAuth = false;

    let pathname = url.pathname;
    if (pathname.startsWith("/.proxy/")) {
      pathname = "/" + pathname.slice(8);
    } else if (pathname === "/.proxy") {
      pathname = "/";
    }

    const queryMode = url.searchParams.get("mode");
    const isWebSocket = request.headers.get("Upgrade")?.toLowerCase() === "websocket";

    const isExplicitDashboardPath = pathname.startsWith("/dashboard");
    const isExplicitPreviewPath = pathname.startsWith("/preview/");
    const isExplicitTerminalPath =
      pathname.startsWith("/terminal") || pathname === "/ws" || pathname === "/ws/";

    const modeKv = env.TERMINAL_KV || env.MAGPIE_KV || env.DASHBOARD_KV;
    const cleanChannelId = extractChannelId(request, url);
    let channelMode = null;
    let channelPreviewPort = url.searchParams.get("port")?.trim() || null;
    if (
      !isExplicitDashboardPath &&
      !isExplicitPreviewPath &&
      !isExplicitTerminalPath &&
      queryMode !== "dashboard" &&
      queryMode !== "terminal" &&
      queryMode !== "magpie"
    ) {
      if (cleanChannelId) {
        const live = await resolveLiveActivityMode(env, cleanChannelId);
        if (live) {
          channelMode = live.mode;
          if (live.mode === "preview" && !channelPreviewPort && live.port) {
            channelPreviewPort = live.port;
          }
        } else if (modeKv) {
          try {
            channelMode = await modeKv.get(`channel_mode:${cleanChannelId}`);
            if (channelMode === "preview" && !channelPreviewPort) {
              channelPreviewPort = await modeKv.get(`channel_preview_port:${cleanChannelId}`);
            }
          } catch (_) {
            channelMode = null;
          }
        }
      } else {
        // Subresource requests inside the Discord Activity iframe often lack ?channel_id=...
        // Fall back to the sticky per-iframe sidnorez_activity cookie set on the root HTML load.
        const cookieVal = getCookieValue(request, "sidnorez_activity");
        if (cookieVal) {
          if (cookieVal.startsWith("preview:")) {
            const portPart = cookieVal.slice("preview:".length).trim();
            if (/^\d{4,5}$/.test(portPart)) {
              channelMode = "preview";
              if (!channelPreviewPort) channelPreviewPort = portPart;
            }
          } else if (
            cookieVal === "dashboard" ||
            cookieVal === "terminal" ||
            cookieVal === "magpie"
          ) {
            channelMode = cookieVal;
          }
        }
      }
    }

    let isPreview = false;
    if (isExplicitPreviewPath || (queryMode === "preview" && channelPreviewPort)) {
      isPreview = true;
    } else if (
      !isExplicitDashboardPath &&
      !isExplicitTerminalPath &&
      queryMode !== "dashboard" &&
      queryMode !== "terminal" &&
      queryMode !== "magpie" &&
      channelMode === "preview" &&
      channelPreviewPort
    ) {
      isPreview = true;
    }

    // Dashboard routing MUST be evaluated before Terminal so /dashboard/ws and dashboard-mode
    // WebSockets are not hijacked by Terminal's `|| isWebSocket` fallback.
    let isDashboard = false;
    if (!isPreview && isExplicitDashboardPath) {
      isDashboard = true;
    } else if (!isPreview && !isExplicitTerminalPath) {
      if (queryMode === "dashboard") {
        isDashboard = true;
      } else if (
        (pathname === "/" || pathname === "" || isWebSocket) &&
        queryMode !== "terminal" &&
        queryMode !== "magpie" &&
        channelMode === "dashboard"
      ) {
        isDashboard = true;
      }
    }

    // Terminal routing conditions (|| isWebSocket fallback applies ONLY when isDashboard/isPreview are false):
    let isTerminal = false;
    if (!isDashboard && !isPreview) {
      isTerminal = isExplicitTerminalPath || isWebSocket;

      if (!isTerminal && (pathname === "/" || pathname === "")) {
        if (queryMode === "terminal") {
          isTerminal = true;
        } else if (queryMode === "magpie") {
          isTerminal = false;
        } else if (channelMode === "terminal") {
          isTerminal = true;
        }
      }
    }

    if (isPreview || isDashboard) {
      const dashboardOrigin = await resolveDashboardOrigin(env);
      if (!dashboardOrigin) {
        return new Response("Dashboard/Preview backend origin is not configured yet.", {
          status: 503,
          headers: { "Content-Type": "text/plain", "Cache-Control": "no-store" },
        });
      }
      backendOrigin = dashboardOrigin;
      injectDashboardAuth = true;
    } else if (isTerminal) {
      const terminalOrigin = await resolveTerminalOrigin(env);
      if (!terminalOrigin) {
        return new Response("Terminal bridge origin is not configured yet.", {
          status: 503,
          headers: { "Content-Type": "text/plain", "Cache-Control": "no-store" },
        });
      }
      backendOrigin = terminalOrigin;
      injectTerminalAuth = true;
    } else {
      const targetOrigin = (await env.MAGPIE_KV?.get("origin_url")) || env.TARGET_ORIGIN;
      if (!targetOrigin) {
        return new Response("Magpie backend origin is not configured yet.", {
          status: 503,
          headers: { "Content-Type": "text/plain", "Cache-Control": "no-store" },
        });
      }
      backendOrigin = targetOrigin;
    }

    // Resolve active session authentication cookie (only for Magpie backend)
    const activeCookie = !injectTerminalAuth && !injectDashboardAuth
      ? ((await env.MAGPIE_KV?.get("active_cookie")) || env.MAGPIE_COOKIE)
      : null;

    // 6. WebSocket proxying (streaming / terminal / dashboard / preview sessions)
    if (isWebSocket) {
      let wsPath = pathname;
      if (isPreview) {
        if (!isExplicitPreviewPath && channelPreviewPort) {
          wsPath = `/preview/${channelPreviewPort}${wsPath === "" ? "/" : wsPath}`;
        }
      } else if (isDashboard) {
        if (wsPath === "/" || wsPath === "") {
          wsPath = "/dashboard/ws";
        }
      } else {
        if (wsPath === "/ws" || wsPath === "/ws/") {
          wsPath = "/terminal/ws";
        } else if (wsPath === "/" || wsPath === "") {
          wsPath = "/terminal/ws";
        }
      }

      const wsUrl = new URL(wsPath + url.search, backendOrigin);
      if (wsUrl.protocol === "wss:") wsUrl.protocol = "https:";
      if (wsUrl.protocol === "ws:") wsUrl.protocol = "http:";

      const wsHeaders = new Headers(request.headers);
      wsHeaders.set("Host", wsUrl.host);
      wsHeaders.set("Upgrade", "websocket");
      wsHeaders.set("Connection", "Upgrade");
      if (activeCookie) wsHeaders.set("Cookie", activeCookie);
      if (injectTerminalAuth && env.TERMINAL_SECRET) {
        wsHeaders.set("Authorization", `Bearer ${env.TERMINAL_SECRET}`);
      }
      if (injectDashboardAuth && env.DASHBOARD_SECRET) {
        wsHeaders.set("Authorization", `Bearer ${env.DASHBOARD_SECRET}`);
      }

      const kv = env.TERMINAL_KV || env.MAGPIE_KV;
      const wsChannelId = extractChannelId(request, url);
      let wsCommandKey = null;
      if (wsChannelId) {
        wsHeaders.set("X-Discord-Channel-Id", wsChannelId);
        if (isTerminal && kv) {
          wsCommandKey = `channel_command:${wsChannelId}`;
          try {
            const pendingCmd = await kv.get(wsCommandKey);
            if (pendingCmd) {
              wsHeaders.set("X-Terminal-Command", toBase64Utf8(pendingCmd));
            }
          } catch (_) {}
        }
      }

      try {
        const backendResponse = await fetch(wsUrl.toString(), {
          headers: wsHeaders,
        });

        const backendWs = backendResponse.webSocket;
        if (!backendWs) {
          return backendResponse;
        }

        if (wsCommandKey && kv && typeof kv.delete === "function") {
          try {
            await kv.delete(wsCommandKey);
          } catch (_) {}
        }

        const pair = new WebSocketPair();
        const [client, server] = Object.values(pair);

        server.binaryType = "arraybuffer";
        backendWs.binaryType = "arraybuffer";

        server.accept();
        backendWs.accept();

        server.addEventListener("message", async (event) => {
          try {
            let data = event.data;
            if (typeof data !== "string" && !(data instanceof ArrayBuffer) && !ArrayBuffer.isView(data)) {
              if (data && typeof data.arrayBuffer === "function") {
                data = await data.arrayBuffer();
              }
            }
            backendWs.send(data);
          } catch (_) {}
        });

        backendWs.addEventListener("message", async (event) => {
          try {
            let data = event.data;
            if (typeof data !== "string" && !(data instanceof ArrayBuffer) && !ArrayBuffer.isView(data)) {
              if (data && typeof data.arrayBuffer === "function") {
                data = await data.arrayBuffer();
              }
            }
            server.send(data);
          } catch (_) {}
        });

        server.addEventListener("close", (event) => {
          safeCloseWs(backendWs, event.code, event.reason);
        });

        backendWs.addEventListener("close", (event) => {
          safeCloseWs(server, event.code, event.reason);
        });

        server.addEventListener("error", () => {
          safeCloseWs(backendWs, 1011, "Client WS error");
        });

        backendWs.addEventListener("error", () => {
          safeCloseWs(server, 1011, "Backend WS error");
        });

        return new Response(null, {
          status: 101,
          webSocket: client,
        });
      } catch (err) {
        return new Response(`WebSocket connection failed: ${err.message}`, {
          status: 502,
          headers: { "Content-Type": "text/plain" },
        });
      }
    }

    // 7. Forward HTTP request with injected authentication
    let forwardPath = pathname;
    if (isPreview) {
      if (!isExplicitPreviewPath && channelPreviewPort) {
        forwardPath = `/preview/${channelPreviewPort}${forwardPath === "" ? "/" : forwardPath}`;
      }
    } else if (isDashboard && (forwardPath === "/" || forwardPath === "")) {
      forwardPath = "/dashboard";
    } else if (isTerminal && (forwardPath === "/" || forwardPath === "")) {
      forwardPath = "/terminal/";
    }
    const targetUrl = new URL(forwardPath + url.search, backendOrigin);

    const forwardHeaders = new Headers(request.headers);
    forwardHeaders.set("Host", targetUrl.host);
    if (activeCookie) forwardHeaders.set("Cookie", activeCookie);
    if (injectTerminalAuth && env.TERMINAL_SECRET) {
      forwardHeaders.set("Authorization", `Bearer ${env.TERMINAL_SECRET}`);
    }
    if (injectDashboardAuth && env.DASHBOARD_SECRET) {
      forwardHeaders.set("Authorization", `Bearer ${env.DASHBOARD_SECRET}`);
    }

    try {
      const resp = await fetch(targetUrl.toString(), {
        method: request.method,
        headers: forwardHeaders,
        body: rawBody,
        redirect: "manual",
      });

      // 8. Rewrite response headers for Discord iframe compatibility
      const respHeaders = new Headers(resp.headers);

      // Rewrite redirects back to Worker or preserve iframe host
      const location = respHeaders.get("Location");
      if (location) {
        try {
          const locUrl = new URL(location, backendOrigin);
          const fwdHost = request.headers.get("X-Forwarded-Host");
          if (fwdHost) {
            locUrl.host = fwdHost;
            locUrl.protocol = "https:";
            respHeaders.set("Location", locUrl.toString());
          } else {
            locUrl.host = url.host;
            locUrl.protocol = url.protocol;
            respHeaders.set("Location", locUrl.toString());
          }
        } catch (_) {}
      }

      // Remove headers that prevent iframe rendering inside Discord
      respHeaders.delete("X-Frame-Options");
      respHeaders.delete("Content-Security-Policy");

      // Enforce Cache-Control: no-store on Activity HTML and root entrypoints
      const contentType = (respHeaders.get("Content-Type") || "").toLowerCase();
      if (
        contentType.includes("text/html") ||
        contentType.includes("application/xhtml+xml") ||
        forwardPath === "/" ||
        forwardPath === "" ||
        forwardPath === "/terminal/" ||
        forwardPath === "/terminal" ||
        forwardPath === "/dashboard" ||
        forwardPath === "/dashboard/"
      ) {
        respHeaders.set("Cache-Control", "no-store");
      }

      // Pin subresource requests inside the iframe to the resolved Activity mode/port
      if ((pathname === "/" || pathname === "") && !isWebSocket) {
        const cookieMode = isPreview && channelPreviewPort
          ? `preview:${channelPreviewPort}`
          : isDashboard
            ? "dashboard"
            : isTerminal
              ? "terminal"
              : "magpie";
        respHeaders.append(
          "Set-Cookie",
          `sidnorez_activity=${encodeURIComponent(cookieMode)}; Path=/; SameSite=None; Secure; HttpOnly`
        );
      }

      return new Response(resp.body, {
        status: resp.status,
        statusText: resp.statusText,
        headers: respHeaders,
      });
    } catch (err) {
      return new Response(`Failed to reach backend: ${err.message}`, {
        status: 502,
        headers: { "Content-Type": "text/plain", "Cache-Control": "no-store" },
      });
    }
  },
};
