import { readStoredValue, writeStoredValue } from "./ui-utils.js";

const STORAGE_KEY = "doppeldecker-connection-order";
const LIMIT = 5;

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
  let dragKey = null;

  function groups() {
    const pinned = [], normal = [];
    for (const key of new Set([...state.order, ...available.keys()])) {
      if (available.has(key)) (state.pinned.has(key) ? pinned : normal).push(key);
    }
    return { pinned, normal };
  }

  function view(entries, connected) {
    if (dragKey) clearDrag();
    available = new Map(entries.map(entry => [entry.key, entry]));
    const { pinned, normal } = groups();
    const visible = normal.filter((key, index) => index < LIMIT || connected(key));
    const hidden = normal.length - visible.length;
    return {
      rows: [...pinned, ...(expanded ? normal : visible)].map(key => available.get(key)),
      pinned: state.pinned,
      toggle: hidden ? `<li><button type="button" class="connections-more" aria-expanded="${expanded}">${expanded ? "Weniger anzeigen" : `${hidden} weitere anzeigen`}</button></li>` : "",
    };
  }

  function refresh() {
    if (!temporary) state = readOrder();
  }

  function commit(key) {
    temporary = !writeStoredValue(STORAGE_KEY, JSON.stringify({
      order: [...state.order], pinned: [...state.pinned],
    }));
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
      label: pinned ? "Loslösen" : "Oben anheften",
      action() {
        refresh();
        if (!available.has(key)) return;
        if (pinned) state.pinned.delete(key);
        else state.pinned.add(key);
        commit(key);
      },
    }];
    if (index > 0) items.push({ label: "Nach oben", action: () => move(key, group[index - 1], false) });
    if (index + 1 < group.length) items.push({ label: "Nach unten", action: () => move(key, group[index + 1], true) });
    return items;
  }

  function clearDrag() {
    list.querySelectorAll(".dragging, .drop-before, .drop-after").forEach(row =>
      row.classList.remove("dragging", "drop-before", "drop-after"));
    dragKey = null;
  }

  function wire(openMenu) {
    window.addEventListener("storage", event => {
      if (event.key !== STORAGE_KEY && event.key !== null) return;
      refresh();
      redraw();
    });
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
    list.addEventListener("dragstart", event => {
      const row = event.target.closest(".connection-item");
      if (!row) return;
      dragKey = keyOf(row);
      event.dataTransfer.setData("application/x-doppeldecker-connection", "move");
      event.dataTransfer.effectAllowed = "move";
      row.classList.add("dragging");
    });
    list.addEventListener("dragend", clearDrag);
    for (const type of ["dragover", "drop"]) {
      list.addEventListener(type, event => {
        if (!dragKey) return;
        const row = event.target.closest(".connection-item");
        const target = keyOf(row);
        const source = dragKey;
        list.querySelectorAll(".drop-before, .drop-after").forEach(item => item.classList.remove("drop-before", "drop-after"));
        if (type === "drop") clearDrag();
        if (!target || target === source || state.pinned.has(target) !== state.pinned.has(source)) return;
        event.preventDefault();
        const rect = row.getBoundingClientRect();
        const after = event.clientY > rect.top + rect.height / 2;
        if (type === "dragover") row.classList.add(after ? "drop-after" : "drop-before");
        else move(source, target, after);
      });
    }
  }

  return { view, actions, wire };
}
