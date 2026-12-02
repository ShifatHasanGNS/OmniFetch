const RPC_BASE = "http://127.0.0.1:6801/api/v1";

chrome.runtime.onInstalled.addListener(() => {
  chrome.contextMenus.create({
    id: "omnifetch-download-link",
    title: "Download with OmniFetch",
    contexts: ["link", "image", "video", "audio"]
  });
  chrome.contextMenus.create({
    id: "omnifetch-scan-page",
    title: "Scan Page with OmniFetch",
    contexts: ["page"]
  });
});

async function getCookieHeaderForUrl(targetUrl) {
  try {
    const cookies = await chrome.cookies.getAll({ url: targetUrl });
    if (!cookies || cookies.length === 0) return null;
    return cookies.map((c) => `${c.name}=${c.value}`).join("; ");
  } catch (_) {
    return null;
  }
}

async function sendToOmniFetch(endpoint, payload) {
  try {
    const resp = await fetch(`${RPC_BASE}${endpoint}`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload)
    });
    if (resp.ok) return await resp.json();
  } catch (_) {}

  // Fallback to Native Messaging host when local RPC server is not running.
  if (endpoint === "/enqueue") {
    return chrome.runtime.sendNativeMessage("com.omnifetch.native", {
      action: "enqueue",
      request: payload
    });
  }
  return null;
}

chrome.contextMenus.onClicked.addListener(async (info, tab) => {
  if (info.menuItemId === "omnifetch-download-link") {
    const targetUrl = info.linkUrl || info.srcUrl;
    if (!targetUrl) return;
    const headers = {};
    const cookieHeader = await getCookieHeaderForUrl(targetUrl);
    if (cookieHeader) headers["Cookie"] = cookieHeader;
    if (tab && tab.url) headers["Referer"] = tab.url;

    await sendToOmniFetch("/enqueue", {
      url: targetUrl,
      output_dir: "./downloads",
      filename_override: null,
      kind_hint: null,
      headers,
      proxy_url: null,
      connections_max: 8,
      speed_limit_bytes_per_second: null,
      post_process: [],
      content_filter: null
    });
  } else if (info.menuItemId === "omnifetch-scan-page" && tab && tab.url) {
    await sendToOmniFetch("/scan", {
      url: tab.url,
      mode: "Auto",
      filter: { categories: ["All"] },
      output_dir: "./downloads"
    });
  }
});
