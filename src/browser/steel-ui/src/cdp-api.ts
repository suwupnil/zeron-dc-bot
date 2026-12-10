export interface BrowserTab {
  id: string;
  title: string;
  url: string;
}

export interface BrowserStatus {
  running: boolean;
  cdp_port: number;
  ui_port: number;
  profile_dir: string;
  binary_path: string | null;
  active_tab_id: string | null;
}

export interface TabsResponse {
  tabs: BrowserTab[];
  active_tab_id: string | null;
  status: BrowserStatus;
}

export function getBasePath(): string {
  const m = window.location.pathname.match(/^(\/preview\/\d+\/)/);
  if (m?.[1]) return m[1];
  if (window.location.pathname.match(/^\/preview\/\d+$/)) {
    return window.location.pathname + "/";
  }
  return "/";
}

function appendContextParams(rawUrl: string): string {
  const srcParams = new URLSearchParams(window.location.search);
  const extra = new URLSearchParams();
  const channelId = srcParams.get("channel_id")?.trim();
  const port = srcParams.get("port")?.trim();
  if (channelId) extra.set("channel_id", channelId);
  if (port) extra.set("port", port);
  const qs = extra.toString();
  if (!qs) return rawUrl;
  const sep = rawUrl.includes("?") ? "&" : "?";
  return `${rawUrl}${sep}${qs}`;
}

export function apiUrl(path: string): string {
  return appendContextParams(getBasePath() + path.replace(/^\//, ""));
}

export function wsUrl(): string {
  const proto = window.location.protocol === "https:" ? "wss://" : "ws://";
  return appendContextParams(proto + window.location.host + getBasePath() + "browser-ws");
}

export async function fetchTabs(): Promise<TabsResponse> {
  const res = await fetch(apiUrl("api/tabs"));
  if (!res.ok) throw new Error(`HTTP ${res.status}`);
  return res.json();
}

export async function createTab(url = "https://example.com"): Promise<BrowserTab> {
  const res = await fetch(apiUrl("api/tabs"), {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ url }),
  });
  if (!res.ok) throw new Error(`HTTP ${res.status}`);
  return res.json();
}

export async function closeTab(id: string): Promise<void> {
  await fetch(apiUrl(`api/tabs/${encodeURIComponent(id)}`), { method: "DELETE" });
}

export async function selectTab(id: string): Promise<void> {
  await fetch(apiUrl(`api/tabs/${encodeURIComponent(id)}/select`), { method: "POST" });
}

export async function navigateTab(tabId: string | null, url: string): Promise<void> {
  await fetch(apiUrl("api/navigate"), {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ tab_id: tabId, url }),
  });
}

export async function navAction(action: "back" | "forward" | "reload"): Promise<void> {
  await fetch(apiUrl(`api/nav/${action}`), { method: "POST" });
}
