import type { BrowserStatus, BrowserTab } from "../cdp-api";
import type { Tone } from "../format";
import {
  ArrowUpRightIcon,
  BranchIcon,
  RailIcon,
  SteelLogo,
  WindowIcon,
} from "./icons";

export type ApiStatus = "connecting" | "online" | "reconnecting" | "offline";

const statusMeta: Record<ApiStatus, { label: string; tone: Tone }> = {
  connecting: { label: "Connecting…", tone: "yellow" },
  online: { label: "Live CDP", tone: "blue" },
  reconnecting: { label: "Reconnecting…", tone: "yellow" },
  offline: { label: "Offline", tone: "red" },
};

export function Rail({
  status,
  tabs,
  activeTabId,
  browserStatus,
  onSelectTab,
  onNewTab,
  onCloseTab,
  onCollapse,
}: {
  status: ApiStatus;
  tabs: BrowserTab[];
  activeTabId: string | null;
  browserStatus: BrowserStatus | null;
  onSelectTab: (id: string) => void;
  onNewTab: () => void;
  onCloseTab: (id: string) => void;
  onCollapse: () => void;
}) {
  const badge = statusMeta[status];

  return (
    <aside className="rail" aria-label="Sidebar">
      <div className="rail-head">
        <SteelLogo
          className="rail-logo"
          role="img"
          aria-hidden={false}
          aria-label="Sidnorez Browser"
        />
        <button
          type="button"
          className="bar-button"
          aria-label="Collapse sidebar"
          aria-expanded={true}
          title="Collapse sidebar"
          onClick={onCollapse}
        >
          <RailIcon />
        </button>
      </div>

      <nav className="rail-nav" aria-label="Tabs and Engine">
        <div className="rail-group">
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", paddingRight: "4px" }}>
            <p className="rail-group-title">Tabs ({tabs.length})</p>
            <button
              type="button"
              className="bar-button"
              style={{ width: "24px", height: "24px" }}
              title="New Tab"
              aria-label="New Tab"
              onClick={onNewTab}
            >
              +
            </button>
          </div>
          <div className="rail-items">
            {tabs.map((tab) => {
              const isActive = tab.id === activeTabId;
              return (
                <div
                  key={tab.id}
                  className="rail-item"
                  role="button"
                  tabIndex={0}
                  aria-current={isActive ? "page" : undefined}
                  title={tab.url || tab.title}
                  onClick={() => onSelectTab(tab.id)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" || e.key === " ") onSelectTab(tab.id);
                  }}
                  style={{ cursor: "pointer", justifyContent: "space-between" }}
                >
                  <span style={{ display: "flex", alignItems: "center", gap: "8px", minWidth: 0, flex: 1 }}>
                    <WindowIcon />
                    <span className="rail-item-label">
                      {tab.title || tab.url || "New Tab"}
                    </span>
                  </span>
                  <button
                    type="button"
                    aria-label={`Close ${tab.title || "tab"}`}
                    title="Close tab"
                    onClick={(e) => {
                      e.stopPropagation();
                      onCloseTab(tab.id);
                    }}
                    style={{
                      border: "none",
                      background: "transparent",
                      color: "inherit",
                      cursor: "pointer",
                      opacity: 0.65,
                      padding: "0 4px",
                      fontSize: "14px",
                      lineHeight: 1,
                    }}
                  >
                    ×
                  </button>
                </div>
              );
            })}
          </div>
        </div>

        {browserStatus && (
          <div className="rail-group">
            <p className="rail-group-title">Engine</p>
            <div className="rail-items" style={{ fontSize: "12px", opacity: 0.8, padding: "0 8px", display: "grid", gap: "4px" }}>
              <div>CDP: :{browserStatus.cdp_port}</div>
              <div title={browserStatus.profile_dir} style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                Profile: {browserStatus.profile_dir}
              </div>
            </div>
          </div>
        )}

        <div className="rail-group">
          <p className="rail-group-title">UI Credit</p>
          <div className="rail-items">
            <a
              className="rail-item"
              href="https://github.com/steel-dev/steel-browser"
              target="_blank"
              rel="noreferrer"
            >
              <BranchIcon />
              <span className="rail-item-label">steel-browser UI</span>
              <ArrowUpRightIcon className="rail-item-trail" />
            </a>
          </div>
        </div>
      </nav>

      <div className="rail-foot">
        <div className="api-status" role="status" data-tone={badge.tone}>
          <span className="api-status-dot" />
          {badge.label}
        </div>
      </div>
    </aside>
  );
}
