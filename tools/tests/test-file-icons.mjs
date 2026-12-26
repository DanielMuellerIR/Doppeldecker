import test from "node:test";
import assert from "node:assert/strict";

function setupDomHarness(invokeImpl) {
  const observed = new Set();
  let observerCallback = null;
  const rafQueue = [];

  class FakeElement {
    constructor(tagName) {
      this.tagName = tagName;
      this.className = "";
      this.dataset = {};
      this.attributes = new Map();
      this.children = [];
      this.isConnected = false;
    }
    setAttribute(name, value) {
      this.attributes.set(name, String(value));
    }
    append(...nodes) {
      this.children.push(...nodes);
    }
    replaceChildren(...nodes) {
      this.children = [...nodes];
    }
    get firstElementChild() {
      return this.children[0] ?? null;
    }
    connect() {
      this.isConnected = true;
      this.connectedCallback?.();
    }
    disconnect() {
      this.isConnected = false;
      this.disconnectedCallback?.();
    }
  }

  class FakeImage extends FakeElement {
    constructor() {
      super("IMG");
      this.alt = "";
      this.draggable = true;
      this.src = "";
    }
  }

  const registry = new Map();
  globalThis.HTMLElement = FakeElement;
  globalThis.HTMLImageElement = FakeImage;
  globalThis.Image = FakeImage;
  globalThis.customElements = {
    define(name, ctor) {
      registry.set(name, ctor);
    },
  };
  globalThis.IntersectionObserver = class {
    constructor(cb) {
      observerCallback = cb;
    }
    observe(target) {
      observed.add(target);
    }
    unobserve(target) {
      observed.delete(target);
    }
  };
  globalThis.document = {
    documentElement: { dataset: { platform: "macos" } },
    createElement(tag) {
      const Ctor = registry.get(tag);
      return Ctor ? new Ctor(tag) : new FakeElement(tag);
    },
  };
  globalThis.requestAnimationFrame = cb => {
    rafQueue.push(cb);
  };
  globalThis.window = {
    __TAURI__: {
      core: { invoke: invokeImpl },
    },
  };

  return {
    observed,
    intersect(targets) {
      observerCallback(targets.map(target => ({ target, isIntersecting: true })));
    },
    async flush() {
      for (let i = 0; i < 6; i++) {
        await new Promise(resolve => setTimeout(resolve, 0));
        while (rafQueue.length) {
          const cb = rafQueue.shift();
          cb();
        }
      }
    },
  };
}

test("fileIcon zeigt gecachtes Typsymbol waehrend langsamer Miniatur und haelt Observer aktiv", async () => {
  const calls = [];
  let resolvePictures;
  const picturePromise = new Promise(resolve => {
    resolvePictures = resolve;
  });

  const harness = setupDomHarness(async (command, args) => {
    calls.push([command, args]);
    if (command === "file_type_icons") {
      return args.keys.map(key => `TYPE_${key}`);
    }
    if (command === "local_file_icons") {
      return picturePromise;
    }
    throw new Error(`Unexpected command ${command}`);
  });

  const { fileIcon } = await import("../../frontend/file-icons.js");
  const pane = { provider: "local", path: "/tmp/fotos", viewOptions: { iconPreviews: true } };

  // 1. Typ-Cache fuer jpg vorwaermen (z. B. ohne Vorschau oder aus vorheriger Liste)
  const warmNode = fileIcon(
    { name: "alt.jpg", is_dir: false, is_file: true, is_symlink: false },
    "jpg",
    "IMG",
    { provider: "local", path: "/tmp/fotos", viewOptions: { iconPreviews: false } },
  );
  warmNode.connect();
  harness.intersect([warmNode]);
  await harness.flush();
  assert.equal(warmNode.firstElementChild?.src, "data:image/png;base64,TYPE_jpg");
  assert.equal(warmNode.dataset.done, "1");
  assert.equal(harness.observed.has(warmNode), false);

  // 2. Neues Foto mit aktivierter Vorschau: gecachtes Typsymbol erscheint sofort
  // und der Observer bleibt aktiv, bis die Miniatur eintrifft.
  const photoEntry = { name: "neu.jpg", is_dir: false, is_file: true, is_symlink: false };
  const photoNode = fileIcon(photoEntry, "jpg", "IMG", pane);
  photoNode.connect();
  assert.equal(photoNode.firstElementChild?.src, "data:image/png;base64,TYPE_jpg");
  assert.equal(photoNode.dataset.done, undefined);
  assert.equal(harness.observed.has(photoNode), true);

  // Recycling / erneutes Einhaengen vor Ankunft der Miniatur beobachtet weiter.
  photoNode.disconnect();
  assert.equal(harness.observed.has(photoNode), false);
  photoNode.connect();
  assert.equal(harness.observed.has(photoNode), true);

  // Sichtbar werden startet die Miniaturabfrage; Bild bleibt bis dahin Typsymbol.
  harness.intersect([photoNode]);
  await harness.flush();
  assert.equal(photoNode.firstElementChild?.src, "data:image/png;base64,TYPE_jpg");
  assert.equal(harness.observed.has(photoNode), true);

  // 3. Ungecachtes Typsymbol (png) wird parallel zur langsamen Miniatur geladen.
  const pngNode = fileIcon(
    { name: "grafik.png", is_dir: false, is_file: true, is_symlink: false },
    "png",
    "IMG",
    pane,
  );
  pngNode.connect();
  harness.intersect([pngNode]);
  await harness.flush();
  assert.equal(pngNode.firstElementChild?.src, "data:image/png;base64,TYPE_png");
  assert.equal(harness.observed.has(pngNode), true);

  // 4. Miniatur fuer neu.jpg trifft ein und ersetzt das Zwischen-Typsymbol endgueltig.
  resolvePictures(["THUMB_NEU"]);
  await harness.flush();
  assert.equal(photoNode.firstElementChild?.src, "data:image/png;base64,THUMB_NEU");
  assert.equal(photoNode.dataset.done, "1");
  assert.equal(harness.observed.has(photoNode), false);
});

test("fehlgeschlagene Typsymbolabfrage erzeugt bei ausstehender Miniatur keine Frame-Schleife", async () => {
  let typeCalls = 0;
  let resolvePictures;
  const picturePromise = new Promise(resolve => {
    resolvePictures = resolve;
  });

  const harness = setupDomHarness(async (command, args) => {
    if (command === "file_type_icons") {
      typeCalls++;
      throw new Error("Symbolabfrage fehlgeschlagen");
    }
    if (command === "local_file_icons") {
      return picturePromise;
    }
    throw new Error(`Unexpected command ${command}`);
  });

  const { fileIcon } = await import(`../../frontend/file-icons.js?retry-guard=${Date.now()}`);
  const pane = { provider: "local", path: "/tmp/fotos", viewOptions: { iconPreviews: true } };
  const node = fileIcon(
    { name: "langsam.webp", is_dir: false, is_file: true, is_symlink: false },
    "webp",
    "IMG",
    pane,
  );
  node.connect();
  harness.intersect([node]);
  await harness.flush();
  assert.equal(typeCalls, 1, "Fehlgeschlagene Typabfrage darf nicht pro Animationsframe wiederholt werden");
  assert.equal(harness.observed.has(node), true);

  resolvePictures(["THUMB_WEBP"]);
  await harness.flush();
  assert.equal(node.firstElementChild?.src, "data:image/png;base64,THUMB_WEBP");
  assert.equal(node.dataset.done, "1");
  assert.equal(harness.observed.has(node), false);
});
