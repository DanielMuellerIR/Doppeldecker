import { t } from "./i18n.js";
import { hideModal, showOwnedModal } from "./modal.js";
import { metadataClassLabels as metadataLabels } from "./metadata-labels.js";
import { identityDisplay } from "./content-sync-ui.js";
import { $, escapeHtml, fmtTransferBytes } from "./ui-utils.js";

function displayPath(path) {
  if (typeof path === "string") return path;
  if (!Array.isArray(path)) return t("syncui.forwardBidi.unrepresentablePath");
  return path.map(segment => {
    try { return new TextDecoder("utf-8", { fatal: true }).decode(Uint8Array.from(segment)); }
    catch (_) { return t("syncui.forwardBidi.nonUtf8Name"); }
  }).join("/");
}

function forwardActionLabel(type) {
  switch (type) {
    case "copy": return t("syncui.forwardBidi.action.copy");
    case "type_swap": return t("syncui.forwardBidi.action.typeSwap");
    case "delete": return t("syncui.forwardBidi.action.delete");
    case "conflict_copy": return t("syncui.forwardBidi.action.conflictCopy");
    case "converged": return t("syncui.forwardBidi.action.converged");
    case "tombstone": return t("syncui.forwardBidi.action.tombstone");
    case "conflict": return t("syncui.forwardBidi.action.conflict");
    case "skipped_conflict": return t("syncui.forwardBidi.action.skippedConflict");
    default: return t("syncui.forwardBidi.action.default");
  }
}

/**
 * @param {import("./bidirectional-wire.js").ForwardBidirectionalPreviewWire} preview
 * @returns {Promise<import("./bidirectional-wire.js").ForwardBidirectionalConfirmationWire | null>}
 */
export function confirmForwardBidirectional(preview, { pairName = "", left, right, visibleRoles = { left: "left", right: "right" }, queued = false } = {}) {
  return new Promise(resolve => showOwnedModal("forward-bidirectional", token => {
    const modal = $("#modal .modal");
    modal.classList.add("local-sync-modal");
    $("#modal-title").textContent = preview.recovery
      ? t("syncui.forwardBidi.titleRecovery")
      : t("syncui.forwardBidi.title");
    const effects = preview.effects || [];
    const sideLabel = role => {
      const side = visibleRoles.left === role ? "left" : "right";
      return queued
        ? (side === "left" ? t("syncui.forwardBidi.pairSideLeft") : t("syncui.forwardBidi.pairSideRight"))
        : (side === "left" ? t("syncui.common.left") : t("syncui.common.right"));
    };
    const pathHtml = (path, side) => `${side ? `${escapeHtml(sideLabel(side))}: ` : ""}<code>${escapeHtml(displayPath(path))}</code>`;
    const actionHtml = action => {
      const paths = action.type === "conflict_copy"
        ? `${pathHtml(action.source_path, action.source_side)} → ${pathHtml(action.target_path, action.target_side)}`
        : `${pathHtml(action.path)}${"direction" in action ? ` · ${escapeHtml(sideLabel(action.direction === "left_to_right" ? "left" : "right"))} → ${escapeHtml(sideLabel(action.direction === "left_to_right" ? "right" : "left"))}` : ""}`;
      const subtree = "subtree" in action ? action.subtree || [] : [];
      return `<li>${escapeHtml(forwardActionLabel(action.type))}: ${paths}` +
        (subtree.length ? `<ul>${subtree.map(entry => `<li>${pathHtml(entry.source_path)} → ${pathHtml(entry.target_path)}</li>`).join("")}</ul>` : "") + `</li>`;
    };
    // Nur die vom Backend gelieferten Wirkungszahlen summieren; keine Wirkung aus Aktionen ableiten.
    const totals = effects.reduce((sum, effect) => {
      for (const field of Object.keys(sum)) sum[field] += effect[field] || 0;
      return sum;
    }, { irreversible_replacements: 0, irreversible_removals: 0, quarantined_replacements: 0, quarantined_removals: 0, blocked_removals: 0 });
    const planTotals = effects.reduce((sum, effect) => {
      for (const field of Object.keys(sum)) sum[field] += effect.plan[field] || 0;
      return sum;
    }, { copy_count: 0, update_count: 0, delete_count: 0, bytes_to_transfer: 0 });
    const metadataCount = effects.reduce((count, effect) => count + (effect.plan.metadata_report?.issues?.length || 0), 0);
    const actions = preview.plan.actions || [];
    const rootDisplay = (side, endpoint) => {
      const identity = preview.plan[`${visibleRoles[side]}_root_identity`];
      return identity ? identityDisplay(identity) : endpoint?.root || "";
    };
    const irreversibleText = effect => [
      effect.irreversible_replacements > 0 ? t("syncui.forwardBidi.irreversibleReplacements", { count: effect.irreversible_replacements }) : "",
      effect.irreversible_removals > 0 ? t("syncui.forwardBidi.irreversibleRemovals", { count: effect.irreversible_removals }) : "",
    ].filter(Boolean).join(" · ");
    const quarantineText = effect => t("syncui.forwardBidi.quarantineText", {
      replacements: effect.quarantined_replacements || 0,
      removals: effect.quarantined_removals || 0,
    });
    const metadataHtml = effect => {
      const issues = effect.plan.metadata_report?.issues || [];
      return issues.length ? `<strong>${escapeHtml(t("syncui.forwardBidi.metadataNotes", { count: issues.length }))}</strong><ul>${issues.map(issue => `<li><code>${escapeHtml(displayPath(issue.path))}</code>: ${escapeHtml(metadataLabels[issue.class] || issue.class)} · ${escapeHtml(issue.reason)}</li>`).join("")}</ul>` : "";
    };
    const effectHtml = effect => `<div class="real-card"><strong>${escapeHtml(t("syncui.forwardBidi.targetHeading", { target: effect.target_identity ? identityDisplay(effect.target_identity) : effect.target_root }))}</strong>` +
      `<p>${escapeHtml(t("syncui.forwardBidi.effectCounts", { copy: effect.plan.copy_count, update: effect.plan.update_count, del: effect.plan.delete_count, bytes: fmtTransferBytes(effect.plan.bytes_to_transfer || 0) }))}</p>` +
      (effect.quarantined_replacements || effect.quarantined_removals ? `<p>${escapeHtml(quarantineText(effect))}${effect.quarantine_run ? ` ${escapeHtml(t("syncui.forwardBidi.runLabel"))} <code>${escapeHtml(effect.quarantine_run)}</code>` : ""}</p>` : "") +
      (effect.irreversible_replacements || effect.irreversible_removals ? `<p class="real-warning"><strong>${escapeHtml(t("syncui.forwardBidi.cannotUndo", { summary: irreversibleText(effect) }))}</strong></p>` : "") +
      (effect.blocked_removals ? `<p>${escapeHtml(t("syncui.forwardBidi.blockedRemovals", { count: effect.blocked_removals }))}</p>` : "") +
      (effect.limitations || []).map(text => `<p>${escapeHtml(text)}</p>`).join("") + metadataHtml(effect) + `</div>`;
    $("#modal-body").innerHTML = `<section class="local-sync-content" tabindex="0" aria-label="${escapeHtml(t("syncui.forwardBidi.sectionAria"))}">` +
      `<p><strong>${escapeHtml(pairName)}</strong></p><div class="real-grid"><div class="real-card"><strong>${escapeHtml(queued ? t("syncui.forwardBidi.pairSideLeft") : t("syncui.common.left"))}</strong><code>${escapeHtml(rootDisplay("left", left))}</code></div><div class="real-card"><strong>${escapeHtml(queued ? t("syncui.forwardBidi.pairSideRight") : t("syncui.common.right"))}</strong><code>${escapeHtml(rootDisplay("right", right))}</code></div></div>` +
      `<p>${escapeHtml(t("syncui.forwardBidi.intro"))}</p>` +
      (preview.recovery ? `<p class="real-warning">${escapeHtml(preview.recovery.warning || t("syncui.forwardBidi.recoveryDefaultWarning"))} ${escapeHtml(t("syncui.forwardBidi.recoveryExplanation"))}</p>` : "") +
      (preview.scope_warnings || []).map(text => `<p class="real-warning">${escapeHtml(text)}</p>`).join("") +
      (preview.limitations || []).map(text => `<p>${escapeHtml(text)}</p>`).join("") +
      `<div class="real-card"><strong>${escapeHtml(t("syncui.forwardBidi.totalHeading", { count: effects.length }))}</strong>` +
      `<p>${escapeHtml(t("syncui.forwardBidi.totalCounts", { copy: planTotals.copy_count, update: planTotals.update_count, del: planTotals.delete_count, bytes: fmtTransferBytes(planTotals.bytes_to_transfer) }))}</p>` +
      `<p>${escapeHtml(quarantineText(totals))}</p>` +
      `<p>${escapeHtml(t("syncui.forwardBidi.totalBlockedAndMetadata", { blocked: totals.blocked_removals, metadata: metadataCount }))}</p></div>` +
      (totals.irreversible_replacements || totals.irreversible_removals ? `<p class="real-warning"><strong>${escapeHtml(t("syncui.forwardBidi.cannotUndo", { summary: irreversibleText(totals) }))}</strong></p>` : `<p>${escapeHtml(t("syncui.forwardBidi.noIrreversible"))}</p>`) +
      (effects.length ? `<details class="forward-sync-details"${effects.length <= 20 ? " open" : ""}><summary>${escapeHtml(t("syncui.forwardBidi.allEffectsSummary", { count: effects.length }))}</summary>${effects.map(effectHtml).join("")}</details>` : "") +
      (actions.length ? `<details class="forward-sync-details"${actions.length <= 50 ? " open" : ""}><summary>${escapeHtml(t("syncui.forwardBidi.allActionsSummary", { count: actions.length }))}</summary><ul>${actions.map(actionHtml).join("")}</ul></details>` : "") + `</section>`;
    $("#modal-body").onclick = null;
    const phrases = [...new Set(effects.map(effect => effect.removal_confirmation).filter(Boolean))];
    const inputs = phrases.map(phrase => {
      const label = document.createElement("label"); label.textContent = t("syncui.common.confirmLargeRemovalLabel");
      const code = document.createElement("code"); code.textContent = phrase;
      const input = document.createElement("input"); input.type = "text"; input.autocomplete = "off"; input.spellcheck = false;
      input.setAttribute("aria-label", t("syncui.forwardBidi.removalPhraseAria", { phrase }));
      label.append(code, input); $("#modal-body section").append(label);
      return { input, phrase };
    });
    const buttons = $("#modal .modal-buttons"); buttons.replaceChildren();
    const cancel = document.createElement("button"); cancel.className = "btn ghost"; cancel.textContent = t("syncui.common.cancel");
    const start = document.createElement("button"); start.className = "btn danger"; start.textContent = t("syncui.forwardBidi.confirmButton");
    const update = () => { start.disabled = inputs.some(({ input, phrase }) => input.value !== phrase); };
    for (const { input } of inputs) input.addEventListener("input", update);
    update(); buttons.append(cancel, start);
    let finished = false;
    const finish = value => { if (finished || !hideModal(token)) return; finished = true; modal.classList.remove("local-sync-modal"); resolve(value); };
    cancel.addEventListener("click", () => finish(null));
    start.addEventListener("click", () => finish({ effectsConfirmed: true, preparationDigest: preview.digest, removalPhrases: inputs.map(({ input }) => input.value) }));
    return { focusTarget: cancel, onEscape: () => finish(null) };
  }));
}
