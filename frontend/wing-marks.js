// Die kompakten Titelzeichen verwenden feste, von der Farbwelt eingefärbte
// Vektorpfade. Das separat gewählte App- und Dock-Symbol bleibt unverändert.
import { t } from "./i18n.js";
import { readStoredValue, writeStoredValue } from "./ui-utils.js";
const storage = "doppeldecker-wing-mark";
const designs = {
  front: [
    "M2 7h28l-2 3H4ZM4 17h24l-3 3H7ZM7 9h2l2 9H9Zm16 0h2l-2 9h-2ZM12 19h2v5h-2Zm6 0h2v5h-2ZM10 23h4v3h-4Zm8 0h4v3h-4Z",
    "M16 9a6 6 0 1 1 0 12 6 6 0 1 1 0-12Z",
    "M12.5 18.5l7-7M15 14l2 2",
  ],
  bank: [
    "M1 9 23 2l4 2L5 12ZM6 20l22-7 3 2-22 8Zm0-9 2-1 5 10-2 1Zm14-5 2-1 5 10-2 1ZM3 14l4 1 5 2-2 3-7-2Z",
    "M12 9c2-2 4-2 6 0l6 8a5 5 0 0 1-7 6l-6-10Z",
    "m16 23 9-7",
  ],
  side: [
    "M1 8h3l4 5h6l-3-7h13l-2 3h-7l3 5h3l2-5h2l-2 6H8L2 13ZM9 18h15l-2 3H12Zm6 2h2l1 3h-2ZM16 23a2 2 0 1 0 4 0 2 2 0 1 0-4 0ZM27 7h2v15h-2Z",
    "M2 12h20c5 0 6 2 6 4s-2 3-5 3H12L2 15Z",
    "M21 13v5",
  ],
  above: [
    "M14 4q2-6 4 0l1 6 12 7v3l-12-4-1 9 4 3v2l-6-1-6 1v-2l4-3-1-9-12 4v-3l12-7Z",
    "M4 20l9-2v3L4 23ZM19 18l9 2v3l-9-2Z",
    "M16 7v5",
  ],
};
function mark(id) {
  const paths = designs[id];
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("viewBox", "0 0 32 32");
  svg.setAttribute("aria-hidden", "true");
  svg.setAttribute("class", "wing-mark");
  paths.forEach((value,i) => {
    const path = document.createElementNS(svg.namespaceURI, "path");
    path.setAttribute("d", value);
    path.setAttribute("class", ["wing-body","wing-nose","wing-propeller"][i]);
    svg.append(path);
  });
  return svg;
}

function read() {
  const value = readStoredValue(storage);
  return value === "none" || Object.hasOwn(designs, value) ? value : "front";
}
function apply() {
  const title = document.querySelector(".window-title");
  title.querySelector(".wing-mark")?.remove();
  if (read() !== "none") title.prepend(mark(read()));
}
export function initWingMark() {
  apply();
  window.addEventListener("storage", event => {
    if (event.key === storage || event.key === null) {
      apply();
      const input = document.querySelector('#wing-choices input[value="' + read() + '"]');
      if (input) input.checked = true;
    }
  });
}

export function renderWingChoices(parent) {
  const labels = { front: t("work.front"), bank: t("work.bank"), side: t("work.side"), above: t("work.above"), none: t("work.none") };
  for (const [id,label] of Object.entries(labels)) {
    const control = document.createElement("label");
    const input = document.createElement("input");
    input.type = "radio";
    input.name = "wing-mark";
    input.value = id;
    input.checked = read() === id;
    input.onchange = () => {
      if (input.checked && writeStoredValue(storage, id)) apply();
    };
    control.append(input);
    if (id !== "none") control.append(mark(id));
    control.append(label);
    parent.append(control);
  }
}
