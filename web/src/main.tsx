import { loadLanguage } from "./i18n";

// After a new version is out, a tab still running the old one can ask for a
// page file the server no longer has. Reload once onto the new version
// instead of showing a broken page; the stamp stops a reload loop if the
// file is missing for another reason.
window.addEventListener("vite:preloadError", (event) => {
  const key = "mimir.reloaded";
  try {
    const last = Number(sessionStorage.getItem(key) ?? 0);
    if (Date.now() - last < 10_000) return;
    sessionStorage.setItem(key, String(Date.now()));
  } catch {
    // Without storage, reloading could loop; let the error page show.
    return;
  }
  event.preventDefault();
  location.reload();
});

// The language's text comes first, then the app, so every piece of text is
// translated from the start.
await loadLanguage();
await import("./app");
