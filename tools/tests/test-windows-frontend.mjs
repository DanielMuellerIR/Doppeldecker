import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { runInNewContext } from "node:vm";

class Element extends EventTarget {
  children = [];
  dataset = {};
  style = {};
  className = "";
  classList = new Set();
  isConnected = true;

  constructor() {
    super();
    this.classList.remove = this.classList.delete;
  }
  get childNodes() { return this.children; }
  get outerHTML() { return ""; }
  setAttribute() {}
  focus() {}
  contains(child) { return this.children.includes(child); }
  append(...children) { this.children.push(...children); }
  appendChild(child) { this.append(child); }
  replaceChildren(...children) { this.children = children; }
  querySelector() { return null; }
  querySelectorAll(selector) { return this.children.filter(child => "." + child.className === selector); }
  getBoundingClientRect() { return { width: 100, height: 100 }; }
}

const root = new Element();
root.dataset.platform = "windows";
const modal = { hidden: true };
const commands = [];
const eventHandlers = new Map();
const stored = new Map();
const media = { matches: false, addEventListener: (name, fn) => { media[name] = fn; } };
const navigatorFixture = { platform: "Win32", userAgent: "Windows NT 10.0" };
Object.defineProperty(globalThis, "navigator", { configurable: true, value: navigatorFixture });
Object.assign(globalThis, {
  HTMLElement: Element,
  HTMLDetailsElement: Element,
  HTMLTextAreaElement: Element,
  IntersectionObserver: class {},
  customElements: { define() {} },
  document: {
    documentElement: root,
    getElementById: () => null,
    querySelector: selector => selector === "#modal" ? modal : null,
    createElement: () => new Element(),
    createElementNS: () => new Element(),
    addEventListener() {},
  },
  window: {
    matchMedia: () => media,
    innerWidth: 800, innerHeight: 600,
    __TAURI__: {
      core: { invoke: async (name, args) => { commands.push([name, args]); } },
      webview: { getCurrentWebview: () => ({
        listen: async (name, fn) => { eventHandlers.set(name, fn); },
      }) },
    },
  },
  localStorage: {
    getItem: key => stored.get(key) ?? null,
    setItem: (key, value) => stored.set(key, value),
  },
});

const {
  baseName, isWindowsLocalPath, joinPath, parentPath, pathSegments, pathSeparator, pathWithin,
} = await import("../../frontend/ui-utils.js");
const { renderLocation } = await import("../../frontend/pane-location.js");
const { createFileActions } = await import("../../frontend/file-actions.js");
const { wireFileDrops } = await import("../../frontend/file-drops.js");
const { createInputController } = await import("../../frontend/input-controller.js");
const { createContextMenu } = await import("../../frontend/context-menu.js");
const { favoriteIconKind } = await import("../../frontend/favorites-ui.js");
const { initByteUnits } = await import("../../frontend/byte-units.js");
const { supportsAutomaticUpdates, automaticUpdatesEnabled, setAutomaticUpdates } = await import("../../frontend/update-ui.js");
const { fileIcon } = await import("../../frontend/file-icons.js");
const { createFileInformationUi } = await import("../../frontend/file-information.js");
const { operationLabel } = await import("../../frontend/queue-view.js");

const drive = "C:\\";
const unc = "\\\\server\\share";
const docs = "C:\\Users\\example\\Docs";

test("Pfadsyntax und Joins unterscheiden Laufwerke, UNC und POSIX-Provider", () => {
  for (const path of [drive, docs, unc, unc + "\\dir", "C:/Users", "\\\\?\\C:\\Users", "\\"]) {
    assert.equal(isWindowsLocalPath(path), true, path);
    assert.equal(pathSeparator(path), "\\", path);
  }
  for (const path of ["C:", "C:foo", "/daten/foo", "/mnt/back\\slash", "\\\\server"]) {
    assert.equal(isWindowsLocalPath(path), false, path);
    assert.equal(pathSeparator(path), "/", path);
  }
  assert.equal(isWindowsLocalPath(unc, "sftp"), false);
  assert.equal(joinPath(drive, "foo"), "C:\\foo");
  assert.equal(joinPath("C:\\Users", "example"), "C:\\Users\\example");
  assert.equal(joinPath("C:/Users", "example"), "C:\\Users\\example");
  assert.equal(joinPath(unc, "dir"), unc + "\\dir");
  assert.equal(joinPath(unc + "\\", "dir"), unc + "\\dir");
  assert.equal(joinPath("\\\\?\\C:\\", "dir"), "\\\\?\\C:\\dir");
  assert.equal(joinPath("/", "foo"), "/foo");
  assert.equal(joinPath("/daten", "Ordner\\Name", "sftp"), "/daten/Ordner\\Name");
});

test("Elternpfade halten an der Laufwerks- oder Freigabewurzel an", () => {
  for (const [path, parent, name] of [
    [drive, null, drive],
    ["C:\\foo", drive, "foo"],
    [docs + "\\", "C:\\Users\\example", "Docs"],
    [unc + "\\", null, unc],
    [unc + "\\dir", unc, "dir"],
    ["\\\\?\\UNC\\server\\share\\dir", "\\\\?\\UNC\\server\\share", "dir"],
    ["\\\\?\\C:\\foo", "\\\\?\\C:\\", "foo"],
    ["/", null, ""],
    ["/daten", "/", "daten"],
    ["/daten/Name\\mit\\Backslash", "/daten", "Name\\mit\\Backslash"],
    ["C:foo", null, "C:foo"],
    ["\\foo", null, "foo"],
  ]) {
    assert.equal(parentPath(path), parent, path);
    assert.equal(baseName(path), name, path);
  }
  assert.deepEqual(pathSegments("/daten/Name\\mit\\Backslash", "sftp"), [
    { name: "daten", path: "/daten" }, { name: "Name\\mit\\Backslash", path: "/daten/Name\\mit\\Backslash" },
  ]);
});

test("pathWithin vergleicht Windows-Wurzeln ohne Beachtung der Großschreibung", () => {
  for (const [path, boundary, expected] of [
    [drive, "c:/", true],
    ["c:\\Users\\example", drive, true],
    ["D:\\Users", drive, false],
    ["\\Users", "\\", true],
    [unc, "\\", false],
    ["C:\\Users", "\\", false],
    ["C:\\users\\example", "c:\\USERS\\", true],
    ["C:\\UsersElse\\example", "C:\\Users", false],
    ["\\\\?\\C:\\Users\\example", drive, true],
    [unc + "\\dir", "\\\\SERVER\\SHARE\\", true],
    [unc + "2\\dir", unc, false],
    ["\\\\?\\UNC\\SERVER\\SHARE\\dir", unc, true],
    ["/daten/foo", "/", true],
    ["/daten/foo", "/daten/", true],
    ["/Daten/foo", "/daten", false],
    ["/daten2/foo", "/daten", false],
    ["", "/", false],
  ]) assert.equal(pathWithin(path, boundary), expected, path);
  assert.equal(pathWithin("/daten/Name\\Kind", "/daten/Name", "sftp"), false);
});

test("Breadcrumbs navigieren mit vollständigen Pfaden und behalten die Pfadeingabe", () => {
  for (const [provider, path, labels, expected] of [
    ["local", docs, [drive, "Users", "example", "Docs"], [drive, "C:\\Users", "C:\\Users\\example"]],
    ["local", unc + "\\dir", [unc, "dir"], [unc]],
    ["local", "\\\\?\\C:\\foo", [drive, "foo"], ["\\\\?\\C:\\"]],
    ["local", "\\\\?\\UNC\\server\\share\\dir", [unc, "dir"], ["\\\\?\\UNC\\server\\share"]],
    ["local", "/Users/example/Documents", ["Users", "example", "Documents"], ["/Users", "/Users/example"]],
    ["sftp", "/daten/mit\\Backslash", ["Profil", "daten", "mit\\Backslash"], ["/", "/daten"]],
  ]) {
    const trail = new Element();
    const input = { title: "Testpfad" };
    const actions = [];
    const el = { querySelector: selector => selector === ".breadcrumbs" ? trail : input };
    renderLocation({ path, provider, profileName: "Profil", el },
      target => actions.push(target), () => actions.push("edit"));
    const buttons = trail.children.slice(1);
    assert.deepEqual(buttons.map(button => button.textContent), labels);
    for (const button of buttons) button.dispatchEvent(new Event("click"));
    assert.deepEqual(actions, [...expected, "edit"]);
  }
});

function pane(path, provider = "local") {
  return { path, provider, profileId: provider === "local" ? null : "fixture", profileRevision: null,
    navigationRevision: 1, entries: [], sel: new Set(), cursor: 0 };
}

test("Paste gruppiert native Laufwerks-, UNC- und POSIX-Pfade vor der IPC-Übergabe", async t => {
  const request = [];
  t.mock.method(window.__TAURI__.core, "invoke", async (command, args) => {
    if (command === "check_provider_file_operation") return { conflicts: [], targetCapabilities: { copyNew: true } };
    assert.equal(command, "enqueue_provider_file_operation");
    request.push(args.request);
    return String(request.length);
  });
  const actions = createFileActions({
    panes: { left: pane("/ziel", "sftp"), right: pane(docs) }, running: () => false,
    showDock() {}, showError: (title, error) => assert.fail(title + " " + error), dockRevision: () => 0,
  });
  const queued = [];
  const paths = [
    "C:\\a.txt", "C:\\b.txt", "C:\\a.txt", docs + "\\d.txt",
    unc + "\\n.txt", unc + "\\dir\\child.txt", "/posix/mit\\Backslash",
    "C:relativ", "relativ", "\\nur-auf-aktuellem-laufwerk", "\\\\server",
    drive, unc, unc + "\\", docs + "\\", "/posix/", null,
  ];
  const target = actions.capturePasteTarget("left");
  assert.equal(await actions.pastePaths("copy", target, paths, id => queued.push(id)), true);
  assert.deepEqual(request.map(item => [item.source.root, item.items]), [
    [drive, ["C:\\a.txt", "C:\\b.txt"]],
    [docs, [docs + "\\d.txt"]],
    [unc, [unc + "\\n.txt"]],
    [unc + "\\dir", [unc + "\\dir\\child.txt"]],
    ["/posix", ["/posix/mit\\Backslash"]],
  ]);
  assert.ok(request.every(item => item.source.provider === "local"
    && item.target.provider === "sftp" && item.destination === "/ziel"));
  assert.deepEqual(queued, ["1", "2", "3", "4", "5"]);
});

test("Queue-Refresh erreicht nur passende Panes am betroffenen Endpunkt", async () => {
  const panes = { left: pane("c:\\USERS\\example"), right: pane("/Daten/Teil", "sftp") };
  const loads = [];
  const actions = createFileActions({ panes, loadPane: async (...args) => loads.push(args) });
  await actions.refreshBothPanes({ affectedEndpoints: [
    { ...panes.left, path: "\\\\?\\C:\\Users" },
    { ...panes.right, path: "/daten" },
  ] });
  assert.deepEqual(loads, [
    ["left", panes.left.path, { passive: true, push: false, keepSelName: null, preserveView: true }],
  ]);
});

test("Windows-Favoriten und Queue-Anzeigen verwenden den letzten Pfadteil", () => {
  assert.equal(favoriteIconKind("c:\\users\\example"), "home");
  assert.equal(favoriteIconKind(docs + "\\Downloads"), "downloads");
  assert.equal(favoriteIconKind(unc + "\\Pictures"), "pictures");
  assert.equal(favoriteIconKind(drive), "folder");
  assert.equal(favoriteIconKind("/Users/example"), "home");
  assert.equal(favoriteIconKind("/home/example"), "home");
  assert.equal(favoriteIconKind("/home/example/Dokumente"), "documents");
  assert.equal(operationLabel({ operation: { type: "ResumableCopy", plan: {
    source: docs + "\\bericht.txt", target: unc + "\\bericht.txt",
  } } }), "Fortsetzbare Kopie · bericht.txt → " + unc + "\\bericht.txt");
});

test("Die erste Anzeige nutzt Petrol oder die gespeicherte Farbwelt", () => {
  const boot = readFileSync(new URL("../../frontend/theme-boot.js", import.meta.url), "utf8");
  for (const saved of [null, "unknown", "graphite", "atlantic", "copper", "petrol"]) {
    const dataset = {};
    runInNewContext(boot, {
      document: { documentElement: { dataset } }, navigator: navigatorFixture,
      localStorage: { getItem: key => key === "doppeldecker-palette" ? saved : "light" },
      window: { matchMedia: () => ({ matches: true }) },
    });
    assert.equal(dataset.palette, saved === null || saved === "unknown" ? "petrol" : saved);
    assert.equal(dataset.resolvedTheme, "light");
  }
});

test("Theme-Boot, native Titelleiste und Größenbasis folgen der Plattform", async () => {
  const boot = readFileSync(new URL("../../frontend/theme-boot.js", import.meta.url), "utf8");
  for (const [platform, expected, units] of [
    ["MacIntel", "macos", "decimal"], ["Linux x86_64", "linux", "binary"], ["Win32", "windows", "binary"],
  ]) {
    runInNewContext(boot, {
      document, navigator: { platform }, localStorage,
      window: { matchMedia: () => ({ matches: true }) },
    });
    assert.equal(root.dataset.platform, expected);
    assert.equal(root.dataset.resolvedTheme, "dark");
    assert.equal(initByteUnits(), units);
    const { initTheme, setTheme } = await import(`../../frontend/theme.js?${expected}`);
    commands.length = 0;
    initTheme();
    setTheme("dark", false);
    assert.deepEqual(commands, expected === "macos" ? [] : [
      ["sync_native_theme", { preference: "auto", dark: false }],
      ["sync_native_theme", { preference: "dark", dark: true }],
    ]);
    setTheme("auto", false);
  }
  media.matches = true;
  media.change();
  assert.equal(root.dataset.resolvedTheme, "dark");
  assert.deepEqual(commands.at(-1), ["sync_native_theme", { preference: "auto", dark: true }]);
});

test("Update-Einstellung unterstützt Windows und Linux inklusive User-Agent-Fallback", () => {
  for (const [platform, userAgent, supported] of [
    ["windows", "", true], ["linux", "", true], ["macos", "Windows NT 10.0", true],
    ["macos", "X11; Linux x86_64", true], ["macos", "Macintosh", false],
  ]) {
    root.dataset.platform = platform;
    navigatorFixture.userAgent = userAgent;
    assert.equal(supportsAutomaticUpdates(), supported);
  }
  assert.equal(automaticUpdatesEnabled(), true);
  setAutomaticUpdates(false);
  assert.equal(automaticUpdatesEnabled(), false);
  setAutomaticUpdates(true);
  assert.equal(automaticUpdatesEnabled(), true);
});

test("Lokale Windows-App-Symbole sind auf reguläre .exe-, .lnk- und .msi-Dateien begrenzt", () => {
  const icon = (suffix, flags = { is_file: true }, provider = "local", path = docs) =>
    fileIcon({ name: "App." + suffix, ...flags }, suffix, new Element(), { provider, path }).dataset;
  root.dataset.platform = "windows";
  for (const suffix of ["exe", "lnk", "msi", "EXE"]) assert.equal(icon(suffix).path, docs + "\\App." + suffix);
  assert.equal(icon("desktop").path, undefined);
  assert.equal(icon("exe", { is_dir: true }).path, undefined);
  assert.equal(icon("lnk", { is_file: true, is_symlink: true }).path, undefined);
  assert.equal(icon("exe", { is_file: true, safely_decoded: false }).path, undefined);
  assert.equal(icon("exe", { is_file: true }, "sftp", "/daten").path, undefined);
  root.dataset.platform = "linux";
  assert.equal(icon("desktop", undefined, "local", "/apps").path, "/apps/App.desktop");
  assert.equal(icon("exe").path, undefined);
  root.dataset.platform = "macos";
  assert.equal(icon("app", { is_dir: true }, "local", "/Applications").type, "app");
});

test("Dateiinformationen beschriften Sichtbarkeit und native Dateiflags nach Plattform", async t => {
  const body = new Element();
  const nodes = new Map([
    ["#modal", modal], ["#modal .modal", new Element()], ["#modal-title", new Element()],
    ["#modal-body", body], ["#modal .modal-buttons", new Element()],
  ]);
  t.mock.method(document, "querySelector", selector => nodes.get(selector) ?? null);
  t.mock.method(window.__TAURI__.core, "invoke", async command => {
    switch (command) {
      case "get_file_property_capabilities": return { nativeFlags: true, visibility: true };
      case "get_file_flags": return [{ state: true }];
      case "get_file_visibility": return [{ state: { marked: true } }];
      default: assert.fail(command);
    }
  });
  for (const [platform, path, labels] of [
    ["windows", docs, ["Versteckt", "Schreibgeschützt", "Dateierweiterung ausblenden"]],
    ["macos", "/Users/example/Documents", ["Verstecktmarkierung (macOS)", "Gesperrt (macOS)", "Erweiterung im Finder ausblenden"]],
  ]) {
    root.dataset.platform = platform;
    const info = createFileInformationUi({
      panes: { left: pane(path) },
      selectedEntries: () => [{ name: "datei.txt", is_file: true }],
    });
    info.open("left", body);
    try {
      await new Promise(resolve => setImmediate(resolve));
      for (const label of labels) assert.ok(body.innerHTML.includes(`checked>${label}</label>`), label);
    } finally {
      assert.equal(info.close(), true);
    }
  }
});

test("Native Drops treffen bei Windows-HiDPI dieselbe Pane wie CSS-Koordinaten", async () => {
  const coords = [];
  const transfers = [];
  const targetNode = {};
  const panes = Object.fromEntries(["left", "right"].map((side, index) => {
    const el = new Element();
    el.contains = node => side === "right" && node === targetNode;
    return [side, { el, path: index ? docs : drive, listing: new Element() }];
  }));
  document.elementFromPoint = (...position) => {
    coords.push(position);
    return targetNode;
  };
  await wireFileDrops({
    panes, running: () => false, showError: assert.fail,
    fileActions: { copyDrop: async (...args) => transfers.push(args) },
  });
  const paths = [docs + "\\datei.txt"];
  for (const [platform, ratio, expected] of [
    ["windows", 1.5, [120, 60]], ["windows", undefined, [180, 90]],
    ["linux", 2, [180, 90]], ["macos", 2, [180, 90]],
  ]) {
    root.dataset.platform = platform;
    window.devicePixelRatio = ratio;
    for (const event of ["drag-enter", "drag-over", "drag-drop"]) {
      eventHandlers.get("tauri://" + event)({ payload: { position: { x: 180, y: 90 }, paths } });
      assert.deepEqual(coords.at(-1), expected);
      assert.equal(panes.right.el.classList.has("file-drop-target"), event !== "drag-drop");
    }
    assert.deepEqual(transfers.at(-1), ["right", null, paths]);
  }
  assert.equal(transfers.length, 4);
  assert.equal(coords.length, 12);
});

test("Nicht-macOS-Kürzel verwenden Ctrl oder Alt, Entf nur in der Dateiliste", () => {
  const calls = [];
  const names = ["back", "forward", "goUp", "showInformation", "focusPath", "trashSelection", "newWindow",
    "openCursor", "moveCursor", "typeAhead"];
  const { onKeyDown } = createInputController({
    ...Object.fromEntries(names.map(name => [name, (...args) => calls.push([name, ...args])])),
    activeSide: () => "left", panes: { left: pane(docs) }, running: () => false,
    syncView: { isOpen: () => false },
  });
  const listing = { closest: selector => selector === ".listing" ? listing : null };
  const input = { closest: selector => selector.includes("input") ? input : null };
  function press(key, code, properties = {}) {
    const event = {
      key, code, target: listing, ...properties,
      preventDefault() { this.defaultPrevented = true; },
    };
    calls.length = 0;
    onKeyDown(event);
    return [calls.slice(), Boolean(event.defaultPrevented)];
  }
  for (const [key, name] of [["ArrowLeft", "back"], ["ArrowRight", "forward"], ["ArrowUp", "goUp"], ["Enter", "showInformation"]]) {
    assert.deepEqual(press(key, key, { altKey: true }), [[[name, "left"]], true]);
  }
  assert.deepEqual(press("l", "KeyL", { ctrlKey: true }), [[["focusPath", "left"]], true]);
  assert.deepEqual(press("d", "KeyD", { altKey: true, target: input }), [[["focusPath", "left"]], true]);
  assert.deepEqual(press("Delete", "Delete"), [[["trashSelection"]], true]);
  assert.deepEqual(press("Delete", "Delete", { target: input }), [[], false]);
  assert.deepEqual(press("Delete", "Delete", { target: {} }), [[], false]);
  assert.deepEqual(press("Delete", "Delete", { isComposing: true }), [[], false]);
  assert.deepEqual(press("n", "KeyN", { ctrlKey: true }), [[["newWindow"]], true]);
  for (const [key, code] of [["n", "KeyN"], ["i", "KeyI"], ["l", "KeyL"], ["Delete", "Delete"]]) {
    assert.deepEqual(press(key, code, { metaKey: true }), [[], false]);
  }
});

test("Kontextmenü zeigt Entf und Strg auf Nicht-macOS sowie die bisherigen macOS-Kürzel", () => {
  const file = { name: "Beispiel.txt", is_file: true };
  for (const [isMac, provider, expected] of [
    [false, "local", ["In den Papierkorb  (Entf)", "Informationen  (Strg+I)", "Neuer Ordner  (Strg+Umschalt+N)", "Darstellungsoptionen …  (Strg+J)"]],
    [false, "sftp", ["Remote löschen …  (Entf)", "Informationen  (Strg+I)"]],
    [true, "local", ["In den Papierkorb  (⌘⌫)", "Informationen  (⌘I)", "Neuer Ordner  (⌘⇧N)", "Darstellungsoptionen …  (⌘J)"]],
  ]) {
    document.body = new Element();
    createContextMenu({
      isMac, pane: () => ({ ...pane(provider === "local" ? docs : "/daten", provider), sel: new Set([0]) }),
      selectedEntries: () => [file], canResumeCopy: () => false, canCompare: () => false,
    }).show("left", 0, 0);
    const labels = document.body.children[0].querySelectorAll(".ctx-item").map(item => item.textContent);
    for (const label of expected) assert.ok(labels.includes(label), label);
    if (!isMac) assert.ok(labels.every(label => !label.includes("⌘")), labels);
  }
});
