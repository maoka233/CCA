// Apply the persisted palette before React mounts to avoid a dark flash on light startup.
(() => {
  let setting = "dark";
  try { setting = localStorage.getItem("cca:theme") || "dark"; } catch {}
  const theme = setting === "light" ? "light" : setting === "system" && !matchMedia("(prefers-color-scheme: dark)").matches ? "light" : "dark";
  document.documentElement.dataset.theme = theme;
  document.documentElement.style.colorScheme = theme;
})();
