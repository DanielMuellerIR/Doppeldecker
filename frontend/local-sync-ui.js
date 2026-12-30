import { t, tn } from "./i18n.js";
import { hideModal, showOwnedModal } from "./modal.js";
import { isBestEffortLocalExecution, isReplacingHardlink, localExecutionWarningsHtml } from "./local-execution-ui.js";
import { syncExclusionReportHtml } from "./plan-view.js";
import { boundSyncEndpoint, oneWayRouteHtml } from "./sync-route.js";
import { syncEffectBreakdownHtml, syncStartText } from "./sync-effects.js";
import { invoke } from "./tauri-api.js";
import { $, escapeHtml, fmtTransferBytes } from "./ui-utils.js";

/** @typedef {import("./local-sync-wire.js").LocalSyncPreviewWire} LocalSyncPreviewWire */

/**
 * @param {LocalSyncPreviewWire} preview
 * @returns {Promise<boolean>}
 */
export function confirmLocalSync(preview, route = {}) {
  return new Promise(resolve => {
    showOwnedModal("local-sync", token => {
      const modal = $("#modal .modal");
      modal.classList.add("local-sync-modal");
      const impact = preview.impact;
      const execution = preview.local_execution;
      const bestEffort = isBestEffortLocalExecution(execution);
      const irreversible = execution?.irreversible_replacements || 0;
      $("#modal-title").textContent = bestEffort
        ? t("syncui.localSync.titleBestEffort")
        : t("syncui.localSync.title");
      const changesExisting = impact.replacements > 0 || impact.metadata_changes > 0;
      const changes = preview.plan.actions.filter(action => ["UpdateFile", "SetMode", "SetDirectoryMetadata"].includes(action.type)
        || isReplacingHardlink(action));
      const content = localSyncRouteHtml(preview, route) + syncEffectBreakdownHtml(localSyncEffects(preview)) + `<p>${escapeHtml(t("syncui.localSync.recheckIntro"))}</p>` +
        `<p><strong>${escapeHtml(bestEffort ? t("syncui.localSync.execBestEffort") : t("syncui.localSync.execProtected"))}</strong></p>` +
        (preview.scope_warnings || []).map(warning => `<p class="real-warning">${escapeHtml(warning)}</p>`).join("") +
        (irreversible ? `<p><strong>${escapeHtml(tn("syncui.localSync.irreversibleReplacements", irreversible))}</strong></p>` : "") +
        localExecutionWarningsHtml(execution) +
        `<div class="real-card"><strong>${escapeHtml(preview.options.mode === "AddOnly" ? t("syncui.localSync.modeAddOnly") : t("syncui.localSync.modeUpdate"))}</strong>` +
        `<small>${escapeHtml(t("syncui.localSync.impactSummary", { newFiles: impact.new_files, newBytes: fmtTransferBytes(impact.new_bytes), replacements: impact.replacements, metadataChanges: impact.metadata_changes }))}</small></div>` +
        syncExclusionReportHtml(preview.plan) +
        (!irreversible && impact.replacements > 0 ? `<p>${escapeHtml(t("syncui.localSync.backupNotice"))}</p>` : "") +
        (impact.metadata_changes > 0 ? `<p>${escapeHtml(t("syncui.localSync.metadataNotice"))}</p>` : "") +
        (changes.length ? `<details class="sync-effect-paths"${changes.length <= 6 ? " open" : ""}>` +
          `<summary>${escapeHtml(t("syncui.effects.paths", { count: changes.length }))}</summary>` +
          `<ul>${changes.map(action => `<li><code>${escapeHtml(action.path)}</code></li>`).join("")}</ul></details>` : "") +
        `<p>${escapeHtml(t("syncui.localSync.spaceSummary", { required: fmtTransferBytes(impact.required_available_bytes), available: fmtTransferBytes(impact.available_bytes) }))}</p>` +
        (preview.plan.skip_count ? `<p>${escapeHtml(t("syncui.common.skippedEntriesNote", { count: preview.plan.skip_count }))}</p>` : "") +
        ((preview.plan.metadata_report?.issues || []).length ? `<p>${escapeHtml(t("syncui.localSync.metadataIssuesNote", { count: preview.plan.metadata_report.issues.length }))}</p>` : "");
      $("#modal-body").innerHTML = `<section class="local-sync-content" tabindex="0" aria-label="${escapeHtml(t("syncui.localSync.sectionAria"))}">${content}</section>`;
      $("#modal-body").onclick = null;
      const buttons = $("#modal .modal-buttons");
      buttons.replaceChildren();
      const cancel = document.createElement("button");
      cancel.className = "btn ghost";
      cancel.textContent = t("syncui.common.cancel");
      const start = document.createElement("button");
      start.className = changesExisting ? "btn danger" : "btn primary";
      const startLabel = irreversible ? t("syncui.localSync.btnConfirmPermanent")
        : impact.replacements > 0 ? t("syncui.localSync.btnConfirmReplacements")
        : changesExisting ? t("syncui.localSync.btnConfirmMetadata")
        : bestEffort ? t("syncui.localSync.btnConfirmBestEffort")
        : t("syncui.localSync.btnAddFiles");
      syncStartText(start, startLabel, preview.plan.actions.filter(action => !action.type.startsWith("Skip")).length);
      buttons.append(cancel, start);
      let finished = false;
      const finish = value => {
        if (finished || !hideModal(token)) return;
        finished = true;
        modal.classList.remove("local-sync-modal");
        resolve(value);
      };
      cancel.addEventListener("click", () => finish(false));
      start.addEventListener("click", () => finish(true));
      return { focusTarget: cancel, onEscape: () => finish(false) };
    });
  });
}

function localSyncEffects(preview) {
  const permanentReplacements = preview.local_execution?.irreversible_replacements || 0;
  return { permanentReplacements, savedReplacements: preview.impact.replacements - permanentReplacements };
}

function localSyncRouteHtml(preview, route) {
  const endpoint = (identity, listing) => {
    // Linux liefert für einige Volumes die numerische statfs-Kennung.
    const raw = identity.identity.mount?.fs_type;
    const types = { "0x9123683e": "Btrfs", "0x58465342": "XFS", "0x1021994": "tmpfs" };
    const fs = types[raw] || (raw && !/^0x/i.test(raw) ? raw : t("syncui.localSync.localFs"));
    return boundSyncEndpoint(identity, "", tn("syncui.localSync.entriesChecked", listing.entries_seen, { fs }));
  };
  return oneWayRouteHtml(endpoint(preview.source_identity, preview.source_listing),
    endpoint(preview.target_identity, preview.target_listing), route);
}

/** @param {{
 * currentSourceTarget: () => {source: string, target: string},
 * currentSyncRoute?: () => Parameters<typeof oneWayRouteHtml>[2],
 * syncOptions: () => import("./local-sync-wire.js").SyncOptionsWire,
 * showPlan: (plan: import("./local-sync-wire.js").SyncPlanWire, presentation?: object) => void,
 * showDock: (message: string, options: {closable?: boolean}) => void,
 * showError: (title: string, error: unknown) => void,
 * dockRevision: () => number,
 * }} dependencies */
export function createLocalSyncUi({ currentSourceTarget, currentSyncRoute = () => ({}), syncOptions,
  showPlan, showDock, showError, dockRevision }) {
  let tail = Promise.resolve();
  const serial = action => {
    const result = tail.then(action);
    tail = result.catch(() => {});
    return result;
  };
  const discard = () => serial(() => invoke("discard_local_sync"));

  /** @param {() => boolean} current */
  function run(current) {
    return serial(async () => {
      let transferred = false;
      try {
        await invoke("discard_local_sync");
        if (!current()) return;
        const { source, target } = currentSourceTarget();
        const route = currentSyncRoute();
        const options = syncOptions();
        const compare = options.compare === "ContentHash" ? "BLAKE3" : t("syncui.common.compareSizeAndTime");
        showDock(`<span class="pill copy">${escapeHtml(t("syncui.localSync.dockCheckPill"))}</span>${escapeHtml(t("syncui.localSync.dockCheckDetail", { compare }))}`, {});
        const preview = await invoke("prepare_local_sync", { source, target, options });
        if (!current()) return;
        showPlan(preview.plan, { routeHtml: localSyncRouteHtml(preview, route), effects: localSyncEffects(preview) });
        if (!preview.plan.actions.some(action => !action.type.startsWith("Skip"))) return;
        if (!await confirmLocalSync(preview, route) || !current()) return;
        showDock(`<span class="pill copy">${escapeHtml(t("syncui.common.pillEnqueuing"))}</span>${escapeHtml(t("syncui.localSync.dockEnqueuingDetail"))}`, { closable: true });
        const presentation = dockRevision();
        await invoke("enqueue_local_sync", { preparationDigest: preview.plan_digest, replacementsConfirmed: true });
        transferred = true;
        if (current() && dockRevision() === presentation) {
          showDock(`<span class="pill copy">${escapeHtml(t("syncui.common.pillEnqueued"))}</span>${escapeHtml(t("syncui.localSync.dockEnqueuedDetail"))}`, { closable: true });
        }
        return true;
      } catch (error) {
        if (current()) showError(t("syncui.localSync.errorTitle"), error);
      } finally {
        if (!transferred) await invoke("discard_local_sync").catch(() => {});
      }
    });
  }
  return { discard, run };
}
