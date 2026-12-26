import { t } from "./i18n.js";
import { invoke } from "./tauri-api.js";
import { isStrictWebDavSource } from "./real-mode-ui.js";
import { escapeHtml } from "./ui-utils.js";

/** @typedef {{
 * protocol: string,
 * source?: import("./pane-endpoint.js").BidirectionalEndpointRequest,
 * target?: import("./pane-endpoint.js").BidirectionalEndpointRequest,
 * error?: string,
 * }} RemoteSyncContext */

/** Kapselt Vorschau und lokale Einweg-Ausführung. Der Kern prüft den
 * Simulationsplan und die backendgebundene lokale Vorbereitung erneut.
 * @param {{
 * compare: () => import("./local-sync-wire.js").SyncCompareWire,
 * currentSourceTarget: () => {source: string, target: string},
 * syncScope: () => string,
 * discardPreparation: () => Promise<unknown>,
 * dockRevision?: () => number,
 * ensureContentHash: () => void,
 * prepareRemotePreview: (remote: RemoteSyncContext) => Promise<unknown>,
 * previewAllowed: () => boolean,
 * remoteSyncContext: () => RemoteSyncContext | null,
 * runRemote: (remote: RemoteSyncContext) => Promise<boolean | undefined>,
 * runLocal: (current: () => boolean) => Promise<boolean | undefined>,
 * runMirror: () => Promise<boolean | undefined>,
 * running: () => boolean,
 * showDock: (message: string, options: {closable?: boolean}) => void,
 * showError: (title: string, error: unknown) => void,
 * showPlan: (plan: import("./local-sync-wire.js").SyncPlanWire) => void,
 * syncOptions: () => import("./local-sync-wire.js").SyncOptionsWire,
 * }} dependencies
 */
export function createOneWaySyncUi({
  compare,
  currentSourceTarget,
  syncScope,
  discardPreparation,
  dockRevision = () => 0,
  ensureContentHash,
  prepareRemotePreview,
  previewAllowed,
  remoteSyncContext,
  runRemote,
  runLocal,
  runMirror,
  running,
  showDock,
  showError,
  showPlan,
  syncOptions,
}) {
  let generation = 0;
  let starting = false;
  let pendingPreview = false;

  async function preview() {
    if (starting) {
      pendingPreview = true;
      return;
    }
    const owner = ++generation;
    const remote = remoteSyncContext();
    if (remote && isStrictWebDavSource(remote)) ensureContentHash();
    const scope = syncScope();
    const current = () => owner === generation && scope === syncScope();
    await discardPreparation();
    if (!current()) return;
    const { source, target } = currentSourceTarget();
    if (!source || !target) return;
    if (compare() === "ContentHash") {
      showDock(`<span class="pill update">BLAKE3</span>${escapeHtml(t("syncui.oneWay.readingContent"))}`, {});
    }
    try {
      if (remote?.error) throw new Error(remote.error);
      if (remote) {
        await prepareRemotePreview(remote);
      } else {
        const plan = await invoke("plan_sync", { source, target, options: syncOptions() });
        if (current()) showPlan(plan);
      }
    } catch (error) {
      if (current()) showError(t("syncui.common.errorTitle"), error);
    }
  }

  async function run({ simulate = false } = {}) {
    if (running() || starting) return;
    starting = true;
    const owner = ++generation;
    const scope = syncScope();
    const current = () => owner === generation && scope === syncScope();
    let queued = false;
    try {
      queued = await runCurrent(current, simulate);
      return queued;
    } finally {
      starting = false;
      // Ein Optionswechsel kann den Startscan entwerten, während dessen genau
      // eine entprellte Vorschau ankommt. Für die weiterhin sichtbare Ansicht
      // muss sie danach den aktuellen Scope planen.
      const requested = pendingPreview;
      pendingPreview = false;
      if (requested && !queued && previewAllowed()) await preview();
    }
  }

  /** @param {() => boolean} current @param {boolean} simulate */
  async function runCurrent(current, simulate) {
    const { source, target } = currentSourceTarget();
    const options = syncOptions();
    if (!source || !target) return;
    const remote = remoteSyncContext();
    if (remote?.error) return showError(t("syncui.common.remoteBlocked"), new Error(remote.error));
    // Ein fehlgeschlagenes Remote-Enqueue oder ein noch nicht gestarteter Lauf
    // besitzt weiterhin genau diese Backendvorbereitung. `runRemote` vergleicht sie
    // mit dem aktuellen Endpunkt und verwirft sie nur bei einer echten Abweichung.
    // Lokale Läufe können eine solche Remotevorbereitung dagegen nicht verwenden.
    // Eine Simulation darf selbst bei einem zwischenzeitlichen Wechsel auf
    // den Inhaltssync niemals den echten Startweg erreichen.
    if (remote) return simulate ? false : runRemote(remote);
    if (!simulate) return options.mode === "Mirror" ? runMirror() : runLocal(current);
    await discardPreparation();
    if (!current()) return;
    if (source === target) {
      showDock(`<span class="pill delete">${escapeHtml(t("syncui.oneWay.sameSourceTarget"))}</span>`, { closable: true });
      return;
    }

    let plan;
    if (compare() === "ContentHash") {
      showDock(`<span class="pill update">BLAKE3</span>${escapeHtml(t("syncui.oneWay.readingContent"))}`, {});
    }
    try {
      plan = await invoke("plan_sync", { source, target, options });
    } catch (error) {
      if (current()) showError(t("syncui.common.errorTitle"), error);
      return;
    }
    if (!current()) return;
    showPlan(plan);
    if (plan.actions.length === 0) return;

    try {
      showDock(`<span class="pill copy">${escapeHtml(t("syncui.common.pillEnqueuing"))}</span>${escapeHtml(t("syncui.oneWay.simEnqueuing"))}`, { closable: true });
      const presentation = dockRevision();
      await invoke("run_sync", { source, target, options, expectedPlan: plan, simulation: true });
      if (current() && dockRevision() === presentation) {
        showDock(`<span class="pill copy">${escapeHtml(t("syncui.common.pillEnqueued"))}</span>${escapeHtml(t("syncui.oneWay.simEnqueued"))}`, { closable: true });
      }
      return true;
    } catch (error) {
      showError(t("syncui.common.errorTitle"), error);
    }
  }

  return { preview, run };
}
