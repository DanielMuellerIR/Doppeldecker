import { createConnectionOrder } from "./connection-order.js";
import { confirmModal } from "./modal.js";
import { openMenu } from "./context-menu.js";
import {
  disconnectProfile as disconnectRemoteProfile,
  listProfiles,
  removeProfile as removeRemoteProfile,
  saveProfile,
} from "./connection-profile-api.js";
import { t } from "./i18n.js";
import { invoke } from "./tauri-api.js";
import { $, escapeHtml } from "./ui-utils.js";

export const PROTOCOLS = ["sftp", "ftps", "webdav", "smb"];

const PROTOCOL_LABELS = {
  sftp: "SFTP",
  ftps: "FTP / FTPS",
  webdav: "WebDAV",
  smb: "SMB",
};

function protocolSecretNote(protocol) {
  return protocol === "sftp"
    ? t("tools.connections.secretNoteSftp")
    : t("tools.connections.secretNoteOther");
}

export function fingerprint(bytes) {
  return `SHA256:${btoa(String.fromCharCode(...bytes)).replace(/=+$/, "")}`;
}

function ftpDisplay(connection) {
  if (connection.transport_security === "plaintext") {
    return {
      label: "FTP",
      detail: t("tools.connections.ftpPlainDetail"),
      warning: true,
    };
  }
  if (connection.certificate_policy === "unverified_certificate") {
    return {
      label: "FTPS",
      detail: t("tools.connections.ftpsUnverifiedDetail"),
      warning: true,
    };
  }
  return {
    label: "FTPS",
    detail: "TLS",
    warning: false,
  };
}

/** Hält ausschließlich die geheimnisfreien Profil-DTOs und deren Seitenleisten-
 * Bedienung. Passwörter bleiben in den nativen Editor-Commands und im Schlüsselbund.
 * Alle Protokolle teilen sich eine Liste; das Protokoll ist am Icon erkennbar. */
export function createConnectionsUi({
  activeSide,
  disablePane,
  invalidateProfileTabs,
  panes,
  setPaneLocation,
  showError,
  updateProfileName,
}) {
  const profiles = { sftp: [], ftps: [], webdav: [], smb: [] };
  const order = createConnectionOrder({ list: $("#connection-list"), redraw: render });
  let openProfileEditor = null;
  // Während ein Profilereignis den aktuellen Backendstand nachliest, darf weder
  // die alte Seitenleistenzeile noch ein Favorit dessen überholte Revision öffnen.
  // Das Token verhindert, dass zwei überlappende Ereignisse einander zu früh
  // wieder freigeben.
  const pendingProfileReads = new Map();
  let profileReadSequence = 0;
  // Jeder Profilabruf erhält pro Protokoll eine monotone Generation. Damit kann
  // weder ein langsamer älterer Event-Readback noch ein vor einem Save gestarteter
  // Startup-Abruf einen bereits sichtbaren neueren Profilstand zurückschreiben.
  const profileLoadSequences = Object.fromEntries(PROTOCOLS.map(protocol => [protocol, 0]));
  // Der zuletzt gestartete Profilabruf je Protokoll. Wer seinen eigenen Abruf
  // verworfen bekommen hat, muss auf diesen hier warten, bevor er eine gesperrte
  // Profilzeile wieder freigibt — sonst wäre sie mit der alten Liste bedienbar.
  const latestProfileLoads = Object.fromEntries(PROTOCOLS.map(protocol => [protocol, null]));

  function invalidateProfileLoads(protocol) {
    profileLoadSequences[protocol] += 1;
    return profileLoadSequences[protocol];
  }

  // Wartet, bis der aktuell jüngste Profilabruf dieses Protokolls fertig ist.
  // Startet währenddessen ein noch neuerer, wird auch auf diesen gewartet.
  async function awaitLatestProfileLoad(protocol) {
    let pending = latestProfileLoads[protocol];
    while (pending) {
      // Ein Fehler des fremden Abrufs ist dort schon gemeldet worden. Hier darf er
      // nur das Warten beenden, nicht den eigenen Fehlerweg überschreiben.
      await pending.catch(() => {});
      if (latestProfileLoads[protocol] === pending) return;
      pending = latestProfileLoads[protocol];
    }
  }

  // Lebende Backend-Sitzungen (`protokoll:id`). Sichtbar gemacht über den
  // Eject-Knopf: Er erscheint genau dann, wenn eine Sitzung wirklich offen ist —
  // auch wenn beide Panes längst wieder lokal unterwegs sind.
  let activeConnections = new Set();
  let activeKey = null;
  let refreshingActive = false;
  let refreshQueued = false;

  async function refreshActive() {
    // Kein Verwerfen paralleler Anfragen: Während ein Abruf läuft, wird ein
    // weiterer Wunsch gemerkt und danach nachgeholt — sonst bliebe der Status
    // stehen, wenn das Listing schneller fertig ist als der erste Abruf.
    if (refreshingActive) {
      refreshQueued = true;
      return;
    }
    refreshingActive = true;
    try {
      const list = await invoke("list_active_connections");
      const key = list.map(c => `${c.protocol}:${c.profile_id}`).sort().join("|");
      if (key !== activeKey) {
        activeKey = key;
        activeConnections = new Set(key ? key.split("|") : []);
        render();
      }
    } catch (_) {
      // Ohne Statusantwort bleibt die letzte bekannte Anzeige stehen.
    } finally {
      refreshingActive = false;
      if (refreshQueued) {
        refreshQueued = false;
        refreshActive();
      }
    }
  }

  async function load(protocol) {
    const token = invalidateProfileLoads(protocol);
    const running = (async () => {
      try {
        const loaded = await listProfiles(protocol);
        if (profileLoadSequences[protocol] !== token) return;
        profiles[protocol] = loaded;
      } catch (error) {
        if (profileLoadSequences[protocol] !== token) return;
        profiles[protocol] = [];
        showError(t("tools.connections.loadErrorTitle", { protocol: PROTOCOL_LABELS[protocol] }), error);
      }
      render();
    })();
    latestProfileLoads[protocol] = running;
    return running;
  }

  async function loadAll() {
    for (const protocol of PROTOCOLS) await load(protocol);
  }

  function stableConnection(value) {
    if (Array.isArray(value)) return value.map(stableConnection);
    if (!value || typeof value !== "object") return value;
    return Object.fromEntries(
      Object.entries(value)
        .filter(([key, field]) => key !== "alternate_hosts" || field?.length)
        .sort(([left], [right]) => left.localeCompare(right))
        .map(([key, field]) => [key, stableConnection(field)]),
    );
  }

  function disableProfilePanes(protocol, profileId) {
    invalidateProfileTabs(protocol, profileId);
    const affectedSides = ["left", "right"].filter(
      side => panes[side].provider === protocol && panes[side].profileId === profileId,
    );
    // Zuerst synchron leeren: Zwischen Sitzungstrennung und langsamem
    // `default_dirs` darf keine alte Remote-Zeile mehr bedienbar sein.
    for (const side of affectedSides) disablePane(side);
    return affectedSides.map(side => ({ side, generation: panes[side].loadSeq }));
  }

  async function moveDisabledPanesToDefaults(affected) {
    if (!affected.length) return;
    const defaults = await invoke("default_dirs");
    await Promise.all(affected.map(({ side, generation }) => {
      const pane = panes[side];
      // Ein Klick auf ein Profil während des Default-Abrufs ist eine neuere
      // Navigation. Der alte Rückfall darf diesen Endpunkt nicht auf lokal setzen.
      if (pane.loadSeq !== generation
        || pane.provider !== "local"
        || pane.profileId !== null
        || pane.path !== "") {
        return Promise.resolve();
      }
      return setPaneLocation(side, { provider: "local", path: defaults[side] });
    }));
  }

  /** @param {import("./connection-profile-api.js").SaveProfileArgs} args */
  async function save(...args) {
    const [protocol, profile] = args;
    const previous = profiles[protocol].find(candidate => candidate.id === profile.id);
    // Profil und optionaler neuer Schlüsselbundwert gehen in denselben Command.
    // Nur das Backend kann beide Speicherwirkungen gemeinsam zurücksetzen.
    let savedProfiles;
    try {
      savedProfiles = await saveProfile(...args);
    } catch (error) {
      if (previous && error?.code === "outcome_unclear") {
        // Der atomare Rename kann bereits sichtbar sein, obwohl das abschließende
        // Verzeichnis-fsync fehlschlug. Die alte Dateiliste darf dann keinesfalls
        // unter dem möglicherweise neuen Endpunkt bedienbar bleiben.
        const affected = disableProfilePanes(protocol, profile.id);
        // Der Originalfehler wird sofort weitergereicht. Ein langsamer oder selbst
        // fehlschlagender Default-Abruf darf ihn weder verzögern noch ersetzen.
        void moveDisabledPanesToDefaults(affected).catch(() => {});
      }
      throw error;
    }
    const saved = savedProfiles.find(candidate => candidate.id === profile.id);
    // Das Backend gibt einem echten Secretwechsel absichtlich einen frischen
    // Schlüsselbundverweis. Deshalb muss der Vergleich den zurückgegebenen,
    // tatsächlich gespeicherten Datensatz verwenden — nicht nur das eingereichte
    // Profil mit der alten Referenz.
    const connectionChanged = previous && saved
      && JSON.stringify(stableConnection(previous.connection))
        !== JSON.stringify(stableConnection(saved.connection));
    invalidateProfileLoads(protocol);
    profiles[protocol] = savedProfiles;
    if (previous && connectionChanged) {
      // Das Backend verwirft beim Speichern die gecachte Sitzung. Eine Pane darf
      // danach niemals die alte Dateiliste unter der geänderten Verbindung zeigen:
      // Nutzer-/Root-/Pin-Änderungen könnten sonst auf einen anderen Endpunkt wirken.
      const affected = disableProfilePanes(protocol, profile.id);
      // Der Profilsave ist an dieser Stelle bereits vollständig erfolgreich. Der
      // anschließende Pane-Rückfall ist nur eine UI-Nachwirkung: Sein Fehler darf
      // den Editor nicht erneut in den Secret-Save-Fehlerpfad schicken.
      void moveDisabledPanesToDefaults(affected).catch(error => {
        showError(t("tools.connections.fallbackErrorTitle"), error);
      });
    } else if (previous) {
      updateProfileName(protocol, profile.id, profile.name);
    } else if (saved) {
      order.reveal(`${protocol}:${saved.id}`);
    }
    render();
    return profiles[protocol];
  }

  function render() {
    const list = $("#connection-list");
    if (!list) return;
    const focused = document.activeElement?.closest(".connection-item button");
    const focusRow = focused?.closest(".connection-item");
    const toggleFocused = document.activeElement?.matches(".connections-more");
    const entries = PROTOCOLS.flatMap(
      protocol => profiles[protocol]
        .filter(profile => !pendingProfileReads.has(`${protocol}:${profile.id}`))
        .map(profile => ({ protocol, profile, key: `${protocol}:${profile.id}` })),
    );
    const { rows, pinned, toggle } = order.view(entries, key =>
      activeConnections.has(key) || [panes.left, panes.right].some(pane => `${pane.provider}:${pane.profileId}` === key));
    list.innerHTML = rows.length
      ? rows.map(({ protocol, profile, key }) => profileRow(protocol, profile, pinned.has(key))).join("") + toggle
      : `<li class="connection-empty">${escapeHtml(t("tools.connections.empty"))}</li>`;
    if (toggleFocused) (list.querySelector(".connections-more") || list.querySelector(".connection-open") || $("#conn-add")).focus();
    if (focusRow) {
      const replacement = [...list.children].find(row => row.dataset.protocol === focusRow.dataset.protocol
        && row.dataset.id === focusRow.dataset.id);
      const selector = ["[data-eject]", "[data-edit]", "[data-remove]"].find(item => focused.matches(item));
      const action = selector && replacement?.querySelector(selector);
      (action || replacement?.querySelector(".connection-open") || list.querySelector(".connections-more") || $("#conn-add")).focus({ preventScroll: true });
    }
    // Fire-and-forget: Der Sitzungsstatus zieht asynchron nach und rendert nur
    // bei tatsächlicher Änderung erneut (Schlüsselvergleich verhindert Schleifen).
    refreshActive();
  }

  function focusProfiles() {
    ($("#connection-list .connection-open") || $("#conn-add")).focus();
  }

  function profileRow(protocol, profile, pinned) {
    const active = [panes.left, panes.right].some(
      pane => pane.provider === protocol && pane.profileId === profile.id,
    );
    const connection = profile.connection;
    const ftp = protocol === "ftps" ? ftpDisplay(connection) : null;
    const protocolLabel = ftp?.label || PROTOCOL_LABELS[protocol];
    const host = protocol === "webdav"
      ? connection.origin.replace(/^https?:\/\//, "")
      : protocol === "smb"
        ? `${connection.host}/${connection.share}`
        : connection.host;
    const title = protocol === "webdav"
      ? `${PROTOCOL_LABELS[protocol]} · ${connection.origin}${connection.requested_root}`
      : protocol === "smb"
        ? `${PROTOCOL_LABELS[protocol]} · ${connection.username}@${connection.host}/${connection.share}`
        : `${protocolLabel} · ${connection.username}@${connection.host}:${connection.port}`;
    const connected = activeConnections.has(`${protocol}:${profile.id}`);
    const openAria = pinned
      ? t("tools.connections.openPinnedAria", { name: profile.name })
      : t("tools.connections.openAria", { name: profile.name });
    return `<li class="connection-item${active ? " active" : ""}${ftp?.warning ? " security-warning" : ""}" data-protocol="${protocol}" data-id="${escapeHtml(profile.id)}" title="${escapeHtml(t("tools.connections.itemTitle", { title }))}">
      <button class="connection-open" type="button" aria-label="${escapeHtml(openAria)}" aria-keyshortcuts="Alt+ArrowUp Alt+ArrowDown Shift+F10">
        <span class="side-icon ${protocol}" aria-hidden="true"></span>
        <span class="connection-name">${pinned ? '<span class="connection-pin" aria-hidden="true">★</span> ' : ""}${escapeHtml(profile.name)}<small class="connection-host">${escapeHtml(protocolLabel)}${ftp ? ` · ${escapeHtml(ftp.detail)}` : ""} · ${escapeHtml(host)}</small></span>
      </button>
      ${connected ? `<button class="conn-eject icon-btn" data-eject="${escapeHtml(profile.id)}" title="${escapeHtml(t("tools.connections.disconnect"))}">⏏</button>` : ""}
      <button class="conn-edit icon-btn" data-edit="${escapeHtml(profile.id)}" title="${escapeHtml(t("tools.connections.editProfile"))}" aria-label="${escapeHtml(t("tools.connections.editProfile"))}">✎</button>
      <button class="fav-del icon-btn" data-remove="${escapeHtml(profile.id)}" title="${escapeHtml(t("tools.connections.removeProfileTitle"))}">×</button>
    </li>`;
  }

  function wire({ openPicker, editProfile, openQuarantine, openQueue }) {
    openProfileEditor = editProfile;
    $("#conn-add").addEventListener("click", openPicker);
    $("#connection-list").addEventListener("click", handleClick);
    $("#connection-list").addEventListener("contextmenu", handleContextMenu);
    order.wire(handleContextMenu);
    $("#btn-quarantine").addEventListener("click", openQuarantine);
    $("#btn-queue").addEventListener("click", openQueue);
  }

  function findProfile(protocol, id) {
    if (pendingProfileReads.has(`${protocol}:${id}`)) return undefined;
    return profiles[protocol].find(candidate => candidate.id === id);
  }

  function editProfile(protocol, profile) {
    if (profile && openProfileEditor) openProfileEditor(protocol, profile);
  }

  async function openProfile(protocol, profile, side, { keyboard = false } = {}) {
    if (!profile) return;
    const ftp = protocol === "ftps" ? ftpDisplay(profile.connection) : null;
    const securityStatus = ftp?.label === "FTP"
      ? "plaintext"
      : profile.connection.certificate_policy === "unverified_certificate"
        ? "tls_identity_unverified"
        : null;
    const loaded = await setPaneLocation(side, {
      provider: protocol,
      profileId: profile.id,
      profileRevision: profile.revision,
      profileName: profile.name,
      securityStatus,
      path: "/",
    });
    if (!keyboard || !loaded || activeSide() !== side) return;
    const focused = document.activeElement;
    const row = focused?.closest(".connection-item");
    // Leitet nur den Fokus des auslösenden Knopfs weiter. Eine zwischenzeitlich
    // fokussierte Aktion soll bei einer langsamen Verbindung bedienbar bleiben.
    if (focused?.matches(".connection-open") && row?.dataset.protocol === protocol && row.dataset.id === profile.id) {
      panes[side].listing.focus();
    }
  }

  /**
   * @param {import("./provider-command-names.js").RemoteProvider} protocol
   * @param {string} id
   */
  async function disconnectProfile(protocol, id) {
    try {
      // Trennen ist gefahrlos reversibel: Der nächste Klick auf das Profil baut
      // die Sitzung lazy wieder auf. Panes, die das Profil noch zeigen, kehren
      // zu ihrem lokalen Standardordner zurück.
      const profile = findProfile(protocol, id);
      await disconnectRemoteProfile(protocol, id, profile?.revision);
      const affected = disableProfilePanes(protocol, id);
      await moveDisabledPanesToDefaults(affected);
      activeKey = null; // Statusabgleich erzwingen, auch ohne Set-Änderung von außen.
      await refreshActive();
    } catch (error) {
      showError(t("tools.connections.disconnectErrorTitle", { protocol: PROTOCOL_LABELS[protocol] }), error);
    }
  }

  function profileLocation(protocol, id) {
    if (pendingProfileReads.has(`${protocol}:${id}`)) {
      return { unavailable: true };
    }
    const profile = findProfile(protocol, id);
    if (!profile) return null;
    const ftp = protocol === "ftps" ? ftpDisplay(profile.connection) : null;
    return {
      provider: protocol,
      profileId: profile.id,
      profileRevision: profile.revision,
      profileName: profile.name,
      connectionHost: profile.connection.host,
      connectionPort: profile.connection.port,
      connectionOrigin: profile.connection.origin,
      connectionRoot: profile.connection.requested_root,
      connectionShare: profile.connection.share,
      securityStatus: ftp?.label === "FTP"
        ? "plaintext"
        : profile.connection.certificate_policy === "unverified_certificate"
          ? "tls_identity_unverified"
          : null,
    };
  }

  async function handleConnectionUpdate(update) {
    const matching = [panes.left, panes.right].filter(
      pane => pane.provider === update?.protocol && pane.profileId === update?.profileId,
    );
    const invalidates = update?.change !== "connected"
      || matching.some(pane => pane.profileRevision !== update?.revision);
    const profileKey = `${update?.protocol}:${update?.profileId}`;
    const readToken = invalidates ? ++profileReadSequence : null;
    if (readToken !== null) pendingProfileReads.set(profileKey, readToken);
    let affected = [];
    try {
      if (readToken !== null) {
        // Die alte Profilzeile wird ohne Await unbedienbar, bevor das erste
        // Protokoll-Listing oder ein Defaultordner gelesen wird.
        render();
      }
      affected = invalidates
        ? disableProfilePanes(update.protocol, update.profileId)
        : [];
      await loadAll();
      await moveDisabledPanesToDefaults(affected);
      activeKey = null;
      await refreshActive();
    } catch (error) {
      // Die Pane ist bereits synchron wirkungslos. Ein fehlgeschlagener lokaler
      // Rückfall darf weder die alte Remote-Liste wiederbeleben noch als
      // unbehandelte Event-Promise verschwinden.
      showError(t("tools.connections.updateStatusErrorTitle"), error);
    } finally {
      try {
        if (readToken !== null && pendingProfileReads.get(profileKey) === readToken) {
          // Ein neuerer Abruf desselben Protokolls — etwa durch ein `connected`-
          // Ereignis oder ein Ereignis für ein anderes Profil — verwirft den eigenen
          // Abruf. Dann steht in `profiles` noch die alte Liste. Würde die Sperre
          // schon jetzt fallen, wäre die überholte Profilzeile samt Favoriten wieder
          // bedienbar und arbeitete mit der alten Revision weiter, bis das Backend
          // sie als `plan_drift` abweist. Also erst den jüngsten Abruf abwarten.
          await awaitLatestProfileLoad(update?.protocol);
        }
      } catch (error) {
        showError(t("tools.connections.finishStatusErrorTitle"), error);
      } finally {
        if (readToken !== null && pendingProfileReads.get(profileKey) === readToken) {
          pendingProfileReads.delete(profileKey);
          render();
        }
      }
    }
  }

  async function removeProfile(protocol, profile) {
    if (!profile) return;
    const confirmed = await confirmModal(
      t("tools.connections.removeModalTitle", { protocol: PROTOCOL_LABELS[protocol] }),
      t("tools.connections.removeConfirm", {
        name: `<b>${escapeHtml(profile.name)}</b>`,
        note: escapeHtml(protocolSecretNote(protocol)),
      }),
    );
    if (!confirmed) return;
    try {
      const removedProfiles = await removeRemoteProfile(protocol, {
        profileId: profile.id,
        profileRevision: profile.revision,
      });
      invalidateProfileLoads(protocol);
      profiles[protocol] = removedProfiles;
      order.forget(`${protocol}:${profile.id}`);
      const affected = disableProfilePanes(protocol, profile.id);
      await moveDisabledPanesToDefaults(affected);
      render();
    } catch (error) {
      if (error?.code === "outcome_unclear") {
        const affected = disableProfilePanes(protocol, profile.id);
        void moveDisabledPanesToDefaults(affected).catch(() => {});
      }
      showError(t("tools.connections.removeErrorTitle", { protocol: PROTOCOL_LABELS[protocol] }), error);
    }
  }

  function handleContextMenu(event, keyboard = false) {
    const item = event.target.closest(".connection-item");
    if (!item) return;
    event.preventDefault();
    const protocol = item.dataset.protocol;
    const profile = findProfile(protocol, item.dataset.id);
    if (!profile) return;
    const side = activeSide();
    const otherSide = side === "left" ? "right" : "left";
    const connected = activeConnections.has(`${protocol}:${profile.id}`);
    const items = [
      {
        label: t("tools.connections.openActivePane"),
        action: () => openProfile(protocol, profile, side),
      },
      {
        label: t("tools.connections.openOtherPane"),
        action: () => openProfile(protocol, profile, otherSide),
      },
      { separator: true },
      ...order.actions(`${protocol}:${profile.id}`),
      { separator: true },
      { label: t("tools.connections.edit"), action: () => editProfile(protocol, profile) },
    ];
    if (connected) {
      items.push({
        label: t("tools.connections.disconnect"),
        action: () => disconnectProfile(protocol, profile.id),
      });
    }
    items.push({
      label: t("tools.connections.removeAction"),
      action: () => removeProfile(protocol, profile),
    });
    openMenu({
      keyboard,
      x: keyboard ? item.getBoundingClientRect().left : event.clientX,
      y: keyboard ? item.getBoundingClientRect().bottom : event.clientY,
      ariaLabel: t("tools.connections.menuAria"),
      focusTarget: keyboard ? () => {
        const list = $("#connection-list");
        const row = [...list.children].find(entry => entry.dataset.protocol === protocol && entry.dataset.id === profile.id);
        return row?.querySelector(".connection-open") || list.querySelector(".connections-more") || $("#conn-add");
      } : null,
      items,
    });
  }

  async function handleClick(event) {
    const item = event.target.closest(".connection-item");
    if (!item) return;
    const protocol = item.dataset.protocol;
    const ejectButton = event.target.closest("[data-eject]");
    if (ejectButton) {
      event.stopPropagation();
      await disconnectProfile(protocol, ejectButton.dataset.eject);
      return;
    }
    const editButton = event.target.closest("[data-edit]");
    if (editButton) {
      event.stopPropagation();
      editProfile(protocol, findProfile(protocol, editButton.dataset.edit));
      return;
    }
    const removeButton = event.target.closest("[data-remove]");
    if (removeButton) {
      event.stopPropagation();
      await removeProfile(protocol, findProfile(protocol, removeButton.dataset.remove));
      return;
    }
    await openProfile(protocol, findProfile(protocol, item.dataset.id), activeSide(), {
      keyboard: event.detail === 0 && Boolean(event.target.closest(".connection-open")),
    });
  }

  return { focusProfiles, handleConnectionUpdate, loadAll, profileLocation, render, save, wire };
}
