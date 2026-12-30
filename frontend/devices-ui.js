import { t } from "./i18n.js";
import { invoke } from "./tauri-api.js";
import { $, escapeHtml, fmtEntrySize, pathWithin } from "./ui-utils.js";

/** @typedef {import("./system-mount-wire.js").SystemMountWire} SystemMountWire */

function kindLabel(kind) {
  if (kind === "internal") return t("ws.devices.kind.internal");
  if (kind === "external") return t("ws.devices.kind.external");
  if (kind === "network") return t("ws.devices.kind.network");
  return t("ws.devices.kind.volume");
}

/** Seitenleistenansicht der vom Core frisch erkannten Mounts. Die opaque ID ist die
 * einzige Auswurf-Eingabe; Pfad und Anzeigename dienen ausschließlich Navigation
 * beziehungsweise Erklärung und können keinen Systembefehl frei zusammensetzen. */
export function createDevicesUi({ activeSide, disablePane, panes, setPaneLocation, showDock, showError, onSpaceChanged = () => {} }) {
  /** @type {SystemMountWire[]} */
  let mounts = [];
  let loadGeneration = 0;

  /** @param {string} selector @param {SystemMountWire[]} visibleMounts @param {string} emptyText */
  function renderMountList(selector, visibleMounts, emptyText) {
    const list = $(selector);
    if (!list) return;
    if (!visibleMounts.length) {
      list.innerHTML = `<li class="device-empty">${escapeHtml(emptyText)}</li>`;
      return;
    }
    list.innerHTML = visibleMounts.map((mount) => {
      const pathTitle = mount.path ? ` · ${mount.path}` : ` · ${t("ws.devices.pathUnavailable")}`;
      const capacity = mount.space_error
        ? escapeHtml(t("ws.devices.spaceUnavailable"))
        : mount.total_bytes > 0
          ? escapeHtml(t("ws.devices.capacityFreeOf", { available: "\u0001", total: "\u0002" }))
            .replace("\u0001", `<span>${escapeHtml(fmtEntrySize(mount.available_bytes))}</span>`)
            .replace("\u0002", `<span>${escapeHtml(fmtEntrySize(mount.total_bytes))}</span>`)
          : escapeHtml(t("ws.devices.spaceUnknown"));
      const spaceErrorTitle = mount.space_error ? ` · ${mount.space_error.message}` : "";
      const disabled = mount.path ? "" : " path-unavailable";
      return `<li class="device-item${disabled}" data-mount-id="${escapeHtml(mount.id)}"
        title="${escapeHtml(`${kindLabel(mount.kind)} · ${mount.filesystem}${pathTitle}${spaceErrorTitle}`)}">
        <span class="side-icon device-${escapeHtml(mount.kind)}" aria-hidden="true"></span>
        <span class="device-name">${escapeHtml(mount.name)}
          <small class="device-space">${capacity}</small>
        </span>
        ${mount.ejectable
          ? `<button class="device-eject icon-btn" type="button" data-eject-mount="${escapeHtml(mount.id)}" aria-label="${escapeHtml(t("ws.devices.ejectAction", { name: mount.name }))}" title="${escapeHtml(t("ws.devices.ejectTitle"))}">⏏</button>`
          : ""}
      </li>`;
    }).join("");
  }

  function render() {
    renderMountList(
      "#device-list",
      mounts.filter(mount => mount.kind !== "network"),
      t("ws.devices.emptyVolumes"),
    );
    renderMountList(
      "#share-list",
      mounts.filter(mount => mount.kind === "network"),
      t("ws.devices.emptyShares"),
    );
    onSpaceChanged();
  }

  function spaceForPane(pane) {
    if (pane.provider !== "local" || !pane.path) return null;
    // Ein spezifischer fehlerhafter Mount darf nicht durch den plausibel
    // wirkenden Speicherwert seines Elternvolumes ersetzt werden.
    let match = null;
    for (const mount of mounts) {
      if (mount.path && pathWithin(pane.path, mount.path)
        && (!match || mount.path.length > match.path.length)) match = mount;
    }
    return match && !match.space_error && match.total_bytes > 0
      && Number.isFinite(match.available_bytes) && match.available_bytes >= 0 ? match : null;
  }

  async function load({ silent = false } = {}) {
    const request = ++loadGeneration;
    try {
      const current = await invoke("list_system_mounts");
      if (request !== loadGeneration) return;
      mounts = current;
      render();
    } catch (error) {
      if (request !== loadGeneration) return;
      mounts = [];
      render();
      if (!silent) showError(t("ws.devices.errorTitle"), error);
    }
  }

  /** @param {SystemMountWire} mount */
  async function eject(mount) {
    try {
      mounts = await invoke("eject_system_mount", { id: mount.id });
    } catch (error) {
      showError(t("ws.devices.ejectAction", { name: mount.name }), error);
      await load({ silent: true });
      return;
    }
    // Ab hier ist das Volume nachweislich ausgehängt. Ein Fehler des Pane-Rückfalls
    // darf deshalb nicht mehr als gescheiterter Auswurf erscheinen — sonst sucht der
    // Nutzer nach einem Volume, das längst weg ist. Dieselbe Trennung macht
    // connections-ui beim Profilsave.
    try {
      // Eine lokale Pane unter dem verschwundenen Mount darf keine alte Liste unter
      // einem nun gewöhnlichen Verzeichnisnamen weiterverwenden. Nach bestätigtem
      // Auswerfen kehrt nur die betroffene Pane zu ihrem lokalen Standard zurück.
      // Erst synchron entwerten: Nach dem Unmount bezeichnet derselbe Pfad
      // möglicherweise einen anderen Bestand. Auch ein fehlgeschlagener oder
      // langsamer Default-Abruf darf die alte Auswahl nicht bedienbar halten.
      const affected = ["left", "right"]
        .filter(side => panes[side].provider === "local" && pathWithin(panes[side].path, mount.path))
        .map(side => {
          disablePane(side);
          return { side, generation: panes[side].loadSeq };
        });
      // Ein schon vorher gestarteter Read oder ein später beantworteter anderer
      // Auswurf kann einen älteren Gesamtbestand liefern. Frisch lesen und dabei
      // alle früheren Anzeigeantworten entwerten; die Panes sind bereits gesperrt.
      await load({ silent: true });
      const defaults = affected.length ? await invoke("default_dirs") : null;
      await Promise.all(affected.map(({ side, generation }) => {
        const pane = panes[side];
        // Eine inzwischen gewählte Navigation besitzt den neueren Token und
        // darf vom verspäteten Rückfall nicht wieder überschrieben werden.
        if (pane.loadSeq !== generation || pane.provider !== "local"
          || pane.profileId !== null || pane.path !== "") return Promise.resolve();
        return setPaneLocation(side, { provider: "local", path: defaults[side] });
      }));
      render();
      showDock(
        `<span class="pill ok">${escapeHtml(t("ws.devices.ejectedPill"))}</span>${escapeHtml(t("ws.devices.ejectedText", { name: mount.name }))}`,
        { closable: true },
      );
    } catch (error) {
      render();
      showError(
        t("ws.devices.ejectedFallbackFailed", { name: mount.name }),
        error,
      );
    }
  }

  function wireMountList(selector) {
    $(selector).addEventListener("click", async (event) => {
      const item = event.target.closest(".device-item");
      if (!item) return;
      const mount = mounts.find(candidate => candidate.id === item.dataset.mountId);
      if (!mount) return;
      const ejectButton = event.target.closest("[data-eject-mount]");
      if (ejectButton) {
        event.stopPropagation();
        ejectButton.disabled = true;
        await eject(mount);
        return;
      }
      if (mount.path) {
        await setPaneLocation(activeSide(), { provider: "local", path: mount.path });
      }
    });
  }

  function wire() {
    wireMountList("#device-list");
    wireMountList("#share-list");
  }

  return { load, render, spaceForPane, wire };
}
