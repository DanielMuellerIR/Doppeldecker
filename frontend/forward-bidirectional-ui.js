import { t } from "./i18n.js";
import { hideModal, showOwnedModal } from "./modal.js";
import { metadataClassLabels as metadataLabels } from "./metadata-labels.js";
import { identityDisplay } from "./content-sync-ui.js";
import { $, escapeHtml, fmtTransferBytes } from "./ui-utils.js";

import { bidirectionalActionCount, bidirectionalPlanHtml, bidirectionalRouteHtml, displayPath, wireBidirectionalPlan } from "./sync-bidirectional-plan.js";
import { syncSideLabel } from "./sync-route.js";
import { syncStartText } from "./sync-effects.js";

function irreversibleText(effect) {
  return [
    effect.irreversible_replacements > 0 ? t("syncui.forwardBidi.irreversibleReplacements", { count: effect.irreversible_replacements }) : "",
    effect.irreversible_removals > 0 ? t("syncui.forwardBidi.irreversibleRemovals", { count: effect.irreversible_removals }) : "",
  ].filter(Boolean).join(" · ");
}

function quarantineText(effect) {
  return t("syncui.forwardBidi.quarantineText", {
    replacements: effect.quarantined_replacements || 0,
    removals: effect.quarantined_removals || 0,
  });
}

function recoveryPending(effect) {
  return effect.plan.update_count > ((effect.quarantined_replacements || 0) + (effect.irreversible_replacements || 0))
    || effect.plan.delete_count > ((effect.quarantined_removals || 0) + (effect.irreversible_removals || 0));
}

function effectTarget(preview, effect, index, visibleRoles, queued) {
  const role = preview.effect_targets?.[index];
  const target = effect.target_identity ? identityDisplay(effect.target_identity) : effect.target_root;
  if (!role) return target;
  const side = visibleRoles.left === role ? "left" : "right";
  return `${syncSideLabel(side, queued)} · ${target}`;
}

export function forwardSyncImpactHtml(preview, visibleRoles = { left: "left", right: "right" }, queued = false) {
  if (preview.stage_blocker) return `<p>${escapeHtml(t("syncui.forwardBidi.impactPending"))}</p>`;
  const effects = preview.effects || [];
  // Die Wirkungszahlen stammen aus den vom Kern vorbereiteten Teilwirkungen.
  const totals = effects.reduce((sum, effect) => {
    for (const field of Object.keys(sum)) sum[field] += effect[field] || 0;
    return sum;
  }, { irreversible_replacements: 0, irreversible_removals: 0, quarantined_replacements: 0, quarantined_removals: 0, blocked_removals: 0 });
  const planTotals = effects.reduce((sum, effect) => {
    for (const field of Object.keys(sum)) sum[field] += effect.plan[field] || 0;
    return sum;
  }, { copy_count: 0, update_count: 0, delete_count: 0, bytes_to_transfer: 0 });
  const metadataCount = effects.reduce((count, effect) => count + (effect.plan.metadata_report?.issues?.length || 0), 0);
  return `<div class="real-card"><strong>${escapeHtml(t("syncui.forwardBidi.totalHeading", { count: effects.length }))}</strong>` +
    `<p>${escapeHtml(t("syncui.forwardBidi.totalCounts", { copy: planTotals.copy_count, update: planTotals.update_count, del: planTotals.delete_count, bytes: fmtTransferBytes(planTotals.bytes_to_transfer) }))}</p>` +
    `<p>${escapeHtml(quarantineText(totals))}</p>` +
    `<p>${escapeHtml(t("syncui.forwardBidi.totalBlockedAndMetadata", { blocked: totals.blocked_removals, metadata: metadataCount }))}</p></div>` +
    effects.map((effect, index) => {
      const counts = t("syncui.forwardBidi.effectCounts", { copy: effect.plan.copy_count, update: effect.plan.update_count, del: effect.plan.delete_count, bytes: fmtTransferBytes(effect.plan.bytes_to_transfer || 0) });
      const recovery = recoveryPending(effect) ? t("syncui.forwardBidi.recoveryPending") : quarantineText(effect);
      return `<p><strong>${escapeHtml(effectTarget(preview, effect, index, visibleRoles, queued))}</strong> · ${escapeHtml(counts + " · " + recovery)}${irreversibleText(effect) ? ` · ${escapeHtml(irreversibleText(effect))}` : ""}</p>`;
    }).join("") +
    (totals.irreversible_replacements || totals.irreversible_removals
      ? `<p class="real-warning"><strong>${escapeHtml(t("syncui.forwardBidi.cannotUndo", { summary: irreversibleText(totals) }))}</strong></p>`
      : effects.some(recoveryPending) ? "" : `<p>${escapeHtml(t("syncui.forwardBidi.noIrreversible"))}</p>`);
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
    const metadataHtml = effect => {
      const issues = effect.plan.metadata_report?.issues || [];
      return issues.length ? `<strong>${escapeHtml(t("syncui.forwardBidi.metadataNotes", { count: issues.length }))}</strong><ul>${issues.map(issue => `<li><code>${escapeHtml(displayPath(issue.path))}</code>: ${escapeHtml(metadataLabels[issue.class] || issue.class)} · ${escapeHtml(issue.reason)}</li>`).join("")}</ul>` : "";
    };
    const effectHtml = (effect, index) => `<div class="real-card"><strong>${escapeHtml(t("syncui.forwardBidi.targetHeading", { target: effectTarget(preview, effect, index, visibleRoles, queued) }))}</strong>` +
      `<p>${escapeHtml(t("syncui.forwardBidi.effectCounts", { copy: effect.plan.copy_count, update: effect.plan.update_count, del: effect.plan.delete_count, bytes: fmtTransferBytes(effect.plan.bytes_to_transfer || 0) }))}</p>` +
      (effect.quarantined_replacements || effect.quarantined_removals ? `<p>${escapeHtml(quarantineText(effect))}${effect.quarantine_run ? ` ${escapeHtml(t("syncui.forwardBidi.runLabel"))} <code>${escapeHtml(effect.quarantine_run)}</code>` : ""}</p>` : "") +
      (effect.irreversible_replacements || effect.irreversible_removals ? `<p class="real-warning"><strong>${escapeHtml(t("syncui.forwardBidi.cannotUndo", { summary: irreversibleText(effect) }))}</strong></p>` : "") +
      (effect.blocked_removals ? `<p>${escapeHtml(t("syncui.forwardBidi.blockedRemovals", { count: effect.blocked_removals }))}</p>` : "") +
      (effect.limitations || []).map(text => `<p>${escapeHtml(text)}</p>`).join("") + metadataHtml(effect) + `</div>`;
    $("#modal-body").innerHTML = `<section class="local-sync-content" tabindex="0" aria-label="${escapeHtml(t("syncui.forwardBidi.sectionAria"))}">` +
      bidirectionalRouteHtml(preview.plan, visibleRoles, { left, right, queued }) +
      (pairName ? `<p><strong>${escapeHtml(pairName)}</strong></p>` : "") +
      `<p>${escapeHtml(t("syncui.forwardBidi.intro"))}</p>` +
      (preview.recovery ? `<p class="real-warning">${escapeHtml(preview.recovery.warning || t("syncui.forwardBidi.recoveryDefaultWarning"))} ${escapeHtml(t("syncui.forwardBidi.recoveryExplanation"))}</p>` : "") +
      (preview.scope_warnings || []).map(text => `<p class="real-warning">${escapeHtml(text)}</p>`).join("") +
      (preview.limitations || []).map(text => `<p>${escapeHtml(text)}</p>`).join("") +
      forwardSyncImpactHtml(preview, visibleRoles, queued) +
      (effects.length ? `<details class="forward-sync-details"${effects.length <= 20 ? " open" : ""}><summary>${escapeHtml(t("syncui.forwardBidi.allEffectsSummary", { count: effects.length }))}</summary>${effects.map(effectHtml).join("")}</details>` : "") +
      bidirectionalPlanHtml(preview.plan, visibleRoles, { queued }) + `</section>`;
    wireBidirectionalPlan($("#modal-body"));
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
    const start = document.createElement("button"); start.className = "btn danger"; syncStartText(start, t("syncui.forwardBidi.confirmButton"), bidirectionalActionCount(preview.plan));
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
