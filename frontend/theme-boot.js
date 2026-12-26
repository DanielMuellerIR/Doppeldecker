// Theme und Plattform vor dem ersten Paint setzen. So gibt es beim Start weder
// einen hellen Blitz im Dark Mode noch einen sichtbaren Layout-Wechsel.
// Eigene Datei statt Inline-Script, damit die strikte Content-Security-Policy
// (script-src 'self', kein 'unsafe-inline') greifen kann; synchron im <head>
// geladen bleibt die Reihenfolge identisch zum früheren Inline-Block.
(() => {
  const root = document.documentElement;
  const platform = /Mac/i.test(navigator.platform) ? "macos"
    : /Win/i.test(navigator.platform) ? "windows" : "linux";
  let theme = "auto";
  let palette = "graphite";
  try {
    palette = localStorage.getItem("doppeldecker-palette") || palette;
    theme = localStorage.getItem("doppeldecker-theme") || "auto";
  } catch (_) {
    // localStorage kann in besonders restriktiven WebViews gesperrt sein.
  }
  if (!["auto", "light", "dark"].includes(theme)) theme = "auto";
  const dark = theme === "dark" ||
    (theme === "auto" && window.matchMedia("(prefers-color-scheme: dark)").matches);
  root.dataset.platform = platform;
  root.dataset.palette = ["atlantic", "copper", "petrol"].includes(palette) ? palette : "graphite";
  root.dataset.theme = theme;
  root.dataset.resolvedTheme = dark ? "dark" : "light";
})();
