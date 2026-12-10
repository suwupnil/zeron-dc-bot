import { useEffect, useRef, useState } from "react";
import { wsUrl } from "../cdp-api";
import { Notice } from "./notice";

export type WsConnectionState = "connecting" | "online" | "reconnecting" | "offline";

export function CdpStage({
  activeTabId,
  onWsStatusChange,
  onSendReady,
}: {
  activeTabId: string | null;
  onWsStatusChange: (status: WsConnectionState) => void;
  onSendReady: (sendFn: (payload: Record<string, unknown>) => void) => void;
}) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const wsRef = useRef<WebSocket | null>(null);
  const activeTabRef = useRef<string | null>(activeTabId);
  const lastMoveRef = useRef(0);
  const [hasFrame, setHasFrame] = useState(false);

  activeTabRef.current = activeTabId;

  const sendWs = (payload: Record<string, unknown>) => {
    const ws = wsRef.current;
    if (ws && ws.readyState === WebSocket.OPEN) {
      ws.send(JSON.stringify(payload));
    }
  };

  useEffect(() => {
    onSendReady(sendWs);
  }, [onSendReady]);

  useEffect(() => {
    let closed = false;
    let retryTimer: number | undefined;

    const connect = () => {
      if (closed) return;
      onWsStatusChange("connecting");
      const ws = new WebSocket(wsUrl());
      wsRef.current = ws;

      ws.onopen = () => {
        if (!closed) onWsStatusChange("online");
      };

      ws.onclose = () => {
        if (closed) return;
        onWsStatusChange("reconnecting");
        retryTimer = window.setTimeout(connect, 1500);
      };

      ws.onerror = () => {
        if (!closed) onWsStatusChange("offline");
      };

      ws.onmessage = (event) => {
        try {
          const msg = JSON.parse(event.data);
          if (msg.type === "frame" && msg.data) {
            if (!activeTabRef.current || msg.tab_id === activeTabRef.current) {
              const canvas = canvasRef.current;
              if (!canvas) return;
              const ctx = canvas.getContext("2d");
              if (!ctx) return;
              if (
                msg.width &&
                msg.height &&
                (canvas.width !== msg.width || canvas.height !== msg.height)
              ) {
                canvas.width = msg.width;
                canvas.height = msg.height;
              }
              const img = new Image();
              img.onload = () => {
                ctx.drawImage(img, 0, 0, canvas.width, canvas.height);
                setHasFrame(true);
              };
              img.src = "data:image/jpeg;base64," + msg.data;
            }
          }
        } catch {
          // ignore malformed frame JSON
        }
      };
    };

    connect();
    return () => {
      closed = true;
      if (retryTimer) window.clearTimeout(retryTimer);
      wsRef.current?.close();
    };
  }, [onWsStatusChange]);

  const canvasCoords = (clientX: number, clientY: number) => {
    const canvas = canvasRef.current;
    if (!canvas) return { x: 0, y: 0 };
    const rect = canvas.getBoundingClientRect();
    const x = ((clientX - rect.left) * canvas.width) / rect.width;
    const y = ((clientY - rect.top) * canvas.height) / rect.height;
    return { x: Math.round(x), y: Math.round(y) };
  };

  const mouseButtonName = (btn: number) => {
    if (btn === 2) return "right";
    if (btn === 1) return "middle";
    return "left";
  };

  const eventModifiers = (e: {
    altKey: boolean;
    ctrlKey: boolean;
    metaKey: boolean;
    shiftKey: boolean;
  }) =>
    (e.altKey ? 1 : 0) |
    (e.ctrlKey ? 2 : 0) |
    (e.metaKey ? 4 : 0) |
    (e.shiftKey ? 8 : 0);

  return (
    <section className="stage" data-devtools="closed" aria-label="Live browser view">
      <div className="player" style={{ position: "relative" }}>
        <canvas
          ref={canvasRef}
          width={1280}
          height={800}
          tabIndex={0}
          style={{
            maxWidth: "100%",
            maxHeight: "100%",
            width: "auto",
            height: "auto",
            background: "#fff",
            borderRadius: "8px",
            outline: "none",
            boxShadow: "0 12px 36px rgba(0, 0, 0, 0.45)",
          }}
          onMouseDown={(e) => {
            canvasRef.current?.focus();
            const { x, y } = canvasCoords(e.clientX, e.clientY);
            sendWs({
              type: "mouse",
              tab_id: activeTabId,
              kind: "mousePressed",
              x,
              y,
              button: mouseButtonName(e.button),
              click_count: e.detail || 1,
              modifiers: eventModifiers(e),
            });
          }}
          onMouseUp={(e) => {
            const { x, y } = canvasCoords(e.clientX, e.clientY);
            sendWs({
              type: "mouse",
              tab_id: activeTabId,
              kind: "mouseReleased",
              x,
              y,
              button: mouseButtonName(e.button),
              click_count: 1,
              modifiers: eventModifiers(e),
            });
          }}
          onMouseMove={(e) => {
            const now = performance.now();
            if (now - lastMoveRef.current < 35) return;
            lastMoveRef.current = now;
            const { x, y } = canvasCoords(e.clientX, e.clientY);
            sendWs({
              type: "mouse",
              tab_id: activeTabId,
              kind: "mouseMoved",
              x,
              y,
              button: "none",
              click_count: 0,
              modifiers: eventModifiers(e),
            });
          }}
          onContextMenu={(e) => e.preventDefault()}
          onWheel={(e) => {
            e.preventDefault();
            const { x, y } = canvasCoords(e.clientX, e.clientY);
            sendWs({
              type: "wheel",
              tab_id: activeTabId,
              x,
              y,
              delta_x: e.deltaX,
              delta_y: e.deltaY,
            });
          }}
          onKeyDown={(e) => {
            e.preventDefault();
            const isPrintable = e.key.length === 1 && !e.ctrlKey && !e.metaKey && !e.altKey;
            sendWs({
              type: "key",
              tab_id: activeTabId,
              kind: "keyDown",
              key: e.key,
              code: e.code,
              text: isPrintable ? e.key : e.key === "Enter" ? "\r" : undefined,
              windows_virtual_key_code: e.keyCode || undefined,
              modifiers: eventModifiers(e),
            });
          }}
          onKeyUp={(e) => {
            e.preventDefault();
            sendWs({
              type: "key",
              tab_id: activeTabId,
              kind: "keyUp",
              key: e.key,
              code: e.code,
              windows_virtual_key_code: e.keyCode || undefined,
              modifiers: eventModifiers(e),
            });
          }}
        />
        {!hasFrame && (
          <div style={{ position: "absolute", inset: 0, display: "grid", placeItems: "center", pointerEvents: "none" }}>
            <Notice title="Waiting for browser frame" busy />
          </div>
        )}
      </div>
    </section>
  );
}
