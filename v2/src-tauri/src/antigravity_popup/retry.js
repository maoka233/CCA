(() => {
  const marker = "__ccaAntigravityRetryV21";
  if (window[marker]) { window[marker].lastHeartbeat = Date.now(); return "already-installed"; }
  // V20 did not expose timer handles. Do not stack another worker on top of it.
  if (window.__aiToolManagerAntigravityDomRetryClickerV20 || window.__aiToolManagerAntigravityTrafficRetryShieldV18) return "legacy-reload-required";
  let stopped = false, observer = null, interval = null, scheduled = null, startup = null;
  const stats = { installedAt: Date.now(), lastHeartbeat: Date.now(), autoClicks: 0, lastClickAt: 0, stopped: false };
  const visible = element => Boolean(element && (element.offsetParent || element.getClientRects().length));
  const text = element => String(element?.innerText || element?.textContent || "").replace(/\s+/g, " ").trim();
  function scan() {
    if (!stopped && Date.now() - stats.lastHeartbeat > 5000) { stats.stop(); return; }
    if (stopped || Date.now() - stats.lastClickAt < 800) return;
    const target = Array.from(document.querySelectorAll("button,[role='button']")).find(element => {
      const tag = String(element.tagName || "").toLowerCase();
      if (element.disabled || element.isContentEditable || tag === "input" || tag === "textarea") return false;
      return ["Retry", "Try again"].includes(text(element)) && visible(element);
    });
    if (!target) return;
    stats.lastClickAt = Date.now();
    try { target.click(); stats.autoClicks += 1; } catch { /* a removed DOM button is harmless */ }
  }
  function schedule() {
    if (stopped || scheduled !== null) return;
    scheduled = setTimeout(() => { scheduled = null; scan(); }, 60);
  }
  function start() {
    if (!stopped && Date.now() - stats.lastHeartbeat > 5000) { stats.stop(); return; }
    if (stopped) return;
    if (!document.body) { startup = setTimeout(start, 500); return; }
    observer = new MutationObserver(schedule);
    observer.observe(document.body, { childList: true, subtree: true, characterData: true });
    interval = setInterval(scan, 500); schedule();
  }
  stats.stop = () => {
    stopped = true; stats.stopped = true;
    if (observer) observer.disconnect();
    for (const timer of [scheduled, startup]) if (timer !== null) clearTimeout(timer);
    if (interval !== null) clearInterval(interval);
    if (window[marker] === stats) delete window[marker];
    return "stopped";
  };
  window[marker] = stats; start(); return "installed";
})()
