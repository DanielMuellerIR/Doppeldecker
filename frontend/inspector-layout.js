import { $, readStoredValue, writeStoredValue } from "./ui-utils.js";

const STORAGE = "doppeldecker-inspector";
const POSITIONS = ["auto", "right", "left", "bottom"];
const SIZES = {
  side: { min: 220, max: 540, initial: 300, property: "--inspector-width" },
  bottom: { min: 130, max: 420, initial: 230, property: "--inspector-height" },
};

export function initInspectorLayout(panel, { resize, preferencesChanged }) {
  const grip = $("#inspector-grip");
  const options = $("#inspector-options");
  const position = $("#inspector-position");
  const automatic = $("#inspector-auto");
  const narrow = matchMedia("(max-width: 1100px)");
  const dimensions = {};
  function key(field) { return STORAGE + "-" + field; }
  function dock() {
    return position.value === "auto" ? (narrow.matches ? "bottom" : "right") : position.value;
  }
  function axis() { return dock() === "bottom" ? "bottom" : "side"; }

  function applySize(dimension, size, persist) {
    const { min, max, property } = SIZES[dimension];
    const value = Math.min(max, Math.max(min, Math.round(size)));
    dimensions[dimension] = value;
    panel.style.setProperty(property, value + "px");
    if (persist) writeStoredValue(key(dimension), String(value));
    if (axis() === dimension) {
      grip.setAttribute("aria-valuemin", String(min));
      grip.setAttribute("aria-valuemax", String(max));
      grip.setAttribute("aria-valuenow", String(value));
    }
  }

  function applyPosition(notify) {
    panel.dataset.dock = dock();
    grip.setAttribute("aria-orientation", dock() === "bottom" ? "horizontal" : "vertical");
    applySize(axis(), dimensions[axis()], false);
    if (notify) resize();
  }

  const savedPosition = readStoredValue(key("position"));
  position.value = POSITIONS.includes(savedPosition) ? savedPosition : "auto";
  automatic.checked = readStoredValue(key("auto")) !== "false";
  for (const [dimension, { initial }] of Object.entries(SIZES)) {
    const saved = readStoredValue(key(dimension));
    applySize(dimension, saved && Number.isFinite(Number(saved)) ? Number(saved) : initial, false);
  }
  applyPosition(false);
  narrow.addEventListener("change", () => { if (position.value === "auto") applyPosition(true); });
  position.addEventListener("change", () => {
    writeStoredValue(key("position"), position.value);
    applyPosition(true);
  });
  automatic.addEventListener("change", () => {
    writeStoredValue(key("auto"), String(automatic.checked));
    preferencesChanged();
  });
  document.addEventListener("pointerdown", event => {
    if (options.open && !options.contains(event.target)) options.open = false;
  });
  options.addEventListener("keydown", event => {
    if (event.key !== "Escape" || !options.open) return;
    event.preventDefault();
    event.stopPropagation();
    options.open = false;
    options.querySelector("summary").focus();
  });

  grip.addEventListener("pointerdown", event => {
    if (event.button !== 0 || grip.hasPointerCapture(event.pointerId)) return;
    event.preventDefault();
    const placement = dock();
    const dimension = axis();
    const horizontal = dimension === "side";
    const start = horizontal ? event.clientX : event.clientY;
    const startSize = horizontal ? panel.offsetWidth : panel.offsetHeight;
    const sign = placement === "left" ? 1 : -1;
    grip.setPointerCapture(event.pointerId);
    grip.classList.add("dragging");
    function move(change) {
      if (change.pointerId !== event.pointerId) return;
      const coordinate = horizontal ? change.clientX : change.clientY;
      applySize(dimension, startSize + sign * (coordinate - start), false);
    }
    function finish(change) {
      if (change.pointerId !== event.pointerId) return;
      grip.removeEventListener("pointermove", move);
      grip.removeEventListener("lostpointercapture", finish);
      grip.classList.remove("dragging");
      applySize(dimension, dimensions[dimension], true);
      resize();
    }
    grip.addEventListener("pointermove", move);
    grip.addEventListener("lostpointercapture", finish);
  });
  grip.addEventListener("dblclick", () => {
    applySize(axis(), SIZES[axis()].initial, true);
    resize();
  });
  grip.addEventListener("keydown", event => {
    const dimension = axis();
    const keys = dimension === "side" ? ["ArrowLeft", "ArrowRight"] : ["ArrowUp", "ArrowDown"];
    const direction = keys.indexOf(event.key);
    if (direction === -1 && event.key !== "Home") return;
    event.preventDefault();
    event.stopPropagation();
    const sign = dock() === "left" ? 1 : -1;
    const delta = sign * (direction === 0 ? -1 : 1) * (event.shiftKey ? 40 : 10);
    const size = event.key === "Home" ? SIZES[dimension].initial : dimensions[dimension] + delta;
    applySize(dimension, size, true);
    resize();
  });
  return { autoPreview: () => automatic.checked, closeOptions: () => { options.open = false; } };
}
