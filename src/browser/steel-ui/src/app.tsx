import { useCallback, useEffect, useRef, useState } from "react";
import {
  closeTab,
  createTab,
  fetchTabs,
  navAction,
  navigateTab,
  selectTab,
  type BrowserStatus,
  type BrowserTab,
} from "./cdp-api";
import { CdpStage, type WsConnectionState } from "./components/cdp-stage";
import { Rail } from "./components/rail";
import { TopBar } from "./components/top-bar";
import { useStoredToggle } from "./hooks";

export function App() {
  const [railOpen, toggleRail] = useStoredToggle("steel-browser:rail", true);
  const [tabs, setTabs] = useState<BrowserTab[]>([]);
  const [activeTabId, setActiveTabId] = useState<string | null>(null);
  const [browserStatus, setBrowserStatus] = useState<BrowserStatus | null>(null);
  const [wsStatus, setWsStatus] = useState<WsConnectionState>("connecting");
  const sendWsRef = useRef<(payload: Record<string, unknown>) => void>(() => {});

  const refreshTabs = useCallback(async () => {
    try {
      const data = await fetchTabs();
      setTabs(data.tabs || []);
      setBrowserStatus(data.status || null);
      if (data.active_tab_id) {
        setActiveTabId(data.active_tab_id);
      } else if (data.tabs?.length) {
        setActiveTabId((prev) =>
          prev && data.tabs.some((t) => t.id === prev) ? prev : (data.tabs[0]?.id ?? null)
        );
      }
    } catch {
      // retry on next interval
    }
  }, []);

  useEffect(() => {
    refreshTabs();
    const timer = window.setInterval(refreshTabs, 3000);
    return () => window.clearInterval(timer);
  }, [refreshTabs]);

  const handleSelectTab = async (id: string) => {
    setActiveTabId(id);
    sendWsRef.current({ type: "select_tab", tab_id: id });
    await selectTab(id);
    await refreshTabs();
  };

  const handleNewTab = async () => {
    const tab = await createTab("https://example.com");
    setActiveTabId(tab.id);
    await refreshTabs();
  };

  const handleCloseTab = async (id: string) => {
    await closeTab(id);
    await refreshTabs();
  };

  const handleNavigate = async (url: string) => {
    await navigateTab(activeTabId, url);
    window.setTimeout(refreshTabs, 600);
  };

  const activeTab = tabs.find((t) => t.id === activeTabId) ?? null;

  return (
    <div className="shell" data-rail={railOpen ? "open" : "closed"}>
      {railOpen && (
        <Rail
          status={wsStatus}
          tabs={tabs}
          activeTabId={activeTabId}
          browserStatus={browserStatus}
          onSelectTab={handleSelectTab}
          onNewTab={handleNewTab}
          onCloseTab={handleCloseTab}
          onCollapse={toggleRail}
        />
      )}
      <div className="body">
        <main className="panel">
          <TopBar
            railOpen={railOpen}
            onToggleRail={toggleRail}
            activeTab={activeTab}
            onBack={() => navAction("back")}
            onForward={() => navAction("forward")}
            onReload={() => navAction("reload")}
            onNavigate={handleNavigate}
            onNewTab={handleNewTab}
          />
          <div className="workspace" style={{ gridTemplateColumns: "1fr" }}>
            <CdpStage
              activeTabId={activeTabId}
              onWsStatusChange={setWsStatus}
              onSendReady={(fn) => {
                sendWsRef.current = fn;
              }}
            />
          </div>
        </main>
      </div>
    </div>
  );
}
