import { fileIcon } from "./file-icons.js";

// Kleine Kontursymbole mit identischer Strichstärke auf allen Plattformen.
// Nur feste Pfaddaten, Dateinamen gelangen nie in SVG-Markup.
const paths = {
  appMenu: "M3 5h18M3 12h18M3 19h18",
  maximize: "M5 5h14v14H5z",
  restore: "M4 8h12v12H4zM8 8V4h12v12h-4",
  close: "M5 5l14 14M19 5 5 19",
  sidebar: "M3 4h18v16H3zM9 4v16",
  commands: "M5 8l4 4-4 4m7 0h6M2 4h20v16H2z",
  copyOver: "M9 7h12l-4-4m4 4-4 4M3 13h8v8H3zM6 13v-3h5",
  moveOver: "M3 8h7v8H3zM12 12h10l-4-4m4 4-4 4",
  linked: "M9 15l6-6m-2-2 2-2a4 4 0 0 1 6 6l-3 3a4 4 0 0 1-6 0m-1 3-2 2a4 4 0 0 1-6-6l3-3a4 4 0 0 1 6 0",
  compare: "M10 4H3v16h7V4Zm4 0h7v16h-7zM5 9h3m8 6h3",
  back: "m15 5-7 7 7 7",
  forward: "m9 5 7 7-7 7",
  up: "M12 20V4m-7 7 7-7 7 7",
  plus: "M12 4v16M4 12h16",
  minus: "M4 12h16",
  down: "M12 4v16m-7-7 7 7 7-7",
  newFolder: "M2 6a2 2 0 0 1 2-2h5l2 2h9a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2ZM12 10v6m-3-3h6",
  refresh: "M20 5v6h-6m6 0a8 8 0 1 0-1.6 6",
  swap: "M3 7h17l-4-4M3 17h17M7 13l-4 4 4 4",
  preview: "M2 12s4-7 10-7 10 7 10 7-4 7-10 7S2 12 2 12Zm13 0a3 3 0 1 1-6 0 3 3 0 1 1 6 0",
  filter: "M2 5h20M6 12h12m-9 7h6",
  search: "M17 10a7 7 0 1 1-14 0 7 7 0 1 1 14 0Zm-2 5 6 6",
  view: "M3 6h3m4 0h11M3 12h11m4 0h3M3 18h5m4 0h9M6 4v4h4V4zM14 10v4h4v-4zM8 16v4h4v-4z",
  sync: "M20 9a8.5 8.5 0 0 0-15-2L3 10m0-6v6h6m-5 5a8.5 8.5 0 0 0 15 2l2-3m0 6v-6h-6",
  queue: "M3 8h17l-5-5M21 16H4l5 5",
  settings: "M9 3l1-2h4l1 2 2 1 3-.1 2 4-2 2v4l2 2-2 4-3-.1-2 1-1 2h-4l-1-2-2-1-3 .1-2-4 2-2v-4L2 8l2-4 3 .1ZM16 12a4 4 0 1 1-8 0 4 4 0 1 1 8 0",
  folder: "M2 6a2 2 0 0 1 2-2h5l2 2h9a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2Z",
  server: "M3 4h18v6H3zM3 14h18v6H3zM6 7h1m-1 10h1",
  info: "M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0ZM12 11v6m0-10v.6",
  text: "M5 2h9l5 5v15H5zM14 2v6h5M8 11h8m-4 0v7m-2 0h4",
  document: "M5 2h9l5 5v15H5zM14 2v6h5M8 12h8M8 16h6",
  image: "M3 4h18v16H3zM3 16l5-5 4 4 3-3 6 5M15 8a1 1 0 1 0 2 0 1 1 0 1 0-2 0",
  pdf: "M5 2h9l5 5v15H5zM14 2v6h5M8 17l4-7 1 5 3 2-6-2",
  code: "M8 7l-5 5 5 5m8-10 5 5-5 5M14 4l-4 16",
  archive: "M4 5h16v15H4zM3 2h18v4H3zM11 9h2m-2 3h2m-2 3h2",
  table: "M3 4h18v16H3zM3 9h18M3 14h18M10 9v11",
  sound: "M3 9h4l5-4v14l-5-4H3zM16 8a6 6 0 0 1 0 8m3-11a10 10 0 0 1 0 14",
  muted: "M3 9h4l5-4v14l-5-4H3zM16 9l6 6m0-6-6 6",
  fullscreen: "M3 9V4h6m6 0h6v5m0 6v5h-6m-6 0H3v-5",
  play: "M6 4l13 8-13 8z",
  pause: "M8 5v14M16 5v14",
  media: "M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0ZM10 8l6 4-6 4z",
};

export function glyph(name) {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  svg.setAttribute("class", "glyph");
  svg.setAttribute("aria-hidden", "true");
  svg.setAttribute("viewBox", "0 0 24 24");
  const path = document.createElementNS(ns, "path");
  path.setAttribute("d", paths[name]);
  svg.append(path);
  return svg;
}

// Rein optische Zuordnung. Öffnen und Vorschau prüfen weiterhin den echten Inhalt.
const extensions = new Map();
for (const [type, suffixes] of Object.entries({
  image: "jpg jpeg png gif bmp heic tiff tif svg webp avif",
  pdf: "pdf",
  text: "doc docx odt rtf pages txt md",
  code: "c cpp h js mjs ts rs py sh php css html xml json yaml toml swift",
  archive: "zip tar gz xz bz2 rar 7z zst tgz",
  table: "xls xlsx ods csv numbers",
  media: "mp3 wav flac m4a m4b ogg mov mp4 mkv webm",
})) {
  for (const suffix of suffixes.split(" ")) extensions.set(suffix, type);
}

export function fileGlyph(entry, pane = null) {
  if (entry.is_dir) {
    const folder = document.createElement("span");
    folder.className = "folder";
    return fileIcon(entry, "", folder, pane);
  }
  const suffix = (entry.extension || /.+\.([^.]+)$/.exec(entry.name)?.[1] || "").toLowerCase();
  const kind = extensions.get(suffix) || "document";
  const svg = glyph(kind);
  svg.classList.add("file", kind);
  return fileIcon(entry, suffix, svg, pane);
}
