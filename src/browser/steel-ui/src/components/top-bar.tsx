import { useEffect, useState, type FormEvent } from "react";
import type { BrowserTab } from "../cdp-api";
import { RailIcon } from "./icons";

export function TopBar({
  railOpen,
  onToggleRail,
  activeTab,
  onBack,
  onForward,
  onReload,
  onNavigate,
  onNewTab,
}: {
  railOpen: boolean;
  onToggleRail: () => void;
  activeTab: BrowserTab | null;
  onBack: () => void;
  onForward: () => void;
  onReload: () => void;
  onNavigate: (url: string) => void;
  onNewTab: () => void;
}) {
  const [urlValue, setUrlValue] = useState(activeTab?.url ?? "");

  useEffect(() => {
    setUrlValue(activeTab?.url ?? "");
  }, [activeTab?.id, activeTab?.url]);

  const handleSubmit = (e: FormEvent) => {
    e.preventDefault();
    const trimmed = urlValue.trim();
    if (trimmed) {
      onNavigate(trimmed);
    }
  };

  return (
    <header className="top-bar" style={{ gap: "8px" }}>
      {!railOpen && (
        <button
          type="button"
          className="bar-button rail-toggle"
          aria-label="Expand sidebar"
          aria-expanded={false}
          title="Expand sidebar"
          onClick={onToggleRail}
        >
          <RailIcon />
        </button>
      )}
      <button type="button" className="bar-button" title="Back" aria-label="Back" onClick={onBack}>
        ←
      </button>
      <button type="button" className="bar-button" title="Forward" aria-label="Forward" onClick={onForward}>
        →
      </button>
      <button type="button" className="bar-button" title="Reload" aria-label="Reload" onClick={onReload}>
        ↻
      </button>
      <form onSubmit={handleSubmit} style={{ flex: 1, display: "flex" }}>
        <input
          type="text"
          value={urlValue}
          onChange={(e) => setUrlValue(e.target.value)}
          placeholder="Enter URL or search..."
          aria-label="Address bar"
          style={{
            width: "100%",
            height: "30px",
            padding: "0 12px",
            borderRadius: "8px",
            border: "1px solid var(--border, rgba(255,255,255,0.12))",
            background: "var(--bg-subtle, rgba(0,0,0,0.28))",
            color: "inherit",
            fontSize: "13px",
            outline: "none",
          }}
        />
      </form>
      <button
        type="button"
        className="bar-button"
        title="New Tab"
        aria-label="New Tab"
        onClick={onNewTab}
      >
        +
      </button>
    </header>
  );
}
