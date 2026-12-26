import { fingerprint } from "./connections-ui.js";
import { t } from "./i18n.js";
import { hideModal, showOwnedModal } from "./modal.js";
import { createSftpEditor } from "./sftp-connection-editor.js";
import { invoke } from "./tauri-api.js";
import { $, errCode, escapeHtml } from "./ui-utils.js";

function editorShell(title, bodyHtml, primaryLabel) {
  let leaseToken = null;
  let body = null;
  let buttons = null;
  let cancel = null;
  let primary = null;
  let requestSequence = 0;
  let irreversible = false;
  const closeCallbacks = [];
  const close = () => {
    // Während Schlüsselbund und Profil gemeinsam gespeichert werden, darf weder
    // Escape noch ein verspäteter Klick den Dialog halb geschlossen zurücklassen.
    if (irreversible || !leaseToken || !hideModal(leaseToken)) return false;
    leaseToken = null;
    requestSequence += 1;
    for (const callback of closeCallbacks) callback();
    if ($("#modal").hidden) $("#modal .modal").classList.remove("quarantine-modal");
    return true;
  };
  const shell = {
    close,
    get primary() { return primary; },
    onClose: callback => closeCallbacks.push(callback),
    query: selector => body?.querySelector(selector) || null,
    beginRequest: () => ({ id: ++requestSequence, token: leaseToken }),
    owns: request => Boolean(
      request
      && request.id === requestSequence
      && request.token === leaseToken
      && body?.isConnected,
    ),
    setEditingDisabled: (disabled) => {
      for (const element of body.querySelectorAll("input, select, button")) {
        element.disabled = disabled;
      }
      primary.disabled = disabled;
    },
    beginIrreversible: () => {
      const request = { id: ++requestSequence, token: leaseToken };
      irreversible = true;
      for (const element of body.querySelectorAll("input, select, button")) {
        element.disabled = true;
      }
      for (const element of buttons.querySelectorAll("button")) element.disabled = true;
      return request;
    },
    endIrreversible: request => {
      if (!shell.owns(request)) return false;
      irreversible = false;
      for (const element of body.querySelectorAll("input, select, button")) {
        element.disabled = false;
      }
      for (const element of buttons.querySelectorAll("button")) element.disabled = false;
      return true;
    },
    show: (setup, focusSelector) => {
      leaseToken = showOwnedModal("connection-editor", token => {
        // Erst der aktivierte Lease darf die gemeinsame Dialoghülle verändern.
        // Alle profilspezifischen Listener entstehen ebenfalls in diesem Schritt.
        leaseToken = token;
        $("#modal .modal").classList.add("quarantine-modal");
        $("#modal-title").textContent = title;
        body = $("#modal-body");
        body.innerHTML = bodyHtml;
        body.onclick = null;
        buttons = $("#modal .modal-buttons");
        buttons.innerHTML = "";
        cancel = document.createElement("button");
        cancel.className = "btn ghost";
        cancel.textContent = t("tools.common.cancel");
        primary = document.createElement("button");
        primary.className = "btn primary";
        primary.textContent = primaryLabel;
        buttons.append(cancel, primary);
        cancel.addEventListener("click", close);
        setup();
        return {
          focusTarget: body.querySelector(focusSelector),
          onEscape: close,
        };
      });
      return leaseToken;
    },
  };
  return shell;
}

function secureSecretControl(editing) {
  return `<div class="native-secret-control wide">
    <span>${escapeHtml(t("tools.connectionForm.password"))}</span>
    <button type="button" class="btn ghost native-secret-button">${escapeHtml(t("tools.connectionForm.secretButton"))}</button>
    <small class="native-secret-status" aria-live="polite">${escapeHtml(editing
      ? t("tools.connectionForm.secretHintEdit")
      : t("tools.connectionForm.secretHintNew"))}</small>
  </div>`;
}

/** Native Verbindungseditoren. Die Weboberfläche erhält niemals den Secretwert:
 * Sie verwaltet nur eine zufällige, fenster- und profilgebundene Backend-Einmal-ID. */
export function createConnectionEditors({
  digestHex,
  reloadProfiles,
  saveProfile,
  showDock,
  showError,
}) {
  /**
   * Liest die Pflichtfelder eines passwortbasierten Verbindungsprofils.
   *
   * Ein neues Profil braucht zusätzlich ein Passwort; bei einem bestehenden genügt
   * der bereits vorhandene Schlüsselbundverweis, denn das Passwort selbst liegt nie
   * im Frontend. `rootLabel` benennt das Rootfeld des jeweiligen Protokolls.
   * Rückgabe `null` bedeutet: Es fehlt etwas und der Nutzer wurde bereits
   * informiert.
   */
  function readPasswordProfileFields({ nameInput, userInput, rootInput, secureSecret }, existing, rootLabel) {
    const name = nameInput.value.trim();
    const username = userInput.value.trim();
    const requestedRoot = rootInput.value.trim();
    const secretId = secureSecret.id();
    if (!name || !username || !requestedRoot || (!secretId && !existing?.password_reference)) {
      showDock(`<span class="pill none">${escapeHtml(t("tools.connectionForm.incompletePill"))}</span>${escapeHtml(t("tools.connectionForm.missingPasswordFields", { rootLabel }))}`, { closable: true });
      return null;
    }
    return { name, username, requestedRoot, secretId };
  }

  /**
   * @param {ReturnType<typeof editorShell>} shell
   * @param {import("./provider-command-names.js").RemoteProvider} protocol
   * @param {string} profileId
   */
  function wireSecureSecret(shell, protocol, profileId) {
    const button = shell.query(".native-secret-button");
    const status = shell.query(".native-secret-status");
    /** @type {string | null} */
    let secretId = null;
    const discard = async () => {
      if (!secretId) return;
      const stale = secretId;
      secretId = null;
      try {
        await invoke("discard_connection_secret", { secretId: stale });
      } catch (error) {
        // Der Save-Command verbraucht die ID atomar mit der Profiltransaktion.
        // `secret_expired` beweist deshalb nur, dass kein Pending-Wert mehr
        // existiert; andere Transportfehler bleiben für den Aufrufer sichtbar.
        if (errCode(error) !== "secret_expired") throw error;
      }
    };
    shell.onClose(() => { void discard().catch(() => {}); });
    button.addEventListener("click", async () => {
      const request = shell.beginRequest();
      shell.setEditingDisabled(true);
      try {
        const captured = await invoke("capture_connection_secret", { protocol, profileId });
        if (!shell.owns(request)) {
          void invoke("discard_connection_secret", { secretId: captured.secretId }).catch(() => {});
          return;
        }
        void discard().catch(() => {});
        secretId = captured.secretId;
        button.textContent = t("tools.connectionForm.secretReplaceButton");
        status.textContent = t("tools.connectionForm.secretPending");
      } catch (error) {
        if (shell.owns(request) && errCode(error) !== "cancelled") {
          showError(t("tools.connectionForm.secretCaptureErrorTitle"), error);
        }
      } finally {
        if (shell.owns(request)) shell.setEditingDisabled(false);
      }
    });
    return {
      discard,
      id: () => secretId,
      markConsumed: () => { secretId = null; },
    };
  }

  async function discardAfterSaveFailure(secureSecret, error) {
    if (errCode(error) === "busy") return;
    try {
      await secureSecret.discard();
    } catch (_) {
      // Der ursprüngliche Savefehler bleibt die Hauptmeldung. Der Backend-Speicher
      // besitzt zusätzlich einen Ablauf-Task; dieser feste Hinweis vermeidet rohe
      // Fehlerdetails und macht den verzögerten Recoveryweg trotzdem sichtbar.
      showDock(
        `<span class="pill warn">${escapeHtml(t("tools.connectionForm.secretDiscardPill"))}</span>${escapeHtml(t("tools.connectionForm.secretDiscardBody"))}`,
        { closable: true },
      );
    }
  }

  async function closeAfterOutcomeUnclear(shell, secureSecret, request, title, error) {
    if (errCode(error) !== "outcome_unclear") return false;
    // Der Backend-Command hat die Einmal-ID vor der Profiltransaktion verbraucht.
    // Ein möglicherweise bereits sichtbarer neuer Schlüsselbundverweis darf nie
    // durch einen zweiten Save aus diesem alten Editor zurückgerollt werden.
    secureSecret?.markConsumed();
    if (!shell.endIrreversible(request)) return true;
    shell.close();
    showError(title, error);
    try {
      await reloadProfiles?.();
    } catch (readbackError) {
      showError(t("tools.connectionForm.reloadErrorTitle", { title }), readbackError);
    }
    return true;
  }

  /** Ein „+" für alle Protokolle: Erst die Wahl, dann der jeweilige Editor mit
   * seinem unveränderten Discovery-/Pinning-Ablauf. */
  function openProtocolPicker() {
    const shell = editorShell(
      t("tools.connectionEditors.picker.title"),
      `<div class="protocol-picker">
        <button class="protocol-choice" data-pick="sftp">
          <span class="side-icon sftp" aria-hidden="true"></span>
          <span class="protocol-text"><b>SFTP</b><small>${escapeHtml(t("tools.connectionEditors.picker.sftpDesc"))}</small></span>
        </button>
        <button class="protocol-choice" data-pick="ftps">
          <span class="side-icon ftps" aria-hidden="true"></span>
          <span class="protocol-text"><b>FTP / FTPS</b><small>${escapeHtml(t("tools.connectionEditors.picker.ftpsDesc"))}</small></span>
        </button>
        <button class="protocol-choice" data-pick="webdav">
          <span class="side-icon webdav" aria-hidden="true"></span>
          <span class="protocol-text"><b>WebDAV</b><small>${escapeHtml(t("tools.connectionEditors.picker.webdavDesc"))}</small></span>
        </button>
        <button class="protocol-choice" data-pick="smb">
          <span class="side-icon smb" aria-hidden="true"></span>
          <span class="protocol-text"><b>SMB</b><small>${escapeHtml(t("tools.connectionEditors.picker.smbDesc"))}</small></span>
        </button>
      </div>
      <small class="protocol-note">${escapeHtml(t("tools.connectionEditors.picker.note"))}</small>`,
      "",
    );
    shell.show(() => {
      // Der Picker braucht keinen Primärknopf; die vier Wahlen sind die Aktionen.
      shell.primary.remove();
      const editors = {
        sftp: openSftpEditor,
        ftps: openFtpsEditor,
        webdav: openWebDavEditor,
        smb: openSmbEditor,
      };
      // Listener auf dem frisch erzeugten Container, nicht auf dem persistenten
      // #modal-body: so verschwindet er beim nächsten innerHTML-Tausch von selbst.
      $("#modal-body .protocol-picker").addEventListener("click", (event) => {
        const choice = event.target.closest("[data-pick]");
        if (!choice) return;
        if (!shell.close()) return;
        editors[choice.dataset.pick]();
      });
    }, '#modal-body [data-pick="sftp"]');
  }

  const openSftpEditor = createSftpEditor({
    editorShell,
    secureSecretControl,
    wireSecureSecret,
    saveProfile,
    closeAfterOutcomeUnclear,
    discardAfterSaveFailure,
    showDock,
    showError,
  });

  /** @param {import("./connection-profile-wire.js").VersionedProfileWire<import("./connection-profile-wire.js").FtpsProfileWire> | null} [existingProfile] */
  async function openFtpsEditor(existingProfile = null) {
    const editing = Boolean(existingProfile);
    const editorProfileId = existingProfile?.id || `ftps_${crypto.randomUUID().replaceAll("-", "")}`;
    const existing = existingProfile?.connection || null;
    const shell = editorShell(
      editing ? t("tools.connectionEditors.ftps.editTitle") : t("tools.connectionEditors.ftps.addTitle"),
      `<div class="connection-form">
        <label class="wide">${escapeHtml(t("tools.connectionForm.displayName"))}<input id="ftps-name" autocomplete="off" /></label>
        <label>${escapeHtml(t("tools.connectionForm.host"))}<input id="ftps-host" autocomplete="off" /></label>
        <label>${escapeHtml(t("tools.connectionForm.port"))}<input id="ftps-port" type="number" min="1" max="65535" value="21" /></label>
        <label>${escapeHtml(t("tools.connectionForm.username"))}<input id="ftps-user" autocomplete="username" /></label>
        <label>${escapeHtml(t("tools.connectionForm.serverRoot"))}<input id="ftps-root" value="/" autocomplete="off" /></label>
        <label class="wide">${escapeHtml(t("tools.connectionEditors.ftps.transport"))}<select id="ftps-transport">
          <option value="explicit_tls">${escapeHtml(t("tools.connectionEditors.ftps.transportTls"))}</option>
          <option value="plaintext">${escapeHtml(t("tools.connectionEditors.ftps.transportPlain"))}</option>
        </select></label>
        <label class="wide" id="ftps-policy-row">${escapeHtml(t("tools.connectionEditors.ftps.certPolicy"))}<select id="ftps-policy">
          <option value="web_pki">${escapeHtml(t("tools.connectionEditors.ftps.policyWebPki"))}</option>
          <option value="web_pki_and_pin">${escapeHtml(t("tools.connectionEditors.ftps.policyWebPkiAndPin"))}</option>
          <option value="pinned_certificate">${escapeHtml(t("tools.connectionEditors.ftps.policyPinned"))}</option>
          <option value="unverified_certificate">${escapeHtml(t("tools.connectionEditors.ftps.policyUnverified"))}</option>
        </select><small>${escapeHtml(t("tools.connectionEditors.ftps.policyHint"))}</small></label>
        ${secureSecretControl(editing)}
        <button type="button" class="btn ghost wide" id="ftps-refresh-certificate" hidden>${escapeHtml(t("tools.connectionEditors.ftps.refreshCert"))}</button>
        <div class="real-warning wide" id="ftps-certificate">${escapeHtml(t("tools.connectionEditors.ftps.certInitial"))}</div>
      </div>`,
      t("tools.connectionEditors.ftps.verifyAndSave"),
    );
    shell.show(() => {
    const nameInput = shell.query("#ftps-name");
    const hostInput = shell.query("#ftps-host");
    if (!(hostInput instanceof HTMLInputElement)) throw new Error(t("tools.connectionEditors.ftps.missingHostInput"));
    const portInput = shell.query("#ftps-port");
    const userInput = shell.query("#ftps-user");
    const rootInput = shell.query("#ftps-root");
    const secureSecret = wireSecureSecret(shell, "ftps", editorProfileId);
    const policyRow = shell.query("#ftps-policy-row");
    if (editing) {
      nameInput.value = existingProfile.name;
      hostInput.value = existing.host;
      portInput.value = String(existing.port);
      userInput.value = existing.username;
      rootInput.value = existing.requested_root;
      shell.query("#ftps-transport").value = existing.transport_security || "explicit_tls";
      if (existing.certificate_policy) {
        shell.query("#ftps-policy").value = existing.certificate_policy;
      }
    }
    const originalTransport = existing?.transport_security || "explicit_tls";
    const originalEndpoint = existing ? `${existing.host}\n${existing.port}` : null;
    const originalPin = originalTransport === "explicit_tls"
      ? (existing?.certificate || null)
      : null;
    let pin = originalPin;
    let pinEndpoint = originalPin ? originalEndpoint : null;
    const transport = shell.query("#ftps-transport");
    const policy = shell.query("#ftps-policy");
    const certificateNote = shell.query("#ftps-certificate");
    const refreshCertificate = shell.query("#ftps-refresh-certificate");
    let replacedPin = null;
    const endpoint = () => `${hostInput.value.trim()}\n${Number(portInput.value)}\n${transport.value}`;
    const originalIdentityEndpoint = originalPin ? `${originalEndpoint}\n${originalTransport}` : null;
    if (originalPin) pinEndpoint = originalIdentityEndpoint;
    const updateTransport = () => {
      const plaintext = transport.value === "plaintext";
      policyRow.hidden = plaintext;
      refreshCertificate.hidden = plaintext || policy.value === "web_pki" || !pin;
      if (plaintext) {
        certificateNote.innerHTML = `<b>${escapeHtml(t("tools.connectionEditors.ftps.plainWarningTitle"))}</b> ${escapeHtml(t("tools.connectionEditors.ftps.plainWarningBody"))}`;
        shell.primary.textContent = editing ? t("tools.connectionForm.saveChanges") : t("tools.connectionEditors.ftps.saveFtpProfile");
        return;
      }
      const selectedEndpoint = endpoint();
      if (selectedEndpoint !== pinEndpoint) {
        pin = selectedEndpoint === originalIdentityEndpoint ? originalPin : null;
        pinEndpoint = pin ? originalIdentityEndpoint : null;
        replacedPin = null;
      }
      if (policy.value === "web_pki") {
        certificateNote.textContent = t("tools.connectionEditors.ftps.webPkiNote");
        shell.primary.textContent = t("tools.connectionEditors.ftps.verifyAndSave");
        return;
      }
      if (pin) {
        certificateNote.innerHTML = replacedPin
          ? `<b>${escapeHtml(t("tools.connectionEditors.ftps.previousFingerprint"))}</b><br><code>${escapeHtml(fingerprint(replacedPin.sha256))}</code><br><b>${escapeHtml(t("tools.connectionEditors.ftps.newFingerprint"))}</b><br><code>${escapeHtml(fingerprint(pin.sha256))}</code><br>${escapeHtml(t("tools.connectionEditors.ftps.compareBeforeSave"))}`
          : `<b>${escapeHtml(t("tools.connectionEditors.ftps.pinnedCertLabel"))}</b><br><code>${escapeHtml(fingerprint(pin.sha256))}</code><br>${escapeHtml(t("tools.connectionEditors.ftps.reDiscoverOnHostPort"))}`;
        shell.primary.textContent = replacedPin
          ? t("tools.connectionEditors.ftps.bindNewCertAndSave")
          : editing ? t("tools.connectionForm.saveChanges") : t("tools.connectionEditors.ftps.saveFtpsProfile");
      } else {
        certificateNote.textContent = t("tools.connectionEditors.ftps.noCertForEndpoint");
        shell.primary.textContent = t("tools.connectionEditors.ftps.discoverCert");
      }
    };
    policy.addEventListener("change", updateTransport);
    transport.addEventListener("change", updateTransport);
    hostInput.addEventListener("input", updateTransport);
    portInput.addEventListener("input", updateTransport);
    const discoverCertificate = async () => {
      const host = hostInput.value.trim();
      const port = Number(portInput.value);
      const requestedEndpoint = endpoint();
      const previousPin = pin;
      const request = shell.beginRequest();
      shell.setEditingDisabled(true);
      try {
        const discoveredPin = await invoke("discover_ftps_certificate", { host, port });
        if (!shell.owns(request) || endpoint() !== requestedEndpoint) return;
        replacedPin = requestedEndpoint === originalIdentityEndpoint ? originalPin : previousPin;
        pin = discoveredPin;
        pinEndpoint = requestedEndpoint;
        updateTransport();
        if (!previousPin) {
          certificateNote.innerHTML = `<b>${escapeHtml(t("tools.connectionEditors.ftps.sha256Label"))}</b><br><code>${escapeHtml(fingerprint(pin.sha256))}</code><br>${escapeHtml(t("tools.connectionEditors.ftps.compareOutside"))}`;
        }
      } catch (error) {
        if (shell.owns(request)) showError(t("tools.connectionEditors.ftps.certErrorTitle"), error);
      } finally {
        if (shell.owns(request)) shell.setEditingDisabled(false);
      }
    };
    refreshCertificate.addEventListener("click", discoverCertificate);
    shell.primary.addEventListener("click", async () => {
      const host = hostInput.value.trim();
      const port = Number(portInput.value);
      if (!host || !port) return showDock(`<span class="pill none">${escapeHtml(t("tools.connectionForm.incompletePill"))}</span>${escapeHtml(t("tools.connectionForm.missingHostPort"))}`, { closable: true });
      updateTransport();
      const plaintext = transport.value === "plaintext";
      if (!plaintext && policy.value === "web_pki") {
        const requestedEndpoint = endpoint();
        const request = shell.beginRequest();
        shell.setEditingDisabled(true);
        try {
          const observed = await invoke("verify_ftps_certificate", { host, port });
          if (!shell.owns(request) || endpoint() !== requestedEndpoint || policy.value !== "web_pki") return;
          certificateNote.innerHTML = `<b>${escapeHtml(t("tools.connectionEditors.ftps.webPkiOkTitle"))}</b><br><code>${escapeHtml(fingerprint(observed.sha256))}</code><br>${escapeHtml(t("tools.connectionEditors.ftps.webPkiNotPinned"))}`;
        } catch (error) {
          if (shell.owns(request)) showError(t("tools.connectionEditors.ftps.certErrorTitle"), error);
          return;
        } finally {
          if (shell.owns(request)) shell.setEditingDisabled(false);
        }
      } else if (!plaintext && !pin) {
        await discoverCertificate();
        return;
      }
      const credentials = readPasswordProfileFields(
        { nameInput, userInput, rootInput, secureSecret },
        existing,
        t("tools.connectionForm.serverRoot"),
      );
      if (!credentials) return;
      const { name, username, requestedRoot, secretId } = credentials;
      const id = editorProfileId;
      const reference = existing?.password_reference || { service: "Doppeldecker", account: id };
      const selectedTransport = plaintext ? "plaintext" : "explicit_tls";
      const selectedPolicy = plaintext ? null : policy.value;
      const profile = {
        id,
        name,
        connection: {
          host,
          alternate_hosts: `${host}\n${port}` === originalEndpoint
            && selectedTransport === originalTransport
            ? (existing?.alternate_hosts || [])
            : [],
          port,
          username,
          requested_root: requestedRoot,
          transport_security: selectedTransport,
          certificate: plaintext || selectedPolicy === "web_pki" ? null : pin,
          certificate_policy: selectedPolicy,
          password_reference: reference,
        },
      };
      const request = shell.beginIrreversible();
      try {
        await saveProfile("ftps", profile, secretId, existingProfile?.revision ?? null);
        if (!shell.owns(request)) return;
        secureSecret.markConsumed();
        shell.endIrreversible(request);
        shell.close();
        if (plaintext) {
          showDock(`<span class="pill update">${escapeHtml(t("tools.connectionEditors.ftps.dockPlainPill"))}</span>${escapeHtml(t("tools.connectionEditors.ftps.dockPlainBody", { name }))}`, { closable: true });
        } else if (selectedPolicy === "web_pki") {
          showDock(`<span class="pill ok">${escapeHtml(editing ? t("tools.connectionEditors.ftps.dockUpdatedPill") : t("tools.connectionEditors.ftps.dockSavedPill"))}</span>${escapeHtml(t("tools.connectionEditors.ftps.dockWebPkiBody", { name }))}`, { closable: true });
        } else if (selectedPolicy === "unverified_certificate") {
          showDock(`<span class="pill update">${escapeHtml(t("tools.connectionEditors.ftps.dockUnverifiedPill"))}</span>${escapeHtml(t("tools.connectionEditors.ftps.dockUnverifiedBody", { name }))}`, { closable: true });
        } else {
          showDock(`<span class="pill ok">${escapeHtml(editing ? t("tools.connectionEditors.ftps.dockUpdatedPill") : t("tools.connectionEditors.ftps.dockSavedPill"))}</span>${escapeHtml(t("tools.connectionEditors.ftps.dockPinnedBody", { name }))}`, { closable: true });
        }
      } catch (error) {
        if (await closeAfterOutcomeUnclear(
          shell, secureSecret, request, t("tools.connectionEditors.ftps.profileErrorTitle"), error,
        )) return;
        await discardAfterSaveFailure(secureSecret, error);
        if (!shell.endIrreversible(request)) return;
        showError(t("tools.connectionEditors.ftps.profileErrorTitle"), error);
      }
    });
    updateTransport();
    }, "#ftps-name");
  }

  /** @param {import("./connection-profile-wire.js").VersionedProfileWire<import("./connection-profile-wire.js").WebDavProfileWire> | null} [existingProfile] */
  async function openWebDavEditor(existingProfile = null, suggested = null) {
    const editing = Boolean(existingProfile);
    const editorProfileId = existingProfile?.id || `webdav_${crypto.randomUUID().replaceAll("-", "")}`;
    const existing = existingProfile?.connection || null;
    const shell = editorShell(
      editing ? t("tools.connectionEditors.webdav.editTitle") : t("tools.connectionEditors.webdav.addTitle"),
      `<div class="connection-form">
        <label class="wide">${escapeHtml(t("tools.connectionForm.displayName"))}<input id="webdav-name" autocomplete="off" /></label>
        <label class="wide">${escapeHtml(t("tools.connectionEditors.webdav.origin"))}<input id="webdav-origin" value="https://" autocomplete="url" /><small>${escapeHtml(t("tools.connectionEditors.webdav.originHint"))}</small></label>
        <label>${escapeHtml(t("tools.connectionForm.username"))}<input id="webdav-user" autocomplete="username" /></label>
        <label>${escapeHtml(t("tools.connectionForm.collectionRoot"))}<input id="webdav-root" value="/" autocomplete="off" /></label>
        <label class="wide">${escapeHtml(t("tools.connectionEditors.ftps.certPolicy"))}<select id="webdav-policy">
          <option value="web_pki_and_pin">${escapeHtml(t("tools.connectionEditors.ftps.policyWebPkiAndPin"))}</option>
          <option value="pinned_certificate">${escapeHtml(t("tools.connectionEditors.ftps.policyPinned"))}</option>
        </select><small>${escapeHtml(t("tools.connectionEditors.webdav.policyHint"))}</small></label>
        ${secureSecretControl(editing)}
        <div class="real-warning wide" id="webdav-certificate">${escapeHtml(t("tools.connectionEditors.webdav.certInitial"))}</div>
      </div>`,
      editing ? t("tools.connectionForm.saveChanges") : t("tools.connectionEditors.ftps.discoverCert"),
    );
    shell.show(() => {
    const nameInput = shell.query("#webdav-name");
    const originInput = shell.query("#webdav-origin");
    if (!(originInput instanceof HTMLInputElement)) throw new Error(t("tools.connectionEditors.webdav.missingOriginInput"));
    const userInput = shell.query("#webdav-user");
    const rootInput = shell.query("#webdav-root");
    const policyInput = shell.query("#webdav-policy");
    const secureSecret = wireSecureSecret(shell, "webdav", editorProfileId);
    if (editing) {
      nameInput.value = existingProfile.name;
      originInput.value = existing.origin;
      userInput.value = existing.username;
      rootInput.value = existing.requested_root;
      policyInput.value = existing.certificate_policy;
    } else if (suggested) {
      const host = suggested.host || "";
      const authority = host.includes(":") ? `[${host}]` : host;
      const port = Number(suggested.port);
      nameInput.value = suggested.name || "";
      originInput.value = `https://${authority}${port && port !== 443 ? `:${port}` : ""}`;
    }
    const originalOrigin = existing?.origin || null;
    const originalPin = existing?.certificate || null;
    let pin = originalPin;
    let pinOrigin = originalPin ? originalOrigin : null;
    const certificateNote = shell.query("#webdav-certificate");
    const updateCertificate = () => {
      const origin = originInput.value.trim();
      if (originalPin && origin === originalOrigin) {
        pin = originalPin;
        pinOrigin = originalOrigin;
      } else if (origin !== pinOrigin) {
        pin = null;
        pinOrigin = null;
      }
      if (pin) {
        certificateNote.innerHTML = `<b>${escapeHtml(t("tools.connectionEditors.ftps.pinnedCertLabel"))}</b><br><code>${escapeHtml(fingerprint(pin.sha256))}</code><br>${escapeHtml(t("tools.connectionEditors.webdav.reDiscoverOnOrigin"))}`;
        shell.primary.textContent = editing ? t("tools.connectionForm.saveChanges") : t("tools.connectionEditors.webdav.bindCertAndSave");
      } else {
        certificateNote.textContent = t("tools.connectionEditors.webdav.noCertForOrigin");
        shell.primary.textContent = t("tools.connectionEditors.ftps.discoverCert");
      }
    };
    originInput.addEventListener("input", updateCertificate);
    updateCertificate();
    shell.primary.addEventListener("click", async () => {
      const origin = originInput.value.trim();
      if (!origin) return showDock(`<span class="pill none">${escapeHtml(t("tools.connectionForm.incompletePill"))}</span>${escapeHtml(t("tools.connectionEditors.webdav.missingOrigin"))}`, { closable: true });
      updateCertificate();
      if (!pin) {
        const requestedOrigin = origin;
        const request = shell.beginRequest();
        shell.setEditingDisabled(true);
        try {
          const discoveredPin = await invoke("discover_webdav_certificate", { origin });
          if (!shell.owns(request) || originInput.value.trim() !== requestedOrigin) return;
          pin = discoveredPin;
          pinOrigin = requestedOrigin;
          certificateNote.innerHTML = `<b>${escapeHtml(t("tools.connectionEditors.webdav.compareFingerprintTitle"))}</b><br><code>${escapeHtml(fingerprint(pin.sha256))}</code><br>${escapeHtml(t("tools.connectionEditors.webdav.bindOnlyIfExpected"))}`;
          shell.primary.textContent = t("tools.connectionEditors.webdav.bindCertAndSave");
        } catch (error) {
          if (!shell.owns(request)) return;
          showError(t("tools.connectionEditors.webdav.certErrorTitle"), error);
        } finally {
          if (shell.owns(request)) {
            shell.setEditingDisabled(false);
          }
        }
        return;
      }
      const credentials = readPasswordProfileFields(
        { nameInput, userInput, rootInput, secureSecret },
        existing,
        t("tools.connectionForm.collectionRoot"),
      );
      if (!credentials) return;
      const { name, username, requestedRoot, secretId } = credentials;
      const id = editorProfileId;
      const reference = existing?.password_reference || { service: "Doppeldecker", account: id };
      const selectedPolicy = policyInput.value;
      const profile = {
        id,
        name,
        connection: {
          origin,
          username,
          requested_root: requestedRoot,
          certificate: pin,
          certificate_policy: selectedPolicy,
          password_reference: reference,
        },
      };
      const request = shell.beginIrreversible();
      try {
        await saveProfile("webdav", profile, secretId, existingProfile?.revision ?? null);
        if (!shell.owns(request)) return;
        secureSecret.markConsumed();
        shell.endIrreversible(request);
        shell.close();
        showDock(`<span class="pill ok">${escapeHtml(editing ? t("tools.connectionEditors.webdav.dockUpdatedPill") : t("tools.connectionEditors.webdav.dockSavedPill"))}</span>${escapeHtml(t("tools.connectionEditors.webdav.dockBody", { name }))}`, { closable: true });
      } catch (error) {
        if (await closeAfterOutcomeUnclear(
          shell, secureSecret, request, t("tools.connectionEditors.webdav.profileErrorTitle"), error,
        )) return;
        await discardAfterSaveFailure(secureSecret, error);
        if (!shell.endIrreversible(request)) return;
        showError(t("tools.connectionEditors.webdav.profileErrorTitle"), error);
      }
    });
    }, "#webdav-name");
  }

  /** @param {import("./connection-profile-wire.js").VersionedProfileWire<import("./connection-profile-wire.js").SmbProfileWire> | null} [existingProfile] */
  async function openSmbEditor(existingProfile = null, suggested = null) {
    const editing = Boolean(existingProfile);
    const editorProfileId = existingProfile?.id || `smb_${crypto.randomUUID().replaceAll("-", "")}`;
    const existing = existingProfile?.connection || null;
    const shell = editorShell(
      editing ? t("tools.connectionEditors.smb.editTitle") : t("tools.connectionEditors.smb.addTitle"),
      `<div class="connection-form">
        <label class="wide">${escapeHtml(t("tools.connectionForm.displayName"))}<input id="smb-name" autocomplete="off" /></label>
        <label>${escapeHtml(t("tools.connectionForm.host"))}<input id="smb-host" autocomplete="off" /></label>
        <label>${escapeHtml(t("tools.connectionForm.port"))}<input id="smb-port" type="number" min="1" max="65535" value="445" /></label>
        <label>${escapeHtml(t("tools.connectionEditors.smb.share"))}<input id="smb-share" autocomplete="off" /></label>
        <label>${escapeHtml(t("tools.connectionForm.serverRoot"))}<input id="smb-root" value="/" autocomplete="off" /></label>
        <label>${escapeHtml(t("tools.connectionForm.username"))}<input id="smb-user" autocomplete="username" /></label>
        <label>${escapeHtml(t("tools.connectionEditors.smb.domain"))}<input id="smb-domain" autocomplete="off" /></label>
        ${secureSecretControl(editing)}
        <div class="real-warning wide" id="smb-identity">${escapeHtml(t("tools.connectionEditors.smb.identityInitial"))}</div>
      </div>`,
      editing ? t("tools.connectionForm.saveChanges") : t("tools.connectionEditors.smb.discoverGuid"),
    );
    shell.show(() => {
    const nameInput = shell.query("#smb-name");
    const hostInput = shell.query("#smb-host");
    if (!(hostInput instanceof HTMLInputElement)) throw new Error(t("tools.connectionEditors.smb.missingHostInput"));
    const portInput = shell.query("#smb-port");
    const shareInput = shell.query("#smb-share");
    const rootInput = shell.query("#smb-root");
    const userInput = shell.query("#smb-user");
    const domainInput = shell.query("#smb-domain");
    const secureSecret = wireSecureSecret(shell, "smb", editorProfileId);
    if (editing) {
      nameInput.value = existingProfile.name;
      hostInput.value = existing.host;
      portInput.value = String(existing.port);
      shareInput.value = existing.share;
      rootInput.value = existing.requested_root;
      userInput.value = existing.username;
      domainInput.value = existing.domain;
    } else if (suggested) {
      nameInput.value = suggested.name || "";
      hostInput.value = suggested.host || "";
      portInput.value = String(suggested.port || 445);
    }
    const originalEndpoint = existing ? `${existing.host}\n${existing.port}` : null;
    const originalGuid = existing?.server_guid || null;
    let discovery = originalGuid ? { server_guid: originalGuid } : null;
    let discoveryEndpoint = originalGuid ? originalEndpoint : null;
    const endpoint = () => `${hostInput.value.trim()}\n${Number(portInput.value)}`;
    const identityNote = shell.query("#smb-identity");
    const updateIdentity = () => {
      const selectedEndpoint = endpoint();
      if (originalGuid && selectedEndpoint === originalEndpoint) {
        discovery = { server_guid: originalGuid };
        discoveryEndpoint = originalEndpoint;
      } else if (selectedEndpoint !== discoveryEndpoint) {
        discovery = null;
        discoveryEndpoint = null;
      }
      if (discovery) {
        identityNote.innerHTML = `<b>${escapeHtml(t("tools.connectionEditors.smb.pinnedGuidLabel"))}</b><br><code>${escapeHtml(digestHex(discovery.server_guid))}</code><br>${escapeHtml(t("tools.connectionEditors.smb.reDiscoverOnHostPort"))}`;
        shell.primary.textContent = editing ? t("tools.connectionForm.saveChanges") : t("tools.connectionEditors.smb.bindGuidAndSave");
      } else {
        identityNote.textContent = t("tools.connectionEditors.smb.noIdentityForEndpoint");
        shell.primary.textContent = t("tools.connectionEditors.smb.discoverGuid");
      }
    };
    hostInput.addEventListener("input", updateIdentity);
    portInput.addEventListener("input", updateIdentity);
    updateIdentity();
    shell.primary.addEventListener("click", async () => {
      const host = hostInput.value.trim();
      const port = Number(portInput.value);
      if (!host || !port) return showDock(`<span class="pill none">${escapeHtml(t("tools.connectionForm.incompletePill"))}</span>${escapeHtml(t("tools.connectionEditors.smb.missingHostPort"))}`, { closable: true });
      updateIdentity();
      if (!discovery) {
        const requestedEndpoint = endpoint();
        const request = shell.beginRequest();
        shell.setEditingDisabled(true);
        try {
          const discoveredIdentity = await invoke("discover_smb_server", { host, port });
          if (!shell.owns(request) || endpoint() !== requestedEndpoint) return;
          const dialect = `0x${Number(discoveredIdentity.dialect).toString(16).padStart(4, "0")}`;
          if (Number(discoveredIdentity.dialect) !== 0x0311 || !discoveredIdentity.encryption_capable) {
            discovery = null;
            discoveryEndpoint = null;
            throw new Error(t("tools.connectionEditors.smb.encryptionMissing", { dialect }));
          }
          discovery = discoveredIdentity;
          discoveryEndpoint = requestedEndpoint;
          identityNote.innerHTML = `<b>${escapeHtml(t("tools.connectionEditors.smb.compareGuidTitle"))}</b><br><code>${escapeHtml(digestHex(discovery.server_guid))}</code><br>${escapeHtml(t("tools.connectionEditors.smb.guidVerifiedDetail", { dialect }))}`;
          shell.primary.textContent = t("tools.connectionEditors.smb.bindGuidAndSave");
        } catch (error) {
          if (!shell.owns(request)) return;
          showError(t("tools.connectionEditors.smb.identityErrorTitle"), error);
        } finally {
          if (shell.owns(request)) shell.setEditingDisabled(false);
        }
        return;
      }
      const name = nameInput.value.trim();
      const share = shareInput.value.trim();
      const requestedRoot = rootInput.value.trim();
      const username = userInput.value.trim();
      const domain = domainInput.value.trim();
      const secretId = secureSecret.id();
      if (!name || !share || !requestedRoot || !username || (!secretId && !existing?.password_reference)) {
        return showDock(`<span class="pill none">${escapeHtml(t("tools.connectionForm.incompletePill"))}</span>${escapeHtml(t("tools.connectionEditors.smb.missingFields"))}`, { closable: true });
      }
      const id = editorProfileId;
      const reference = existing?.password_reference || { service: "Doppeldecker", account: id };
      const profile = {
        id,
        name,
        connection: {
          host,
          port,
          server_guid: discovery.server_guid,
          share,
          username,
          domain,
          requested_root: requestedRoot,
          password_reference: reference,
        },
      };
      const request = shell.beginIrreversible();
      try {
        await saveProfile("smb", profile, secretId, existingProfile?.revision ?? null);
        if (!shell.owns(request)) return;
        secureSecret.markConsumed();
        shell.endIrreversible(request);
        shell.close();
        showDock(`<span class="pill ok">${escapeHtml(editing ? t("tools.connectionEditors.smb.dockUpdatedPill") : t("tools.connectionEditors.smb.dockSavedPill"))}</span>${escapeHtml(t("tools.connectionEditors.smb.dockBody", { name }))}`, { closable: true });
      } catch (error) {
        if (await closeAfterOutcomeUnclear(
          shell, secureSecret, request, t("tools.connectionEditors.smb.profileErrorTitle"), error,
        )) return;
        await discardAfterSaveFailure(secureSecret, error);
        if (!shell.endIrreversible(request)) return;
        showError(t("tools.connectionEditors.smb.profileErrorTitle"), error);
      }
    });
    }, "#smb-name");
  }

  const editors = {
    sftp: openSftpEditor,
    ftps: openFtpsEditor,
    webdav: openWebDavEditor,
    smb: openSmbEditor,
  };

  function openProfileEditor(protocol, profile) {
    editors[protocol]?.(profile);
  }

  /** DNS-SD-Funde sind ausschließlich Vorschläge. Der leere neue Editor übernimmt
   * Anzeigename, Host und Port; Nutzer, Secret, Share/Root und die öffentliche
   * Identitätsprüfung bleiben vollständig offen. */
  function openDiscoveredService(service) {
    editors[service?.protocol]?.(null, service);
  }

  return {
    openDiscoveredService,
    openFtpsEditor,
    openProfileEditor,
    openProtocolPicker,
    openSftpEditor,
    openSmbEditor,
    openWebDavEditor,
  };
}
