import { confirmForwardBidirectional, forwardSyncImpactHtml } from "./forward-bidirectional-ui.js";
import { conflictChoiceModal } from "./conflict-dialog.js";
import { t, tn } from "./i18n.js";
import { choiceModal } from "./modal.js";
import { paneEndpoint } from "./pane-endpoint.js";
import { bidirectionalActionCount, bidirectionalPlanHtml, bidirectionalRouteHtml, wireBidirectionalPlan } from "./sync-bidirectional-plan.js";
import { syncEffectBreakdownHtml, syncStartText } from "./sync-effects.js";
import { syncRouteHtml, syncSideLabel } from "./sync-route.js";
import { invoke } from "./tauri-api.js";
import { escapeHtml } from "./ui-utils.js";

/** @typedef {import("./pane-endpoint.js").PaneEndpointLocation} PaneEndpointLocation */
/** @typedef {import("./pane-endpoint.js").BidirectionalEndpointRequest} BidirectionalEndpointRequest */
/** @typedef {import("./bidirectional-wire.js").RegisteredBidirectionalPairWire} RegisteredPair */
/** @typedef {import("./bidirectional-wire.js").PrepareBidirectionalRequestWire} PrepareRequest */
/** @typedef {import("./queue-snapshot-wire.js").QueueSnapshotWire["entries"][number]} QueueEntryWire */
/** @typedef {import("./bidirectional-wire.js").LocalBidirectionalPreviewWire} LocalPreview */
/** @typedef {import("./bidirectional-wire.js").ForwardBidirectionalPreviewWire} ForwardPreview */
/** @typedef {import("./bidirectional-wire.js").BidirectionalResumePreviewWire | import("./bidirectional-wire.js").BidirectionalRollbackPreviewWire} RecoveryPreview */
/** @typedef {import("./bidirectional-wire.js").BidirectionalRecoveryKindWire} RecoveryKind */
/** @typedef {{operationId: string, recoveryPreparationId: string, recoveryKind: RecoveryKind}} RecoveryIdentity */

/** @param {LocalPreview | ForwardPreview} preview */
function requireForwardPreview(preview) {
  if (!("unresolved_digest" in preview)) {
    throw new Error(t("syncui.bidi.err.missingForwardDigest"));
  }
  return preview;
}

/** @param {BidirectionalEndpointRequest} left @param {BidirectionalEndpointRequest} right */
function sameEndpoint(left, right) {
  return left?.provider === right?.provider
    && left?.root === right?.root
    && (left.provider === "local" || right.provider !== "local"
      && (left.profileId || null) === (right.profileId || null)
      && (left.profileRevision ?? null) === (right.profileRevision ?? null));
}

/**
 * @param {BidirectionalEndpointRequest} visibleLeft
 * @param {BidirectionalEndpointRequest} visibleRight
 * @param {RegisteredPair} pair
 */
function visiblePairRoles(visibleLeft, visibleRight, pair) {
  if (pair.visibleLeftRole === "left" || pair.visibleLeftRole === "right") {
    return {
      left: pair.visibleLeftRole,
      right: pair.visibleLeftRole === "left" ? "right" : "left",
    };
  }
  const leftRole = sameEndpoint(visibleLeft, pair.left)
    ? "left"
    : sameEndpoint(visibleLeft, pair.right) ? "right" : null;
  const rightRole = sameEndpoint(visibleRight, pair.left)
    ? "left"
    : sameEndpoint(visibleRight, pair.right) ? "right" : null;
  if (!leftRole || !rightRole || leftRole === rightRole) {
    throw new Error(t("syncui.bidi.err.roleMismatch"));
  }
  return { left: leftRole, right: rightRole };
}

function impactOf(preview) {
  const counts = { copies: 0, replacements: 0, deletes: 0, conflictCopies: 0 };
  for (const action of preview.plan.actions) {
    if (action.type === "copy") {
      if (action.expected_target == null) counts.copies += 1;
      else counts.replacements += 1;
    } else if (action.type === "type_swap") counts.replacements += 1;
    else if (action.type === "delete") counts.deletes += 1;
    else if (action.type === "conflict_copy") counts.conflictCopies += 1;
  }
  return counts;
}

function impactHtml(preview) {
  const impact = impactOf(preview);
  return `<p><b>${impact.copies}</b> ${escapeHtml(t("syncui.bidi.impact.copies"))} · <b>${impact.replacements}</b> ${escapeHtml(t("syncui.bidi.impact.replacements"))} · ` +
    `<b>${impact.deletes}</b> ${escapeHtml(t("syncui.bidi.impact.deletes"))} · <b>${impact.conflictCopies}</b> ${escapeHtml(t("syncui.bidi.impact.conflictCopies"))}.</p>`;
}

function warningsHtml(preview) {
  return (preview.scope_warnings || []).map(warning => `<p class="real-warning">${escapeHtml(warning)}</p>`).join("");
}

/** Kapselt Assistent, Bestätigung und Recovery-Bedienung.
 * @param {object} options
 * @param {{left: PaneEndpointLocation, right: PaneEndpointLocation}} options.panes
 * @param {(pane: PaneEndpointLocation) => object} options.describePane
 * @param {(presentation: object) => void} options.showPreview
 * @param {() => string} options.syncScope
 * @param {() => boolean} options.realRunActive
 * @param {() => boolean} options.running
 * @param {(label: string) => void} options.startRun
 * @param {() => void} options.endRun
 * @param {() => number} [options.dockRevision]
 * @param {(html: string, state: {closable: boolean}) => void} options.showDock
 * @param {(label: string, error: unknown) => void} options.showError
 */
export function createBidirectionalUi({
  panes,
  describePane,
  syncScope,
  realRunActive,
  running,
  startRun,
  endRun,
  dockRevision = () => 0,
  showDock,
  showError,
  showPreview,
}) {
  let pendingAction = null;
  /** @type {RecoveryIdentity | null} */
  let pendingRecovery = null;
  let starting = false;
  let generation = 0;
  let preparingForward = false;

  async function discardPendingAction() {
    if (!pendingAction) return true;
    try {
      await invoke(pendingAction.forward ? "discard_forward_bidirectional_sync" : "discard_bidirectional_sync");
      pendingAction = null;
      return true;
    } catch (_) {
      // Ein Fehler beweist nicht, dass die Backendvorbereitung verschwunden ist.
      return false;
    }
  }

  /**
   * @param {LocalPreview | ForwardPreview} preview
   * @param {{left: "left" | "right", right: "left" | "right"}} visibleRoles
   * @param {() => boolean} current
   * @param {boolean} [forward]
   * @param {string | null} [operationId]
   * @param {Parameters<typeof bidirectionalRouteHtml>[2]} [route]
   */
  async function decideConflicts(preview, visibleRoles, current, forward = false, operationId = null, route) {
    /** @type {import("./bidirectional-wire.js").ConflictResolutionWire[]} */
    const resolutions = [];
    let conflicts = preview.conflict_details;
    const total = conflicts?.length || 0;
    let index = 0;
    if (!Array.isArray(conflicts)) throw new Error(t("syncui.bidi.err.missingConflicts"));
    while (conflicts.length) {
      const conflict = conflicts[0];
      if (!current()) return null;
      const visibleRole = role => syncSideLabel(visibleRoles.left === role ? "left" : "right", route?.queued);
      const visibleGermanRole = role => visibleRoles.left === role ? "links" : "rechts";
      const choices = conflict.choices.map((choice, value) => {
        const decision = choice.decision;
        let label;
        if (decision.decision === "skip") label = t("syncui.bidi.conflict.skip");
        else if (decision.decision === "keep_both") label = t("syncui.bidi.conflict.keepBoth", { side: visibleRole(decision.primary).toLowerCase() });
        else label = t("syncui.bidi.conflict.keepSide", { side: visibleRole(decision.decision === "keep_left" ? "left" : "right") });
        const rewritten = choice.explanation.replace(/Linke|Rechte|Links|Rechts|linke|rechte|linken|rechten/g, word => {
          const role = /^(L|l)/.test(word) ? "left" : "right";
          const visible = visibleGermanRole(role);
          const ending = word.endsWith("en") ? "en" : word.endsWith("e") ? "e" : "s";
          const text = visible.slice(0, -1) + ending;
          return word[0] === word[0].toUpperCase() ? text[0].toUpperCase() + text.slice(1) : text;
        }).replace(/\b(Left|Right|left|right)\b/g, word => {
          const role = /^(L|l)/.test(word) ? "left" : "right";
          const visible = visibleRoles.left === role ? "left" : "right";
          return word[0] === word[0].toUpperCase() ? visible[0].toUpperCase() + visible.slice(1) : visible;
        });
        const explanation = choice.generated_name
          ? t("syncui.bidi.conflict.withNewName", { explanation: rewritten, name: choice.generated_name })
          : rewritten;
        return {
          label,
          value,
          explanation: choice.blocker ? t("syncui.bidi.conflict.notExecutable", { explanation, blocker: choice.blocker }) : explanation,
          disabled: Boolean(choice.blocker),
          danger: decision.decision === "keep_left" || decision.decision === "keep_right",
        };
      });
      if (conflict.skip_blocker) choices.push({ label: t("syncui.bidi.conflict.skipUnavailable"), disabled: true, explanation: conflict.skip_blocker });
      const value = await conflictChoiceModal({
        title: t("syncui.bidi.conflict.title", { index: index + 1, total }),
        conflicts: [{ ...conflict, left: conflict[visibleRoles.left], right: conflict[visibleRoles.right] }],
        leftRole: syncSideLabel("left", route?.queued), rightRole: syncSideLabel("right", route?.queued), choices,
        contextHtml: bidirectionalRouteHtml(preview.plan, visibleRoles, route),
        note: t("syncui.bidi.conflict.note", { index: index + 1, total }),
      });
      if (value == null || !current()) return null;
      resolutions.push({ path: conflict.path, decision: conflict.choices[value].decision });
      index += 1;
      if (conflicts.length > 1) {
        conflicts = forward
          ? await invoke("preview_forward_bidirectional_conflicts", { resolutions, expectedUnresolvedDigest: requireForwardPreview(preview).unresolved_digest, operationId })
          : await invoke("preview_bidirectional_conflicts", { resolutions, expectedPlanDigest: preview.plan.plan_digest });
        if (!current()) return null;
      } else conflicts = [];
    }
    return resolutions;
  }

  function sameRecovery(left, right) {
    return left?.operationId === right?.operationId
      && left?.recoveryPreparationId === right?.recoveryPreparationId
      && left?.recoveryKind === right?.recoveryKind;
  }

  /**
   * @param {QueueEntryWire} entry
   * @param {RecoveryPreview} preview
   * @param {RecoveryKind} decision
   * @returns {RecoveryIdentity}
   */
  function bindRecovery(entry, preview, decision) {
    const identity = {
      operationId: entry.operation_id,
      recoveryPreparationId: preview.recovery_preparation_id,
      recoveryKind: preview.recovery_kind,
    };
    if (!identity.recoveryPreparationId || identity.recoveryKind !== decision) {
      throw new Error(t("syncui.bidi.err.invalidRecoveryIdentity"));
    }
    pendingRecovery = identity;
    return identity;
  }

  /** @param {RecoveryIdentity | null} [identity] */
  async function discardRecovery(identity = pendingRecovery) {
    if (!identity) return { confirmed: true, hadError: false };
    let hadError = false;
    // Ein Transportfehler kann vor oder nach der Backendwirkung entstehen. Der
    // zweite identische Aufruf dient deshalb zugleich als sicherer Readback: Das
    // Backend bestätigt auch eine bereits abwesende Vorbereitung. Eine fremde
    // oder neuere Identität wird niemals angerührt.
    for (let attempt = 0; attempt < 2; attempt += 1) {
      try {
        const status = await invoke("discard_bidirectional_recovery_preparation", identity);
        if (status?.absent !== true) {
          throw new Error(t("syncui.bidi.err.recoveryDiscardUnconfirmed"));
        }
        if (sameRecovery(pendingRecovery, identity)) pendingRecovery = null;
        return { confirmed: true, hadError };
      } catch (error) {
        hadError = true;
        showError(t("syncui.bidi.discardRecoveryError"), error);
      }
    }
    return { confirmed: false, hadError: true };
  }

  /** @param {QueueEntryWire} entry */
  async function recoverForwardEntry(entry) {
    if (entry.bidirectional_completion_recovery) {
      try {
        await invoke("finish_forward_bidirectional_queue_completion", { operationId: entry.operation_id });
        showDock(`<span class="pill ok">${escapeHtml(t("syncui.bidi.baselineConfirmedPill"))}</span>${escapeHtml(t("syncui.bidi.baselineConfirmedDetail"))}`, { closable: true });
        return true;
      } catch (error) { showError(t("syncui.bidi.checkCompletionError"), error); return false; }
    }
    let preview;
    const operationId = entry.operation_id;
    const discardQueuePreparation = () => invoke("discard_forward_bidirectional_queue_preparation", { operationId });
    try {
      if (entry.state === "AwaitingConfirmation") {
        preview = await invoke("forward_bidirectional_queue_preview", { operationId });
      } else {
        const replan = await choiceModal(t("syncui.bidi.reconcileTitle", { pairName: entry.operation.pair_name }),
          t("syncui.bidi.reconcileQueueBody"),
          [{ label: t("syncui.common.cancel"), value: false, cls: "ghost" }, { label: t("syncui.common.reconcileAgain"), value: true, cls: "danger" }]);
        if (!replan) return false;
        preview = await invoke("prepare_forward_bidirectional_queue_recovery", { operationId, resolutions: [], expectedUnresolvedDigest: null });
      }
      if (preview.plan.conflicts > 0) {
        const resolutions = await decideConflicts(preview, { left: "left", right: "right" }, () => true, true, operationId,
          { left: entry.operation.left, right: entry.operation.right, queued: true });
        if (!resolutions) { await discardQueuePreparation(); return false; }
        preview = await invoke("prepare_forward_bidirectional_queue_recovery", { operationId, resolutions, expectedUnresolvedDigest: preview.unresolved_digest });
      }
      if (preview.stage_blocker) {
        await discardQueuePreparation();
        showDock(`<span class="pill delete">${escapeHtml(t("syncui.bidi.reconcileBlockedPill"))}</span>${escapeHtml(preview.stage_blocker)}`, { closable: true });
        return false;
      }
      const confirmation = await confirmForwardBidirectional(preview, { pairName: entry.operation.pair_name, left: entry.operation.left, right: entry.operation.right, queued: true });
      if (!confirmation) { await discardQueuePreparation(); return false; }
      await invoke("approve_forward_bidirectional_queue_entry", { operationId, ...confirmation });
      return true;
    } catch (error) { showError(t("syncui.bidi.recoveryErrorTitle"), error); return false; }
  }

  /** @param {QueueEntryWire} entry */
  async function recoverQueueEntry(entry) {
    if (entry.operation.type === "BidirectionalForward") return recoverForwardEntry(entry);
    if (entry.bidirectional_completion_recovery) {
      try {
        await invoke("finish_bidirectional_completion_recovery", {
          operationId: entry.operation_id,
        });
        showDock(
          `<span class="pill update">${escapeHtml(t("syncui.bidi.completionConfirmedPill"))}</span>${escapeHtml(t("syncui.bidi.completionConfirmedDetail"))}`,
          { closable: true },
        );
      } catch (error) {
        showError(t("syncui.bidi.checkCompletionError"), error);
      }
      return;
    }
    if (pendingRecovery) {
      const previousDiscard = await discardRecovery();
      if (!previousDiscard.confirmed) return;
    }
    const decision = await choiceModal(
      t("syncui.bidi.recoveryModalTitle", { pairName: entry.operation.pair_name }),
      t("syncui.bidi.recoveryModalBody"),
      [
        { label: t("syncui.common.cancel"), value: "cancel", cls: "ghost" },
        { label: t("syncui.bidi.btnRollback"), value: "rollback", cls: "danger" },
        { label: t("syncui.common.resume"), value: "resume", cls: "primary" },
      ],
    );
    if (decision === "cancel") return;
    let preview;
    try {
      preview = await invoke(
        decision === "resume" ? "prepare_bidirectional_resume" : "prepare_bidirectional_rollback",
        { operationId: entry.operation_id },
      );
    } catch (error) {
      return showError(t("syncui.bidi.recoveryBlockedTitle"), error);
    }
    let recoveryIdentity;
    try {
      recoveryIdentity = bindRecovery(entry, preview, decision);
    } catch (error) {
      return showError(t("syncui.bidi.recoveryBlockedTitle"), error);
    }
    if (preview.recovery_kind === "resume" && preview.stage_blocker) {
      const discarded = await discardRecovery(recoveryIdentity);
      if (!discarded.confirmed || discarded.hadError) return;
      return showDock(`<span class="pill delete">${escapeHtml(t("syncui.bidi.recoveryBlockedPill"))}</span>${escapeHtml(preview.stage_blocker)}`, { closable: true });
    }
    const confirmed = await choiceModal(
      decision === "resume" ? t("syncui.bidi.resumeConfirmTitle") : t("syncui.bidi.rollbackConfirmTitle"),
      bidirectionalRouteHtml(preview.plan, { left: "left", right: "right" }, { left: entry.operation.left, right: entry.operation.right, queued: true }) +
        `<p>${escapeHtml(entry.operation.pair_name)}</p>` +
        (preview.recovery_kind === "resume" ? impactHtml(preview) + warningsHtml(preview)
          : `<p>${escapeHtml(t("syncui.bidi.rollbackDetail", { count: preview.committed_projections }))}</p>`),
      [{ label: t("syncui.common.cancel"), value: false, cls: "ghost" },
        { label: decision === "resume" ? t("syncui.common.resume") : t("syncui.bidi.btnStartRestore"), value: true, cls: "danger" }],
    );
    if (!confirmed) {
      const discarded = await discardRecovery(recoveryIdentity);
      if (!discarded.confirmed || discarded.hadError) return;
      return showDock(`<span class="pill none">${escapeHtml(t("syncui.bidi.recoveryNotConfirmedPill"))}</span>${escapeHtml(t("syncui.bidi.recoveryNotConfirmedDetail"))}`, { closable: true });
    }
    // Fortschritt und Abbruch gehören zum Lauf; die Dateiansicht bleibt unabhängig.
    startRun(t("syncui.bidi.recoveryRunning"));
    try {
      if (decision === "resume") {
        await invoke("run_bidirectional_sync", { effectsConfirmed: true });
      } else {
        await invoke("run_bidirectional_rollback", { effectsConfirmed: true });
      }
      // Der Worker kann sein Terminalevent schon vor der Command-Antwort senden.
      // Der Starttext stammt deshalb ausschließlich aus `startRun`; nach `await`
      // darf keine ältere „läuft“-Meldung einen bereits sichtbaren Abschluss ersetzen.
      if (sameRecovery(pendingRecovery, recoveryIdentity)) pendingRecovery = null;
    } catch (error) {
      endRun();
      showError(t("syncui.bidi.recoveryErrorTitle"), error);
    }
  }

  async function run({ onlyPreview = false } = {}) {
    if (running() || realRunActive() || starting) return;
    starting = true;
    const scope = syncScope();
    const owner = generation;
    const current = () => scope === syncScope() && owner === generation;
    try {
      return await runCurrent(scope, current, onlyPreview);
    } finally {
      // Bis einschließlich Discard bleibt dieser Start alleiniger Besitzer der
      // Backendvorbereitung; ein später Cleanup darf keinen neuen Start treffen.
      starting = false;
    }
  }

  async function runCurrent(scope, current, onlyPreview) {
    const left = paneEndpoint(panes.left);
    const right = paneEndpoint(panes.right);
    const route = { left: { ...left, ...describePane(panes.left) }, right: { ...right, ...describePane(panes.right) } };
    const displayedRoute = () => syncRouteHtml({ direction: "both", ...route });
    const forward = left.provider !== "local" || right.provider !== "local";
    const discardCommand = forward ? "discard_forward_bidirectional_sync" : "discard_bidirectional_sync";
    let recovery = false;
    let pair;
    let roles;
    try {
      // Paar-ID und Rollen stammen aus einer appweiten Backend-Transaktion. Zwei
      // Fenster und ein Pane-Tausch können deshalb niemals getrennte Baselines
      // oder Locks für dieselbe ungeordnete Endpunktmenge erzeugen.
      pair = await invoke(forward ? "register_forward_bidirectional_pair" : "register_bidirectional_pair", { left, right, ...(onlyPreview ? { previewOnly: true } : {}) });
      if (!current()) {
        await discardPendingAction();
        return;
      }
      roles = visiblePairRoles(left, right, pair);
    } catch (error) {
      return showError(t("syncui.bidi.blockedErrorTitle"), error);
    }
    if (forward) {
      try {
        const status = await invoke("forward_bidirectional_pair_status", { pairId: pair.pairId });
        if (!current()) return;
        if (onlyPreview && status) {
          const note = status.baseline_completion_available ? t("syncui.bidi.baselineCheckBody") : t("syncui.bidi.reconcilePairBody");
          return showPreview({ routeHtml: displayedRoute(), detailsHtml: `<p>${escapeHtml(note)}</p>` });
        }
        if (status?.baseline_completion_available) {
          if (await choiceModal(t("syncui.bidi.baselineCheckTitle"), displayedRoute() + `<p>${escapeHtml(t("syncui.bidi.baselineCheckBody"))}</p>`, [{ label: t("syncui.common.cancel"), value: false, cls: "ghost" }, { label: t("syncui.bidi.btnFinishBaseline"), value: true, cls: "primary" }]) && current()) {
            await invoke("finish_forward_bidirectional_pair_completion", { pairId: pair.pairId });
            showDock(`<span class="pill ok">${escapeHtml(t("syncui.bidi.baselineFinishedPill"))}</span>${escapeHtml(t("syncui.bidi.baselineFinishedDetail"))}`, { closable: true });
          }
          return;
        }
        if (status) {
          recovery = await choiceModal(t("syncui.bidi.reconcilePairTitle"), displayedRoute() + `<p>${escapeHtml(t("syncui.bidi.reconcilePairBody"))}</p>`, [{ label: t("syncui.common.cancel"), value: false, cls: "ghost" }, { label: t("syncui.common.reconcileAgain"), value: true, cls: "danger" }]);
          if (!recovery || !current()) return;
        }
      } catch (error) { return showError(t("syncui.bidi.recoveryBlockedTitle"), error); }
    }
    /** @type {PrepareRequest} */
    let request = {
      pairId: pair.pairId, pairName: pair.pairName,
      left: pair.left, right: pair.right, resolutions: [],
    };
    const requestKey = () => JSON.stringify({ ...request, visibleLeftRole: pair.visibleLeftRole, ...(forward ? { recovery } : {}) });
    let actionKey = requestKey();
    let preview = pendingAction?.key === actionKey && pendingAction.scope === scope
      ? pendingAction.preview : null;
    async function checkCurrent() {
      if (current()) return true;
      await discardPendingAction();
      return false;
    }
    async function prepareCurrentRequest() {
      preparingForward = forward;
      try {
        return forward
          ? await invoke("prepare_forward_bidirectional_sync", { request: { ...request, recovery, ...(onlyPreview ? { previewOnly: true } : {}) } })
          : await invoke("prepare_bidirectional_sync", { request, ...(onlyPreview ? { previewOnly: true } : {}) });
      } finally {
        preparingForward = false;
      }
    }
    try {
      if (!preview) {
        if (!await discardPendingAction()) {
          throw new Error(t("syncui.bidi.err.previousDiscardFailed"));
        }
        if (!current()) return;
        preview = await prepareCurrentRequest();
        if (!onlyPreview) pendingAction = { key: actionKey, preview, scope, forward };
      }
      if (!await checkCurrent()) return;
      if (forward) requireForwardPreview(preview);
      if (!onlyPreview && preview.plan.conflicts > 0) {
        const resolutions = await decideConflicts(preview, roles, current, forward, null, route);
        await invoke(discardCommand);
        pendingAction = null;
        if (!resolutions || !current()) return;
        request = { ...request, resolutions, expectedUnresolvedDigest: forward ? requireForwardPreview(preview).unresolved_digest : preview.plan.plan_digest };
        actionKey = requestKey();
        preview = await prepareCurrentRequest();
        pendingAction = { key: actionKey, preview, scope, forward };
        if (forward) requireForwardPreview(preview);
        if (!await checkCurrent()) return;
      }
    } catch (error) {
      return showError(t("syncui.bidi.blockedErrorTitle"), error);
    }
    if (onlyPreview) {
      // Die reine Vorschau übergibt kein Permit an die Ausführung. Beim Start
      // werden Bestand und Konfliktentscheidungen erneut durch den Kern gebunden.
      if (!await discardPendingAction()) {
        return showError(t("syncui.bidi.blockedErrorTitle"), new Error(t("syncui.bidi.err.previousDiscardFailed")));
      }
      if (!current()) return;
      const impact = impactOf(preview);
      const effects = forward ? forwardSyncImpactHtml(preview, roles) : impactHtml(preview) +
        syncEffectBreakdownHtml({ savedReplacements: impact.replacements, savedRemovals: impact.deletes });
      const blocker = preview.stage_blocker ? `<p class="real-warning">${escapeHtml(preview.stage_blocker)}</p>` : "";
      const conflict = preview.plan.conflicts > 0
        ? `<p class="real-warning">${escapeHtml(tn("syncui.bidi.previewConflicts", preview.plan.conflicts))}</p>` : "";
      return showPreview({ routeHtml: bidirectionalRouteHtml(preview.plan, roles, route), permanentRemovals: forward ? null : false,
        detailsHtml: effects + blocker + conflict + warningsHtml(preview) + bidirectionalPlanHtml(preview.plan, roles) });
    }
    if (preview.stage_blocker) {
      await discardPendingAction();
      return showDock(`<span class="pill delete">${escapeHtml(t("syncui.bidi.blockedPill"))}</span>${escapeHtml(preview.stage_blocker)}`, { closable: true });
    }
    if (forward) {
      const confirmed = await confirmForwardBidirectional(requireForwardPreview(preview), { pairName: pair.pairName, ...route, visibleRoles: roles });
      if (!await checkCurrent()) return;
      if (!confirmed) {
        await discardPendingAction();
        return;
      }
      const presentation = dockRevision();
      try {
        await invoke("enqueue_forward_bidirectional_sync", confirmed);
        pendingAction = null;
        if (current() && dockRevision() === presentation) showDock(`<span class="pill copy">${escapeHtml(t("syncui.common.pillEnqueued"))}</span>${escapeHtml(t("syncui.bidi.forwardEnqueuedDetail"))}`, { closable: true });
        return true;
      } catch (error) { return showError(t("syncui.bidi.startErrorTitle"), error); }
    }
    const impact = impactOf(preview);
    const confirmed = await choiceModal(
      t("syncui.bidi.localConfirmTitle", { pairName: pair.pairName }),
      bidirectionalRouteHtml(preview.plan, roles, route) +
        impactHtml(preview) + syncEffectBreakdownHtml({ savedReplacements: impact.replacements, savedRemovals: impact.deletes }) + warningsHtml(preview) +
        `<p>${escapeHtml(t("syncui.bidi.localConfirmBackupNote"))}</p>` +
        bidirectionalPlanHtml(preview.plan, roles),
      [{ label: t("syncui.common.cancel"), value: false, cls: "ghost" },
        { label: t("syncui.common.startSync"), value: true, cls: "danger" }],
      { onRender: (body, bar) => {
        wireBidirectionalPlan(body, false);
        syncStartText(bar.lastElementChild, t("syncui.common.startSync"), bidirectionalActionCount(preview.plan));
      } },
    );
    if (!await checkCurrent()) return;
    if (!confirmed) {
      await discardPendingAction();
      return;
    }
    startRun(t("syncui.bidi.syncRunning"));
    try {
      await invoke("run_bidirectional_sync", { effectsConfirmed: true });
      pendingAction = null;
      // Siehe Recovery-Pfad oben: Das Terminalevent darf schneller als diese
      // Antwort sein und bleibt dann die neueste sichtbare Zustandsmeldung.
    } catch (error) {
      endRun();
      showError(t("syncui.bidi.startErrorTitle"), error);
    }
  }

  async function discard() {
    generation += 1;
    if (preparingForward) await invoke("discard_forward_bidirectional_sync");
    return discardPendingAction();
  }

  return { discard, recoverQueueEntry, run };
}
