// @ts-check

// Passive Dateivorschau. Pfade, Lesegrenzen und Formatprüfung liefert das Backend;
// kein Inhalt wird als Markup, Frame oder ausführbares Dokument eingesetzt.
import { t } from "./i18n.js";
import { invoke } from "./tauri-api.js";
import { hideModal, replaceModal, showOwnedModal } from "./modal.js";
import { $, errText, escapeHtml, fmtEntrySize, isEntryNameSafe, joinPath } from "./ui-utils.js";

/** @typedef {import("./pane-endpoint.js").PaneEndpointLocation} PaneEndpointLocation */
/** @typedef {import("./file-preview-wire.js").FilePreviewRequest} FilePreviewRequest */
/** @typedef {import("./file-preview-wire.js").FilePreviewWire} FilePreviewWire */
/** @typedef {import("./file-preview-wire.js").PreviewContent} PreviewContent */
/** @typedef {"left" | "right"} Side */

/** @param {{
 * panes: Record<Side, PaneEndpointLocation>,
 * selectedEntries: (side: Side) => {name: string, is_file: boolean, is_symlink: boolean}[],
 * endpointFor: (pane: PaneEndpointLocation) => FilePreviewRequest["endpoint"],
 * showDock: (html: string, options: {closable: boolean}) => void,
 * showError: (label: string, error: unknown) => void
 * }} dependencies */
export function createFilePreviewUi({ panes, selectedEntries, endpointFor, showDock, showError }) {
  /** @param {Side} side */
  function open(side) {
    const pane = panes[side];
    const entries = selectedEntries(side);
    const [entry] = entries;
    if (entries.length !== 1 || !entry?.is_file || entry.is_symlink || !isEntryNameSafe(entry)) {
      showDock(`<span class="pill none">${escapeHtml(t("ws.preview.pill"))}</span>${escapeHtml(t("ws.preview.invalidSelection"))}`, { closable: true });
      return;
    }
    const request = /** @satisfies {FilePreviewRequest} */ ({ endpoint: endpointFor(pane), path: joinPath(pane.path, entry.name, pane.provider) });
    const name = entry.name;
    let closed = false;
    showOwnedModal("file-preview", /** @param {symbol} token */ (token) => {
      const close = () => {
        if (!hideModal(token)) return false;
        closed = true;
        return true;
      };
      const openExternal = async () => {
        if (!close()) return;
        try {
          if (request.endpoint.provider === "local") await invoke("open_path", { path: request.path });
          else {
            const original = /** @satisfies {import("./file-opening-wire.js").OpenRemoteSnapshotRequestWire} */ ({
              ...request, mode: "original", verification: "streaming",
            });
            await invoke("open_remote_snapshot", { request: original });
          }
        } catch (error) { showError(t("ws.common.openFailed"), error); }
      };
      /** @param {FilePreviewWire | null} result @param {unknown} error */
      const render = (result = null, error = null) => {
        $("#modal .modal").classList.add("file-preview-modal");
        $("#modal-title").textContent = t("ws.preview.title", { name });
        const body = $("#modal-body");
        body.replaceChildren();
        const details = document.createElement("p");
        details.className = "file-preview-details";
        details.textContent = result
          ? t("ws.preview.readOnlyDetails", { size: fmtEntrySize(result.bytes) })
          : error ? t("ws.preview.unavailable") : t("ws.preview.preparing");
        details.setAttribute("role", "status");
        body.append(details);
        const content = result?.content;
        if (!renderPassivePreviewContent(body, content, { name,
          imageError: t("ws.preview.imageDecodeErrorWithExternal") })) {
          const note = document.createElement("p");
          note.className = "file-preview-note";
          const reason = content?.kind === "unsupported" ? content.reason : null;
          note.textContent = error ? errText(error) : reason || t("ws.preview.limitsNote");
          body.append(note);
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
        const closeButton = document.createElement("button");
        closeButton.className = "btn ghost";
        closeButton.textContent = t("ws.common.close");
        closeButton.addEventListener("click", close);
        buttons.append(closeButton);
        if (result || error) {
          const external = document.createElement("button");
          external.className = "btn primary";
          external.textContent = t("ws.preview.openWithSystemApp");
          external.addEventListener("click", openExternal);
          buttons.append(external);
        }
        return { focusTarget: closeButton, onEscape: close };
      };
      void loadFilePreview(request).then(result => {
        if (!closed) replaceModal(token, () => render(result));
      }).catch(error => {
        if (!closed) replaceModal(token, () => render(null, error));
      });
      return render();
    });
  }
  return { open };
}

/** @param {FilePreviewRequest} request */
export async function loadFilePreview(request) {
  return invoke("prepare_file_preview", { request });
}

/**
 * Gemeinsame passive Darstellung; Typ und Daten stammen aus der Backendprüfung.
 * @param {HTMLElement} container
 * @param {PreviewContent | null | undefined} content
 */
export function renderPassivePreviewContent(container, content, { name = "", imageError = t("ws.preview.imageDecodeError") } = {}) {
  if (content?.kind === "text") {
    const text = document.createElement("pre");
    text.className = "file-preview-text";
    text.tabIndex = 0;
    text.setAttribute("role", "region");
    text.setAttribute("aria-label", t("ws.preview.textAria"));
    text.textContent = content.text || t("ws.preview.emptyFile");
    container.append(text);
    return true;
  }
  if (content?.kind === "image") {
    const frame = document.createElement("div");
    frame.className = "file-preview-image";
    const image = document.createElement("img");
    image.alt = name;
    image.src = content.data_url;
    image.addEventListener("error", () => {
      const message = document.createElement("p");
      message.textContent = imageError;
      frame.replaceChildren(message);
    }, { once: true });
    frame.append(image);
    container.append(frame);
    return true;
  }
  return false;
}
