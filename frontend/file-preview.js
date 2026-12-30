// @ts-check

// Passive Dateivorschau. Pfade, Lesegrenzen und Formatprüfung liefert das Backend;
// kein Inhalt wird als Markup, Frame oder ausführbares Dokument eingesetzt.
import { formatNumber, t } from "./i18n.js";
import { invoke } from "./tauri-api.js";
import { hideModal, replaceModal, showOwnedModal } from "./modal.js";
import { $, errText, escapeHtml, fmtEntrySize, isEntryNameSafe, joinPath } from "./ui-utils.js";

/** @typedef {import("./pane-endpoint.js").PaneEndpointLocation} PaneEndpointLocation */
/** @typedef {PaneEndpointLocation & {navigationPending?: boolean, loadSeq?: number, sessionGeneration?: number | null}} PreviewPane */
/** @typedef {import("./file-preview-wire.js").FilePreviewRequest} FilePreviewRequest */
/** @typedef {import("./file-preview-wire.js").FilePreviewWire} FilePreviewWire */
/** @typedef {import("./file-preview-wire.js").PreviewContent} PreviewContent */
/** @typedef {"left" | "right"} Side */

/** @param {{
 * panes: Record<Side, PreviewPane>,
 * selectedEntries: (side: Side) => {name: string, is_file: boolean, is_symlink: boolean}[],
 * endpointFor: (pane: PaneEndpointLocation) => FilePreviewRequest["endpoint"],
 * showDock: (html: string, options: {closable: boolean}) => void,
 * showError: (label: string, error: unknown) => void,
 * showInspectorInformation: () => void
 * }} dependencies */
export function createFilePreviewUi({ panes, selectedEntries, endpointFor, showDock, showError, showInspectorInformation }) {
  /** @type {{side: Side, current: () => boolean, invalidate: () => void} | null} */
  let active = null;

  /** @param {Side} side */
  function open(side) {
    const pane = panes[side];
    const entries = selectedEntries(side);
    const [entry] = entries;
    if (pane.navigationPending || entries.length !== 1 || !entry?.is_file || entry.is_symlink || !isEntryNameSafe(entry)) {
      showDock(`<span class="pill none">${escapeHtml(t("ws.preview.pill"))}</span>${escapeHtml(t("ws.preview.invalidSelection"))}`, { closable: true });
      return;
    }
    const request = /** @satisfies {PreviewSource} */ ({ endpoint: endpointFor(pane), path: joinPath(pane.path, entry.name, pane.provider) });
    const endpoint = JSON.stringify(request.endpoint);
    const { loadSeq, sessionGeneration } = pane;
    const name = entry.name;
    const remote = request.endpoint.provider !== "local";
    const current = () => {
      const selection = selectedEntries(side);
      const visible = panes[side];
      return !visible.navigationPending && visible.loadSeq === loadSeq && visible.sessionGeneration === sessionGeneration
        && selection.length === 1 && selection[0] === entry && JSON.stringify(endpointFor(visible)) === endpoint;
    };

    showOwnedModal("file-preview", /** @param {symbol} token */ (token) => {
      /** @type {ReturnType<typeof startPreviewRequest<"prepare_file_preview">> | null} */
      let operation = null;
      /** @type {HTMLElement | null} */
      let contentNode = null;

      function release() {
        if (contentNode) releasePreviewMedia(contentNode);
        operation?.cancel();
        operation = null;
      }

      function close() {
        if (!hideModal(token)) return false;
        if (active === owner) active = null;
        release();
        return true;
      }

      const owner = {
        side, current,
        invalidate() {
          if (active === owner) active = null;
          release();
          replaceModal(token, () => render("changed"));
        },
      };
      active = owner;

      const openExternal = async () => {
        if (!current() || !close()) return;
        try {
          if (!remote) await invoke("open_path", { path: request.path });
          else {
            const original = /** @satisfies {import("./file-opening-wire.js").OpenRemoteSnapshotRequestWire} */ ({
              ...request, mode: "original", verification: "streaming",
            });
            await invoke("open_remote_snapshot", { request: original });
          }
        } catch (error) { showError(t("ws.common.openFailed"), error); }
      };

      /** @param {number} [downloadBytes] */
      function start(downloadBytes) {
        release();
        if (!current()) { owner.invalidate(); return; }
        if (replaceModal(token, () => render(downloadBytes === undefined ? "loading" : "copying"))) {
          fetchResult(downloadBytes);
        }
      }

      /** @param {number} [downloadBytes] */
      function fetchResult(downloadBytes) {
        const job = operation = startPreviewRequest("prepare_file_preview", request, downloadBytes);
        void job.response.then(result => {
          if (!result || operation !== job) return;
          if (!current()) owner.invalidate();
          else if (!replaceModal(token, () => render("ready", result))) release();
        }).catch(error => {
          if (operation !== job) return;
          if (!current()) owner.invalidate();
          else replaceModal(token, () => render("failed", null, error));
        });
      }

      /** @param {"loading" | "copying" | "ready" | "failed" | "stopped" | "changed"} state
       * @param {FilePreviewWire | null} result @param {unknown} error */
      function render(state, result = null, error = null) {
        $("#modal .modal").classList.add("file-preview-modal");
        $("#modal-title").textContent = t("ws.preview.title", { name });
        const body = $("#modal-body");
        body.replaceChildren();
        const details = document.createElement("p");
        details.className = "file-preview-details";
        const content = result?.content;
        details.textContent = content?.kind === "stream" && result
          ? t("ws.preview.streamDetails", { size: fmtEntrySize(result.bytes) })
          : content?.kind === "download" && result ? downloadNotice(content.reason, result.bytes, remote)
          : content?.kind === "unsupported" ? t("ws.preview.unavailable")
          : result ? t("ws.preview.readOnlyDetails", { size: fmtEntrySize(result.bytes) })
          : state === "loading" ? t("ws.preview.preparing")
          : state === "copying" ? t("ws.preview.copyPreparing")
          : state === "stopped" ? t("ws.preview.stopped")
          : state === "changed" ? t("ws.preview.selectionChanged")
          : t("ws.preview.unavailable");
        details.setAttribute("role", "status");
        body.append(details);

        let unavailable = false;
        /** @type {HTMLButtonElement | null} */
        let informationButton = null;
        const surface = contentNode = document.createElement("div");
        surface.className = "file-preview-content";
        body.append(surface);
        if (!renderPassivePreviewContent(surface, content, {
          name, streamId: operation?.id,
          imageError: t("ws.preview.imageDecodeErrorWithExternal"),
          onUnavailable: async () => {
            if (content?.kind === "stream") {
              const job = operation;
              const failure = await job?.rangeFailure();
              if (operation !== job || !current()) return;
              job?.cancel();
              releasePreviewMedia(surface);
              if (failure === "unsupported" && remote && result && canConfirmPreviewCopy(result.bytes)) {
                replaceModal(token, () => render("ready", {
                  ...result, content: { kind: "download", reason: t("ws.preview.rangeUnavailable") },
                }));
                return;
              }
              if (failure === "plan_drift" || failure === "interrupted") {
                surface.replaceChildren();
                details.textContent = t(failure === "plan_drift" ? "ws.preview.selectionChanged" : "ws.preview.stopped");
              }
            }
            if (informationButton) informationButton.hidden = false;
          },
        })) {
          unavailable = state === "failed" || Boolean(result && content?.kind !== "download");
          if (content?.kind === "stream") details.textContent = t("ws.preview.unavailable");
          const reason = error ? errText(error)
            : content?.kind === "unsupported" ? content.reason
            : content?.kind === "stream" ? t("ws.preview.streamUnavailable") : "";
          if (content?.kind === "stream") operation?.cancel();
          if (reason) {
            const note = document.createElement("p");
            note.className = "file-preview-note";
            note.textContent = reason;
            surface.append(note);
          }
        }
        if (content?.kind === "download" && result && canConfirmPreviewCopy(result.bytes)) {
          surface.append(previewButton(t("ws.preview.downloadAction"), "btn file-preview-copy", () => start(result.bytes)));
        }
        if (content?.kind === "image") {
          details.textContent += ` · ${t("ws.preview.imageDimensions", { width: content.width, height: content.height })}`;
        }
        if (result?.limitations?.length) {
          const limitations = document.createElement("p");
          limitations.className = "file-preview-note";
          limitations.textContent = result.limitations.join(" ");
          body.append(limitations);
        }
        const buttons = $("#modal .modal-buttons");
        buttons.replaceChildren();
        const closeButton = previewButton(t("ws.common.close"), "btn ghost", close);
        buttons.append(closeButton);
        if (state === "loading" || state === "copying") {
          buttons.append(previewButton(t("ws.preview.stop"), "btn", () => {
            release();
            replaceModal(token, () => render("stopped"));
          }));
        }
        if (state === "stopped") {
          buttons.append(previewButton(t("ws.inspector.reloadPreview"), "btn", () => start()));
        }
        if (result || error) {
          informationButton = previewButton(t("ws.inspector.informationTab"), "btn", () => {
            if (current() && close()) showInspectorInformation();
          });
          informationButton.hidden = !unavailable;
          buttons.append(informationButton, previewButton(t("ws.preview.openWithSystemApp"), "btn primary", openExternal));
        }
        return { focusTarget: closeButton, onEscape: close };
      }

      if (!current()) return render("changed");
      fetchResult();
      return render("loading");
    });
  }

  return {
    open,
    /** @param {Side} [side] */
    invalidateSelection(side) {
      if (active && (side === undefined || active.side === side) && !active.current()) active.invalidate();
    },
  };
}

/** @param {string} label @param {string} className @param {() => void} action */
function previewButton(label, className, action) {
  const button = document.createElement("button");
  button.type = "button";
  button.className = className;
  button.textContent = label;
  button.addEventListener("click", action);
  return button;
}

/** @typedef {Pick<FilePreviewRequest, "endpoint" | "path">} PreviewSource */

// Erst wenn die vorige Vorbereitung endet, ist ihre Fensterreservierung frei.
// Ein sichtbarer Stream behält seine Quelle unabhängig von dieser Lesereihenfolge.
let preparations = Promise.resolve();

/** @param {string} requestId */
function releaseFilePreview(requestId) {
  void invoke("release_file_preview", { requestId }).catch(() => {
    // Verspätete Streamantworten werden erneut freigegeben. Bei geschlossenem
    // Fenster räumt das Backend sämtliche zugehörigen Quellen auf.
  });
}

/** @template {"prepare_file_preview" | "inspect_file_information"} Command
 * @param {Command} command @param {PreviewSource} source @param {number} [downloadBytes] */
export function startPreviewRequest(command, source, downloadBytes) {
  const id = Array.from(crypto.getRandomValues(new Uint8Array(16)),
    byte => byte.toString(16).padStart(2, "0")).join("");
  /** @type {FilePreviewRequest} */
  const request = { endpoint: source.endpoint, path: source.path, requestId: id };
  if (downloadBytes !== undefined) request.downloadBytes = downloadBytes;
  let cancelled = false;
  let running = false;
  let stream = false;
  const response = preparations.then(async () => {
    if (cancelled) return null;
    running = true;
    try {
      const result = await invoke(command, { request });
      stream = "content" in result && result.content.kind === "stream";
      if (cancelled && stream) releaseFilePreview(id);
      return cancelled ? null : result;
    } finally {
      running = false;
    }
  });
  preparations = response.then(() => undefined, () => undefined);
  return {
    id, response,
    rangeFailure: () => invoke("file_preview_range_failure", { requestId: id }).catch(() => null),
    cancel() {
      if (cancelled) return;
      cancelled = true;
      if (running || stream) releaseFilePreview(id);
    },
  };
}

/** @param {number} bytes */
export function canConfirmPreviewCopy(bytes) {
  return Number.isSafeInteger(bytes) && bytes > 0;
}

/** @param {string} reason @param {number} bytes @param {boolean} remote */
export function downloadNotice(reason, bytes, remote) {
  if (!canConfirmPreviewCopy(bytes)) return [reason, t("ws.preview.copySizeUnknown")].filter(Boolean).join(" ");
  const size = formatNumber(bytes);
  const scope = remote ? t("ws.preview.copyFromServer", { size }) : t("ws.preview.copyLocal", { size });
  return [reason, scope].filter(Boolean).join(" ");
}

/** @param {ParentNode} container */
export function releasePreviewMedia(container) {
  for (const media of container.querySelectorAll("video.file-preview-media, audio.file-preview-media")) {
    if (!(media instanceof HTMLMediaElement) || !media.hasAttribute("src")) continue;
    media.pause();
    if (media.dataset.previewUrl) {
      URL.revokeObjectURL(media.dataset.previewUrl);
      delete media.dataset.previewUrl;
    }
    media.removeAttribute("src");
    media.load();
  }
}

/** @param {Extract<PreviewContent, {kind: "stream"}>} stream @param {string} [requestId] */
function validPreviewStream(stream, requestId) {
  if (!requestId || stream.id !== requestId || !/^(?:audio|video)\/[a-z0-9.+-]+$/u.test(stream.mime)) return false;
  const match = /^http:\/\/127\.0\.0\.1:([1-9]\d{0,4})\/[0-9a-f]{64}$/u.exec(stream.url);
  return match !== null && match[0] === stream.url && Number(match[1]) <= 65535;
}

/**
 * Gemeinsame passive Darstellung. Der Player akzeptiert nur die gebundene
 * Loopback-Adresse. Für das Archiv bleibt die Wiedergabe geprüfter Blobs erhalten.
 * @param {HTMLElement} container
 * @param {PreviewContent | null | undefined} content
 * @param {{name?: string, streamId?: string, imageError?: string, onUnavailable?: () => void}} options
 */
export function renderPassivePreviewContent(container, content, {
  name = "", streamId, imageError = t("ws.preview.imageDecodeError"), onUnavailable = () => {},
} = {}) {
  if (content?.kind === "text") {
    const text = document.createElement("pre");
    text.className = "file-preview-text";
    text.tabIndex = 0;
    text.setAttribute("role", "region");
    text.setAttribute("aria-label", t("ws.preview.textAria"));
    text.textContent = content.text || t("ws.preview.emptyFile");
    const formatted = formatJson(content.text);
    if (formatted && formatted !== content.text) {
      const mode = document.createElement("button");
      mode.type = "button";
      mode.className = "btn small file-preview-text-mode";
      mode.textContent = t("ws.preview.formatJson");
      mode.setAttribute("aria-pressed", "false");
      mode.addEventListener("click", () => {
        const active = mode.getAttribute("aria-pressed") !== "true";
        mode.setAttribute("aria-pressed", String(active));
        text.textContent = active ? formatted : content.text;
        text.scrollTop = 0;
      });
      container.append(mode);
    }
    container.append(text);
    return true;
  }
  if (content?.kind === "image" || content?.kind === "pdf") {
    const frame = document.createElement("div");
    frame.className = "file-preview-image";
    const image = document.createElement("img");
    image.alt = name;
    image.addEventListener("error", () => {
      const message = document.createElement("p");
      message.textContent = imageError;
      frame.replaceChildren(message);
      onUnavailable();
    }, { once: true });
    frame.append(image);
    container.append(frame);
    if (content.kind === "image") image.src = content.data_url;
    else renderPdfNavigation(container, image, content);
    return true;
  }
  if (content?.kind === "media" || content?.kind === "stream") {
    const streamed = content.kind === "stream";
    if (streamed && !validPreviewStream(content, streamId)) return false;
    const media = document.createElement(content.mime.startsWith("video/") ? "video" : "audio");
    media.className = "file-preview-media";
    media.controls = true;
    media.preload = streamed ? "none" : "metadata";
    if (streamed) {
      media.disableRemotePlayback = true;
      media.setAttribute("x-webkit-airplay", "deny");
      media.setAttribute("controlslist", "nodownload noremoteplayback");
    }
    media.tabIndex = 0;
    media.setAttribute("aria-label", name);
    const error = document.createElement("p");
    error.className = "file-preview-note";
    error.setAttribute("role", "status");
    error.hidden = true;
    const showError = () => {
      if (!media.isConnected) return;
      error.hidden = false;
      error.textContent = t("ws.preview.mediaDecodeError");
      onUnavailable();
    };
    media.addEventListener("error", showError, { once: true });
    container.append(media, error);
    if (streamed) {
      media.src = content.url;
      return true;
    }
    try {
      // Kleine, ausgerichtete Blöcke halten beim Dekodieren keine zweite
      // vollständige Datei als JavaScript-Zeichenfolge im Speicher.
      const chunks = [];
      for (let offset = 0; offset < content.data.length; offset += 32768) {
        const part = atob(content.data.slice(offset, offset + 32768));
        chunks.push(Uint8Array.from(part, character => character.charCodeAt(0)));
      }
      const url = URL.createObjectURL(new Blob(chunks, { type: content.mime }));
      media.dataset.previewUrl = url;
      media.src = url;
    } catch { queueMicrotask(showError); }
    return true;
  }
  return false;
}

/** @param {HTMLElement} container @param {HTMLImageElement} image
 * @param {Extract<PreviewContent, {kind: "pdf"}>} content */
function renderPdfNavigation(container, image, { pages, total_pages: totalPages }) {
  let index = 0;
  const count = totalPages ?? pages.length;
  const navigation = document.createElement("div");
  navigation.className = "file-preview-pages";
  const previous = document.createElement("button");
  const next = document.createElement("button");
  const status = document.createElement("span");
  previous.type = next.type = "button";
  previous.className = next.className = "btn small";
  previous.textContent = t("ws.preview.previousPage");
  next.textContent = t("ws.preview.nextPage");
  status.setAttribute("role", "status");
  function update() {
    const focused = document.activeElement;
    image.src = pages[index];
    image.alt = totalPages == null
      ? t("ws.preview.pdfPageUnknown", { page: index + 1 })
      : t("ws.preview.pdfPage", { page: index + 1, total: count });
    status.textContent = image.alt;
    previous.disabled = index === 0;
    next.disabled = index + 1 >= pages.length;
    if (focused === previous && previous.disabled && !next.disabled) next.focus({ preventScroll: true });
    if (focused === next && next.disabled && !previous.disabled) previous.focus({ preventScroll: true });
  }
  previous.onclick = () => { index--; update(); };
  next.onclick = () => { index++; update(); };
  if (pages.length > 1) navigation.append(previous, status, next);
  else navigation.append(status);
  container.append(navigation);
  if (totalPages == null || pages.length < totalPages) {
    const note = document.createElement("p");
    note.className = "file-preview-note";
    note.textContent = t("ws.preview.pdfPageLimit", { count: pages.length });
    container.append(note);
  }
  update();
}

/** Rückt gültige JSON-Objekte und Arrays ein, ohne Zahlen oder Strings umzuschreiben.
 * @param {string} source */
function formatJson(source) {
  const clean = source.trim();
  if (!["{", "["].includes(clean[0])) return null;
  try { JSON.parse(clean); } catch { return null; }
  let output = "";
  let depth = 0;
  let previous = "";
  for (const [part] of clean.matchAll(/"(?:[^"\\]|\\[\s\S])*"|[{}\[\],:]|[^\s{}\[\],:"]+/gu)) {
    if (part === "}" || part === "]") {
      depth--;
      if (previous !== "{" && previous !== "[") output += "\n" + "  ".repeat(depth);
      output += part;
    } else {
      if (previous === "{" || previous === "[" || previous === ",") output += "\n" + "  ".repeat(depth);
      output += part === ":" ? ": " : part;
      if (part === "{" || part === "[") depth++;
    }
    if (depth > 24 || output.length > 1_500_000) return null;
    previous = part;
  }
  return output;
}
