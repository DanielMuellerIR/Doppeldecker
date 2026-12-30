import { glyph } from "./glyphs.js";
import { t } from "./i18n.js";
import { currentTauriWindow, invoke } from "./tauri-api.js";

// macOS stellt Menü und Fensterknöpfe selbst bereit. Die übrigen Werkzeuge
// und die freie Ziehfläche sind auf allen Plattformen dieselben.
export function wireWindowControls(showError) {
  const group = document.createElement("div");
  group.className = "window-controls";
  group.setAttribute("role", "group");
  group.setAttribute("aria-label", t("header.controls"));
  document.querySelector(".window-head").append(group);

  function setIcon(button, icon, label) {
    button.replaceChildren(glyph(icon));
    button.setAttribute("aria-label", label);
    button.title = label;
  }

  function control(icon, label, action) {
    const button = document.createElement("button");
    button.type = "button";
    setIcon(button, icon, label);
    // Beim Öffnen des nativen Menüs die Auswahl im Eingabefeld erhalten.
    button.addEventListener("mousedown", event => event.preventDefault());
    button.addEventListener("click", async () => {
      try {
        await action();
      } catch (error) {
        showError(t("header.controls"), error);
      }
    });
    group.append(button);
    return button;
  }

  const menu = control("appMenu", t("header.menu"), async () => {
    if (menu.getAttribute("aria-expanded") === "true") return;
    const rect = menu.getBoundingClientRect();
    menu.setAttribute("aria-expanded", "true");
    try {
      await invoke("show_app_menu", { x: rect.left, y: rect.bottom + 3 });
    } finally {
      menu.setAttribute("aria-expanded", "false");
    }
  });
  menu.id = "btn-app-menu";
  menu.title += " (F10)";
  menu.setAttribute("aria-haspopup", "menu");
  menu.setAttribute("aria-expanded", "false");
  menu.setAttribute("aria-keyshortcuts", "F10");

  const minimize = control("minus", t("header.minimize"), () => currentTauriWindow().minimize());
  const maximize = control("maximize", t("header.maximize"), () => currentTauriWindow().toggleMaximize());
  const close = control("close", t("header.close"), () => currentTauriWindow().close());
  close.className = "window-close";

  if (document.documentElement.dataset.platform === "macos") return;
  // GTK registriert die Kürzel eines Popups erst beim ersten Öffnen.
  // Deshalb gehören die Fensterkürzel wie die Dateibefehle zum Webview.
  document.addEventListener("keydown", event => {
    if (event.shiftKey || event.altKey || event.metaKey || event.isComposing || event.defaultPrevented) return;
    let action;
    if (!event.ctrlKey && event.key === "F10") action = () => menu.click();
    if (event.ctrlKey && event.code === "KeyM") action = () => minimize.click();
    if (event.ctrlKey && event.code === "KeyW") action = () => close.click();
    if (event.ctrlKey && event.code === "KeyQ") {
      action = () => invoke("request_app_exit").catch(error => showError(t("header.controls"), error));
    }
    if (!action || document.querySelector("#modal:not([hidden]), dialog[open]")) return;
    event.preventDefault();
    event.stopPropagation();
    if (!event.repeat) action();
  }, true);

  const current = currentTauriWindow();
  if (!current) return;
  // Auch Doppelklick auf den Fensterkopf und Systemkürzel ändern die Größe.
  async function updateMaximize() {
    try {
      if (await current.isMaximized()) setIcon(maximize, "restore", t("header.restore"));
      else setIcon(maximize, "maximize", t("header.maximize"));
    } catch (error) {
      showError(t("header.controls"), error);
    }
  }
  window.addEventListener("resize", updateMaximize);
  void updateMaximize();
}
