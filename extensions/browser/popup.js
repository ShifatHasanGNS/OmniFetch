const RPC_BASE = "http://127.0.0.1:6801/api/v1";

document.querySelectorAll("button[data-cat]").forEach((btn) => {
  btn.addEventListener("click", async () => {
    const status = document.getElementById("status");
    const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
    if (!tab || !tab.url) {
      status.textContent = "No active tab URL.";
      return;
    }
    const category = btn.getAttribute("data-cat");
    status.textContent = `Sending (${category})...`;
    try {
      const resp = await fetch(`${RPC_BASE}/scan`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          url: tab.url,
          mode: "Auto",
          filter: { categories: [category] },
          output_dir: "./downloads"
        })
      });
      if (resp.ok) {
        const data = await resp.json();
        status.textContent = `Queued ${data.queued_task_ids.length} item(s).`;
      } else {
        status.textContent = `RPC error (${resp.status}).`;
      }
    } catch (_) {
      status.textContent = "OmniFetch RPC offline (port 6801).";
    }
  });
});
