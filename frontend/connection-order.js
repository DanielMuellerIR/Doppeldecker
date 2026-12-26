import { t } from "./i18n.js";
import { escapeHtml, readStoredValue, writeStoredValue } from "./ui-utils.js";

const STORAGE_KEY = "doppeldecker-connection-order";
const LIMIT = 5;
const DRAG_THRESHOLD_PX = 5;

function readOrder() {
  try {
    const saved = JSON.parse(readStoredValue(STORAGE_KEY) || "{}");
    const keys = values => new Set(Array.isArray(values) ? values.filter(key => typeof key === "string") : []);
    return { order: keys(saved.order), pinned: keys(saved.pinned) };
  } catch {
    return { order: new Set(), pinned: new Set() };
  }
}

/** Die Seitenleiste merkt sich nur Protokoll und Profil-ID. Beim Laden können
 * einzelne Protokolle noch fehlen. Deren Platz bleibt bis zur Rückkehr erhalten. */
export function createConnectionOrder({ list, redraw }) {
  let state = readOrder();
  let temporary = false;
  let expanded = false;
  let available = new Map();
  let pendingReveal = null;
  let drag = null;
  let cancelledPointer = null;
  let suppressNextClick = false;
  let suppressTimer = null;

  function groups() {
    const pinned = [], normal = [];
    for (const key of new Set([...state.order, ...available.keys()])) {
      if (available.has(key)) (state.pinned.has(key) ? pinned : normal).push(key);
    }
    return { pinned, normal };
  }

  function view(entries, connected) {
    if (drag) clearDrag();
    available = new Map(entries.map(entry => [entry.key, entry]));
    const { pinned, normal } = groups();
    if (pendingReveal !== null) {
      if (normal.indexOf(pendingReveal) >= LIMIT) expanded = true;
      pendingReveal = null;
    }
    const visible = normal.filter((key, index) => index < LIMIT || connected(key));
    const hidden = normal.length - visible.length;
    return {
      rows: [...pinned, ...(expanded ? normal : visible)].map(key => available.get(key)),
      pinned: state.pinned,
      toggle: hidden ? `<li><button type="button" class="connections-more" aria-expanded="${expanded}">${escapeHtml(expanded ? t("tools.connectionOrder.showLess") : t("tools.connectionOrder.showMore", { count: hidden }))}</button></li>` : "",
    };
  }

  function refresh() {
    if (!temporary) state = readOrder();
  }

  function save() {
    temporary = !writeStoredValue(STORAGE_KEY, JSON.stringify({
      order: [...state.order], pinned: [...state.pinned],
    }));
  }

  function reveal(key) {
    if (typeof key === "string" && key) pendingReveal = key;
  }

  function forget(key) {
    if (typeof key !== "string" || !key) return;
    refresh();
    const removedOrder = state.order.delete(key);
    const removedPin = state.pinned.delete(key);
    if (pendingReveal === key) pendingReveal = null;
    if (removedOrder || removedPin) save();
  }

  function commit(key) {
    save();
    const { normal } = groups();
    if (normal.indexOf(key) >= LIMIT) expanded = true;
    redraw();
    const row = [...list.querySelectorAll(".connection-item")].find(item => keyOf(item) === key);
    row?.querySelector(".connection-open").focus();
  }

  function keyOf(row) {
    return row && `${row.dataset.protocol}:${row.dataset.id}`;
  }

  function move(key, target, after) {
    refresh();
    if (!available.has(key) || !available.has(target) || key === target
        || state.pinned.has(key) !== state.pinned.has(target)) return;
    const order = [...new Set([...state.order, ...available.keys()])].filter(item => item !== key);
    order.splice(order.indexOf(target) + Number(after), 0, key);
    state.order = new Set(order);
    commit(key);
  }

  function groupOf(key) {
    const { pinned, normal } = groups();
    return state.pinned.has(key) ? pinned : normal;
  }

  function actions(key) {
    const pinned = state.pinned.has(key);
    const group = groupOf(key);
    const index = group.indexOf(key);
    const items = [{
      label: pinned ? t("tools.connectionOrder.unpin") : t("tools.connectionOrder.pinTop"),
      action() {
        refresh();
        if (!available.has(key)) return;
        if (pinned) state.pinned.delete(key);
        else state.pinned.add(key);
        commit(key);
      },
    }];
    if (index > 0) items.push({ label: t("tools.connectionOrder.moveUp"), action: () => move(key, group[index - 1], false) });
    if (index + 1 < group.length) items.push({ label: t("tools.connectionOrder.moveDown"), action: () => move(key, group[index + 1], true) });
    return items;
  }

  function clearDropMarkers() {
    list.querySelectorAll(".drop-before, .drop-after").forEach(row =>
      row.classList.remove("drop-before", "drop-after"));
  }

  function clearDrag() {
    if (drag?.captured) {
      try { drag.row.releasePointerCapture(drag.pointerId); } catch {}
    }
    list.querySelectorAll(".dragging, .drop-before, .drop-after").forEach(row =>
      row.classList.remove("dragging", "drop-before", "drop-after"));
    drag = null;
  }

  function armClickSuppression() {
    suppressNextClick = true;
    clearTimeout(suppressTimer);
    suppressTimer = setTimeout(() => { suppressNextClick = false; }, 0);
  }

  function dropTargetAt(clientX, clientY, source) {
    const hit = document.elementFromPoint(clientX, clientY);
    const row = hit?.closest(".connection-item");
    if (!row || !list.contains(row)) return null;
    const target = keyOf(row);
    if (!target || target === source || state.pinned.has(target) !== state.pinned.has(source)) return null;
    const rect = row.getBoundingClientRect();
    const after = clientY > rect.top + rect.height / 2;
    return { row, target, after };
  }

  function wire(openMenu) {
    window.addEventListener("storage", event => {
      if (event.key !== STORAGE_KEY && event.key !== null) return;
      refresh();
      redraw();
    });
    window.addEventListener("blur", clearDrag);
    window.addEventListener("keydown", event => {
      if (event.key === "Escape" && drag) {
        if (drag.active) cancelledPointer = drag.pointerId;
        event.preventDefault();
        clearDrag();
      }
    });
    // Capture-Phase: Nach einem Pointer-Drag den unmittelbar folgenden Klick vor
    // connections-ui.handleClick abfangen; Tastaturklicks (detail === 0) bleiben frei.
    list.addEventListener("click", event => {
      if (!suppressNextClick || event.detail === 0) return;
      suppressNextClick = false;
      clearTimeout(suppressTimer);
      event.preventDefault();
      event.stopImmediatePropagation();
    }, true);
    list.addEventListener("click", event => {
      if (!event.target.closest(".connections-more")) return;
      const visible = new Set([...list.querySelectorAll(".connection-item")].map(keyOf));
      expanded = !expanded;
      redraw();
      if (expanded && event.detail === 0) {
        const firstNew = [...list.querySelectorAll(".connection-item")].find(row => !visible.has(keyOf(row)));
        firstNew?.querySelector(".connection-open").focus();
      }
    });
    list.addEventListener("keydown", event => {
      const row = event.target.closest(".connection-item");
      if (!row) return;
      if (event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) {
        event.stopPropagation();
        openMenu(event, true);
      } else if (event.altKey && ["ArrowUp", "ArrowDown"].includes(event.key)) {
        event.preventDefault();
        event.stopPropagation();
        const key = keyOf(row);
        const group = groupOf(key);
        const down = event.key === "ArrowDown";
        move(key, group[group.indexOf(key) + (down ? 1 : -1)], down);
      }
    });
    // Pointer-Events statt HTML5-Drag-and-drop: unter macOS fängt wry native
    // DOM-dragover/-drop-Ereignisse ab, sodass HTML-Drag in WKWebView wirkungslos bleibt.
    list.addEventListener("pointerdown", event => {
      if (event.pointerId === cancelledPointer) cancelledPointer = null;
      if (!event.isPrimary || event.button !== 0) return;
      if (event.target.closest("[data-eject], [data-edit], [data-remove], .connections-more")) return;
      const row = event.target.closest(".connection-item");
      if (!row || !list.contains(row)) return;
      clearDrag();
      drag = {
        pointerId: event.pointerId,
        key: keyOf(row),
        row,
        startX: event.clientX,
        startY: event.clientY,
        active: false,
        captured: false,
      };
    });
    window.addEventListener("pointermove", event => {
      if (!drag || event.pointerId !== drag.pointerId) return;
      if (!drag.active) {
        if (Math.hypot(event.clientX - drag.startX, event.clientY - drag.startY) < DRAG_THRESHOLD_PX) return;
        drag.active = true;
        drag.row.classList.add("dragging");
        try {
          drag.row.setPointerCapture(event.pointerId);
          drag.captured = true;
        } catch {}
      }
      event.preventDefault();
      clearDropMarkers();
      const target = dropTargetAt(event.clientX, event.clientY, drag.key);
      if (target) target.row.classList.add(target.after ? "drop-after" : "drop-before");
    });
    window.addEventListener("pointerup", event => {
      // Escape entfernt die Markierung sofort. Der Klick entsteht erst beim Loslassen.
      if (event.pointerId === cancelledPointer) {
        cancelledPointer = null;
        return armClickSuppression();
      }
      if (!drag || event.pointerId !== drag.pointerId) return;
      const wasActive = drag.active;
      const source = drag.key;
      const target = wasActive ? dropTargetAt(event.clientX, event.clientY, source) : null;
      clearDrag();
      if (!wasActive) return;
      armClickSuppression();
      if (target) move(source, target.target, target.after);
    });
    window.addEventListener("pointercancel", event => {
      if (event.pointerId === cancelledPointer) cancelledPointer = null;
      if (drag && event.pointerId === drag.pointerId) clearDrag();
    });
    list.addEventListener("lostpointercapture", event => {
      if (drag && event.pointerId === drag.pointerId) clearDrag();
    });
  }

  return { view, actions, wire, reveal, forget };
}
