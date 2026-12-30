import { glyph } from "./glyphs.js";
import { openMenu } from "./context-menu.js";
import { t } from "./i18n.js";

const STORAGE = "doppeldecker-toolbar-v1";
const fixedButtons = ["sync", "queue", "inspector"];
const defaults = ["sidebar", "copy_over", "move_over", "sync", "queue", "inspector", "commands"];
const tools = new Map([
  ["sidebar", [() => t("work.sidebar"), "sidebar"]],
  ["copy_over", [() => t("ws.actions.copy"), "copyOver"]],
  ["move_over", [() => t("ws.actions.move"), "moveOver"]],
  ["commands", [() => t("work.commands"), "commands"]],
  ["link_folders", [() => t("work.link"), "linked"]],
  ["compare_folders", [() => t("work.compare"), "compare"]],
  ["sync", [() => t("toolbar.tool.sync"), "sync"]],
  ["queue", [() => t("toolbar.tool.queue"), "queue"]],
  ["inspector", [() => t("toolbar.tool.inspector"), "info"]],
  ["refresh", [() => t("toolbar.tool.refresh"), "refresh"]],
  ["new_folder", [() => t("toolbar.tool.newFolder"), "newFolder"]],
  ["swap_panes", [() => t("toolbar.tool.swapPanes"), "swap"]],
  ["quick_filter", [() => t("toolbar.tool.quickFilter"), "filter"]],
  ["file_preview", [() => t("toolbar.tool.filePreview"), "preview"]],
  ["view_options", [() => t("toolbar.tool.viewOptions"), "view"]],
  ["information", [() => t("toolbar.tool.information"), "document"]],
]);

function readLayout() {
  try {
    const saved = JSON.parse(localStorage.getItem(STORAGE));
    if (Array.isArray(saved?.order) && saved.order.includes("queue")
        && saved.order.length <= tools.size && saved.order.every(id => tools.has(id))
        && new Set(saved.order).size === saved.order.length) {
      return { order: saved.order, iconsOnly: saved.iconsOnly === true };
    }
  } catch {}
  return { order: [...defaults], iconsOnly: false };
}

let layout = readLayout();
let applyLayout;
function saveLayout() {
  try { localStorage.setItem(STORAGE, JSON.stringify(layout)); } catch {}
  applyLayout();
}

export function wireToolbar(onMenu, customize) {
  const head = document.querySelector(".window-head");
  const settings = head.querySelector("#btn-settings");
  const buttons = new Map([
    ["sync", head.querySelector("#btn-sync-mode")],
    ["queue", head.querySelector("#btn-queue")],
    ["inspector", head.querySelector("#btn-inspector")],
  ]);
  for (const [id, [getLabel, symbol]] of tools) {
    const label = getLabel();
    let button = buttons.get(id);
    if (!button) {
      button = document.createElement("button");
      button.type = "button";
      button.title = label;
      button.className = "pane-tool";
      button.append(glyph(symbol), label);
      button.addEventListener("click", () => onMenu(id));
      buttons.set(id, button);
    }
    button.dataset.tool = id;
    if (!button.hasAttribute("aria-label")) button.setAttribute("aria-label", label);
    const text = [...button.childNodes].find(child => child.nodeType === Node.TEXT_NODE && child.textContent.trim());
    const caption = document.createElement("span");
    caption.className = "tool-caption";
    caption.textContent = label;
    text.replaceWith(caption);
    if (id === "copy_over" || id === "move_over") {
      const shortcut = document.createElement("kbd");
      shortcut.textContent = id === "copy_over" ? "F5" : "F6";
      button.append(shortcut);
    }
  }

  function fit() {
    // Die Titelzeile bleibt auch mit allen Werkzeugen bei 760 px ziehbar.
    head.classList.remove("hide-title");
    head.classList.toggle("icons-only", layout.iconsOnly);
    if (!layout.iconsOnly && head.scrollWidth > head.clientWidth) head.classList.add("icons-only");
    if (head.scrollWidth > head.clientWidth) head.classList.add("hide-title");
  }
  applyLayout = () => {
    for (const [id, button] of buttons) {
      if (layout.order.includes(id)) continue;
      // Sync und Inspektor bleiben für Menü, Tastatur und Zustandsanzeige im DOM.
      if (fixedButtons.includes(id)) button.hidden = true;
      else button.remove();
    }
    for (const id of layout.order) {
      const button = buttons.get(id);
      button.hidden = false;
      head.insertBefore(button, settings);
    }
    for (const id of fixedButtons) {
      if (!layout.order.includes(id)) head.insertBefore(buttons.get(id), settings);
    }
    fit();
    head.dispatchEvent(new Event("toolbar-layout"));
  };
  applyLayout();
  // fit() schaltet selbst zwischen Text und Symbolen um. Während einer
  // ResizeObserver-Zustellung würde das die beobachtete Titelbreite ändern.
  let pendingFit = 0;
  const observer = new ResizeObserver(() => {
    pendingFit ||= requestAnimationFrame(() => { pendingFit = 0; fit(); });
  });
  window.addEventListener("resize", fit);
  observer.observe(head);
  observer.observe(head.querySelector(".window-title"));
  new MutationObserver(fit).observe(document.querySelector("#queue-count"), { childList: true });
  new MutationObserver(fit).observe(document.querySelector("#app"), { attributes: true, attributeFilter: ["class"] });
  window.addEventListener("storage", event => {
    if (event.key !== STORAGE && event.key !== null) return;
    layout = readLayout();
    applyLayout();
    const editor = document.querySelector("#toolbar-editor");
    if (editor) renderToolbarEditor(editor);
  });
  head.addEventListener("contextmenu", event => {
    event.preventDefault();
    event.stopPropagation();
    openMenu({
      x: event.clientX,
      y: event.clientY,
      ariaLabel: t("toolbar.menu.aria"),
      items: [{ label: t("toolbar.menu.customize"), action: customize }],
    });
  });
}

// Die sichtbaren Werkzeuge lassen sich per Zeiger, per Knopf oder mit
// Alt+Pfeil umordnen. Die Queue bleibt auch bei laufenden Aufträgen erreichbar.
export function renderToolbarEditor(editor) {
  editor.replaceChildren();
  const options = document.createElement("div");
  options.className = "toolbar-options";
  const iconsOnlyLabel = document.createElement("label");
  const iconsOnly = document.createElement("input");
  iconsOnly.type = "checkbox";
  iconsOnly.checked = layout.iconsOnly;
  iconsOnly.onchange = () => { layout.iconsOnly = iconsOnly.checked; saveLayout(); };
  iconsOnlyLabel.append(iconsOnly, " ", t("toolbar.editor.iconsOnly"));
  const reset = document.createElement("button");
  reset.className = "btn ghost small";
  reset.type = "button";
  reset.textContent = t("toolbar.editor.reset");
  reset.onclick = () => {
    layout = { order: [...defaults], iconsOnly: false };
    commit("sync");
  };
  options.append(iconsOnlyLabel, reset);
  const order = document.createElement("div");
  order.className = "toolbar-order";
  const available = document.createElement("div");
  available.className = "toolbar-available";
  const hint = document.createElement("small");
  hint.textContent = t("toolbar.editor.hint");
  editor.append(options, order, available, hint);
  function commit(id) {
    saveLayout();
    renderToolbarEditor(editor);
    editor.querySelector(`[data-item="${id}"] button:not(:disabled)`)?.focus();
  }
  let dragging = false;
  function control(symbol, name, action) {
    const button = document.createElement("button");
    button.type = "button";
    button.title = name;
    button.setAttribute("aria-label", name);
    button.append(glyph(symbol));
    button.onclick = action;
    return button;
  }
  for (const [index, id] of layout.order.entries()) {
    const [getLabel, symbol] = tools.get(id);
    const label = getLabel();
    const row = document.createElement("div");
    row.dataset.item = id;
    const move = to => {
      if (to < 0 || to >= layout.order.length || to === index) return;
      layout.order.splice(index, 1);
      layout.order.splice(to, 0, id);
      commit(id);
    };
    const up = control("up", t("toolbar.editor.moveUp", { label }), () => move(index - 1));
    const down = control("down", t("toolbar.editor.moveDown", { label }), () => move(index + 1));
    up.disabled = index === 0;
    down.disabled = index === layout.order.length - 1;
    row.append(glyph(symbol), label, up, down);
    if (id !== "queue") row.append(control("minus", t("toolbar.editor.remove", { label }), () => {
      layout.order.splice(index, 1);
      commit(id);
    }));
    row.onkeydown = event => {
      if (!event.altKey || !["ArrowUp", "ArrowDown"].includes(event.key)) return;
      event.preventDefault();
      move(index + (event.key === "ArrowUp" ? -1 : 1));
    };
    row.onpointerdown = event => {
      if (dragging || !event.isPrimary || event.button !== 0 || event.target.closest("button")) return;
      event.preventDefault();
      try { row.setPointerCapture(event.pointerId); } catch { return; }
      dragging = true;
      let destination = index;
      function cancel() {
        dragging = false;
        order.querySelector(".drop-before, .drop-after")?.classList.remove("drop-before", "drop-after");
        row.onpointermove = row.onpointerup = row.onpointercancel = row.onlostpointercapture = null;
        window.removeEventListener("keydown", escape, true);
        if (row.hasPointerCapture(event.pointerId)) row.releasePointerCapture(event.pointerId);
      }
      function escape(key) {
        if (key.key !== "Escape") return;
        key.preventDefault();
        key.stopPropagation();
        cancel();
      }
      window.addEventListener("keydown", escape, true);
      row.onpointercancel = row.onlostpointercapture = pointer => { if (pointer.pointerId === event.pointerId) cancel(); };
      row.onpointermove = pointer => {
        if (pointer.pointerId !== event.pointerId) return;
        const target = document.elementFromPoint(pointer.clientX, pointer.clientY)?.closest("[data-item]");
        order.querySelector(".drop-before, .drop-after")?.classList.remove("drop-before", "drop-after");
        destination = target && order.contains(target) ? layout.order.indexOf(target.dataset.item) : index;
        if (destination !== index) target.classList.add(destination < index ? "drop-before" : "drop-after");
      };
      row.onpointerup = pointer => {
        if (pointer.pointerId !== event.pointerId) return;
        cancel();
        move(destination);
      };
    };
    order.append(row);
  }
  for (const [id, [getLabel, symbol]] of tools) {
    if (layout.order.includes(id)) continue;
    const label = getLabel();
    const button = control(symbol, t("toolbar.editor.add", { label }), () => { layout.order.push(id); commit(id); });
    button.append(label, glyph("plus"));
    const item = document.createElement("span");
    item.dataset.item = id;
    item.append(button);
    available.append(item);
  }
}
