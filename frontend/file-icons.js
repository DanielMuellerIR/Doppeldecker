import { invoke } from "./tauri-api.js";
import { isEntryNameSafe, joinPath } from "./ui-utils.js";

// Sichtbare Typen und lokale Einzelbilder getrennt abarbeiten. Ein langsames
// Foto hält dadurch die Systemsymbole für den Rest der Liste nicht auf.
const visible = new Set();
const types = new Map();
const pictures = new Map();
const generations = new WeakMap();
let generation = 0;
let loadingTypes = false;
let loadingPictures = false;

const observer = new IntersectionObserver(entries => {
  for (const { target, isIntersecting } of entries) {
    if (target.isConnected && isIntersecting) visible.add(target);
    else visible.delete(target);
  }
  loadVisible();
});

// Zeigt ein Bild (Zwischen-Typsymbol oder fertige Miniatur), ohne die
// Beobachtung abzubrechen. Erst finish() beendet die Beobachtung.
function render(node, data) {
  if (!data || node.dataset.renderedSrc === data) return;
  const image = new Image();
  image.alt = "";
  image.draggable = false;
  image.src = data;
  node.dataset.renderedSrc = data;
  node.replaceChildren(image);
}

function finish(node, data) {
  observer.unobserve(node);
  visible.delete(node);
  node.dataset.done = "1";
  render(node, data);
}

function remember(cache, keys, icons) {
  keys.forEach((key, index) => {
    if (cache.size >= 256) cache.delete(cache.keys().next().value);
    const png = icons[index];
    cache.set(key, png ? "data:image/png;base64," + png : "");
  });
}

// Bei fehlender Miniatur das echte Typsymbol verwenden. Solange eine lokale
// Miniatur noch lädt, wird ein bereits bekanntes Typsymbol sofort als
// Zwischenzustand angezeigt, ohne die weitere Beobachtung zu beenden.
function pending(node) {
  if (node.dataset.done === "1") return null;
  const { picture, type } = node.dataset;
  if (picture && !pictures.has(picture)) {
    const typeIcon = types.get(type);
    if (typeIcon) render(node, typeIcon);
    return picture;
  }
  const data = pictures.get(picture);
  if (!data && !types.has(type) && node.dataset.typeFailed !== "1") return type;
  finish(node, data || types.get(type) || "");
  return null;
}

function loadVisible() {
  /** @type {Set<string>} */
  const keys = new Set();
  /** @type {Map<string, string>} */
  const paths = new Map();
  for (const node of visible) {
    const key = pending(node);
    if (!key) continue;
    if (key === node.dataset.picture) {
      if (!loadingPictures && paths.size < 4) paths.set(key, node.dataset.path);
      // Auch ein noch nicht gecachtes Typsymbol darf parallel über die schnelle
      // Typspur geladen werden, damit langsame Fotos keine leeren Zeilen zeigen.
      if (
        node.dataset.type
        && node.dataset.typeFailed !== "1"
        && !types.has(node.dataset.type)
        && !loadingTypes
        && keys.size < 12
      ) {
        keys.add(node.dataset.type);
      }
    } else if (!loadingTypes && keys.size < 12) keys.add(key);
  }
  if (keys.size) void loadTypes([...keys]);
  if (paths.size) void loadPictures(paths);
}

/** @param {string[]} keys */
async function loadTypes(keys) {
  loadingTypes = true;
  try {
    remember(types, keys, await invoke("file_type_icons", { keys }));
  } catch {
    // Nur die aktuell betroffenen Knoten als fehlgeschlagen markieren: so
    // entsteht bei einer noch laufenden Miniatur keine Frame-Schleife, während
    // später neu erzeugte Zeilen denselben Dateityp erneut abfragen dürfen.
    for (const node of visible) {
      if (!keys.includes(node.dataset.type)) continue;
      node.dataset.typeFailed = "1";
      if (!node.dataset.picture || pictures.get(node.dataset.picture) === "") finish(node, "");
    }
  } finally {
    loadingTypes = false;
    requestAnimationFrame(loadVisible);
  }
}

/** @param {Map<string, string>} batch */
async function loadPictures(batch) {
  loadingPictures = true;
  try {
    const icons = await invoke("local_file_icons", { paths: [...batch.values()] });
    remember(pictures, [...batch.keys()], icons);
  } catch {
    for (const node of visible) {
      if (batch.has(node.dataset.picture)) delete node.dataset.picture;
    }
  } finally {
    loadingPictures = false;
    requestAnimationFrame(loadVisible);
  }
}

// Die Informationsansicht übernimmt das Element als HTML. Auch dort und beim
// Recycling virtueller Listen gehört die Beobachtung genau zur DOM-Lebenszeit.
customElements.define("dd-file-icon", class extends HTMLElement {
  connectedCallback() {
    if (this.dataset.type && this.dataset.done !== "1" && pending(this)) {
      observer.observe(this);
    }
  }
  disconnectedCallback() {
    observer.unobserve(this);
    visible.delete(this);
  }
});

export function fileIcon(entry, suffix, fallback, pane) {
  const node = document.createElement("dd-file-icon");
  node.className = "file-icon";
  node.setAttribute("aria-hidden", "true");
  node.dataset.type = entry.is_dir ? ":folder" : /^[a-z0-9+_-]{1,24}$/.test(suffix) ? suffix : ":file";
  if (pane?.provider === "local" && !entry.is_symlink && isEntryNameSafe(entry)) {
    const { platform } = document.documentElement.dataset;
    const mac = platform === "macos";
    const app = mac ? entry.is_dir && /\.app$/i.test(entry.name)
      : entry.is_file && (platform === "windows" ? /^(exe|lnk|msi)$/i.test(suffix) : suffix === "desktop");
    const photo = pane.viewOptions?.iconPreviews && entry.is_file
      && /^(jpe?g|png|heic|heif|avif|webp|gif|tiff?)$/.test(suffix);
    if (mac && app) node.dataset.type = "app";
    if (app || photo) {
      // Ein frisches Listing verwirft auch Bilder, deren Größe und sekundengenaue
      // Änderungszeit gleich geblieben sind. Scrollen nutzt denselben Eintrag.
      if (!generations.has(entry)) generations.set(entry, ++generation);
      node.dataset.path = joinPath(pane.path, entry.name);
      node.dataset.picture = String(generations.get(entry));
    }
  }
  node.append(fallback);
  return node;
}
