// Die Eigenschaften stammen ausschließlich aus der sichtbaren Liste. Eine Vorschau
// liest erst auf Wunsch und nutzt genau die passive Darstellung und Grenzen von F3.
import { loadFilePreview, renderPassivePreviewContent } from "./file-preview.js";
import { fileGlyph, glyph } from "./glyphs.js";
import { formatNumber, t } from "./i18n.js";
import { paneEndpoint } from "./pane-endpoint.js";
import {
  $, errText, fmtEntryDate, fmtEntryKind, fmtEntryPermissions, fmtTransferBytes,
  isEntryNameSafe, joinPath,
} from "./ui-utils.js";

function element(tag, text, className) {
  const node = document.createElement(tag);
  if (text != null) node.textContent = text;
  if (className) node.className = className;
  return node;
}

function property(table, name, value) {
  if (value == null || value === "") return;
  table.append(element("dt", name), element("dd", value));
}

function selectionSummary(entries) {
  const files = entries.filter(entry => entry.is_file && !entry.is_symlink);
  const folders = entries.filter(entry => entry.is_dir && !entry.is_symlink);
  const known = files.filter(entry => Number.isSafeInteger(entry.size) && entry.size >= 0);
  const total = known.reduce((sum, entry) => sum + entry.size, 0);
  const details = element("dl");
  property(details, t("ws.inspector.folders"), folders.length);
  property(details, t("ws.inspector.files"), files.length);
  const other = entries.length - files.length - folders.length;
  if (other) property(details, t("ws.inspector.other"), other);
  if (files.length) {
    property(details, t("ws.inspector.fileSizes"), known.length && Number.isSafeInteger(total) ? fmtTransferBytes(total) : "–");
    if (known.length < files.length) property(details, t("ws.inspector.unknownSize"), files.length - known.length);
  }
  return details;
}

function addPreview(body, pane, entry, blocked) {
  const request = { endpoint: paneEndpoint(pane), path: joinPath(pane.path, entry.name, pane.provider) };
  const button = element("button", pane.provider === "local" ? t("ws.inspector.loadPreview") : t("ws.inspector.loadServerPreview"), "btn small");
  button.type = "button";
  const content = element("div", null, "inspector-preview");
  const status = element("div", "", "inspector-note");
  status.setAttribute("role", "status");
  button.addEventListener("click", async () => {
    if (blocked() || !button.isConnected || button.disabled) return;
    button.disabled = true;
    content.replaceChildren();
    status.textContent = t("ws.inspector.loadingSnapshot");
    try {
      const result = await loadFilePreview(request);
      // Jeder Orts-, Profil- oder Auswahlwechsel entfernt diesen eigenen Bereich.
      // Auch bei Rückkehr zum selben Namen darf eine alte Antwort nie erscheinen.
      if (!content.isConnected) return;
      const preview = result.content;
      const rendered = renderPassivePreviewContent(content, preview, { name: entry.name });
      status.textContent = [rendered ? t("ws.inspector.readOnlySnapshot") : preview.reason,
        preview.kind === "image" ? t("ws.preview.imageDimensions", { width: preview.width, height: preview.height }) : "",
        ...result.limitations].filter(Boolean).join(" · ");
      button.textContent = t("ws.inspector.reloadPreview");
    } catch (error) {
      status.textContent = errText(error);
    } finally {
      button.disabled = false;
    }
  });
  body.append(content, button, status);
}

export function createInspector({ panes, activeSide, selectedEntries, showInformation, blocked, resize }) {
  const panel = $("#inspector");
  const body = $("#inspector-body");
  const toggleButton = $("#btn-inspector");
  let previous = null;

  function update() {
    if (panel.hidden) return;
    const side = activeSide();
    const pane = panes[side];
    const entries = pane.navigationPending ? [] : selectedEntries(side);
    const location = JSON.stringify([side, pane.provider, pane.profileId, pane.profileRevision,
      pane.sessionGeneration, pane.securityStatus, pane.profileName, pane.path, pane.loadSeq, pane.navigationPending]);
    const iconPreviews = pane.viewOptions.iconPreviews;
    if (previous?.location === location && entries.length === previous.entries.length
        && entries.every((entry, index) => entry === previous.entries[index])) {
      // Die ausdrücklich geladene Vorschau beim Umschalten nicht verwerfen.
      if (previous.iconPreviews !== iconPreviews && entries.length === 1) {
        body.querySelector("h3 dd-file-icon")?.replaceWith(fileGlyph(entries[0], pane));
        previous.iconPreviews = iconPreviews;
      }
      return;
    }
    previous = { location, entries, iconPreviews };
    const restoreFocus = body.contains(document.activeElement);
    body.replaceChildren();
    body.scrollTop = 0;
    if (restoreFocus) $("#inspector-close").focus();
    if (!entries.length) {
      body.append(element("p", pane.navigationPending ? t("ws.inspector.loadingFolder") : t("ws.inspector.noSelection")));
      return;
    }

    const single = entries.length === 1;
    const entry = entries[0];
    const title = element("h3", single ? entry.displayName || entry.name : t("ws.inspector.selectedCount", { count: formatNumber(entries.length) }));
    title.prepend(single ? fileGlyph(entry, pane) : glyph("table"));
    body.append(title);
    if (single) {
      const validFile = entry.is_file && !entry.is_symlink && isEntryNameSafe(entry);
      const size = validFile && entry.size != null ? fmtTransferBytes(entry.size) : "";
      body.append(element("div", [fmtEntryKind(entry), size].filter(Boolean).join(" · "), "inspector-note"));
      if (validFile) addPreview(body, pane, entry, blocked);
      if (!isEntryNameSafe(entry)) body.append(element("p", t("ws.inspector.unsafeName")));
    } else {
      body.append(selectionSummary(entries), element("div", t("ws.inspector.selectedFilesOnlyNote"), "inspector-note"));
    }

    const details = element("dl");
    property(details, t("ws.inspector.field.location"), pane.path);
    if (pane.provider !== "local") {
      const protocol = pane.securityStatus === "plaintext" ? "FTP" : pane.provider.toUpperCase();
      property(details, t("ws.inspector.field.connection"), [pane.profileName, protocol].filter(Boolean).join(" · "));
      if (pane.securityStatus === "plaintext") property(details, t("ws.inspector.field.transport"), t("ws.inspector.value.unencrypted"));
      if (pane.securityStatus === "tls_identity_unverified") property(details, t("ws.inspector.field.identity"), t("ws.inspector.value.unverified"));
      if (pane.securityStatus === "sftp_path_best_effort") property(details, t("ws.inspector.field.pathCheck"), t("ws.common.bestEffort"));
    }
    if (single) {
      property(details, t("ws.inspector.field.modified"), fmtEntryDate(entry.mtime));
      property(details, t("ws.inspector.field.created"), fmtEntryDate(entry.created));
      property(details, t("ws.inspector.field.owner"), entry.owner);
      property(details, t("ws.inspector.field.group"), entry.group);
      const permissions = fmtEntryPermissions(entry.mode);
      if (permissions) property(details, t("ws.inspector.field.permissions"), permissions + " · " + (entry.mode & 0o7777).toString(8).padStart(3, "0"));
    }
    body.append(details);
    const more = element("button", t("ws.inspector.moreInfo"), "btn small");
    more.type = "button";
    more.onclick = () => { if (!blocked()) showInformation(side); };
    body.append(more);
  }

  function toggle() {
    if (blocked()) return;
    panel.hidden = !panel.hidden;
    toggleButton.setAttribute("aria-expanded", String(!panel.hidden));
    previous = null;
    body.replaceChildren();
    update();
    resize();
    panes[activeSide()].listing.focus();
  }
  toggleButton.addEventListener("click", toggle);
  $("#inspector-close").addEventListener("click", toggle);
  panel.addEventListener("keydown", event => {
    if (event.key === "Escape") {
      event.preventDefault();
      toggle();
    }
  });
  return { update, toggle, refresh() { previous = null; update(); } };
}
