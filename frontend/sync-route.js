import { t } from "./i18n.js";
import { escapeHtml } from "./ui-utils.js";

export function syncDirectionLabel(direction) {
  if (direction === "both") return t("sync.direction.both");
  if (direction === "rl") return t("sync.direction.rl");
  return t("sync.direction.lr");
}

export function syncSideRole(side, direction) {
  if (direction === "both") return "";
  return side === (direction === "rl" ? "right" : "left")
    ? t("sync.role.source") : t("sync.role.target");
}

export function syncSideLabel(side, queued = false) {
  if (queued) {
    return side === "left" ? t("syncui.forwardBidi.pairSideLeft") : t("syncui.forwardBidi.pairSideRight");
  }
  return side === "left" ? t("sync.role.left") : t("sync.role.right");
}

export function syncProviderLabel(pane = {}) {
  const { provider, securityStatus } = pane;
  switch (provider?.toLowerCase()) {
    case "local": return t("syncui.common.local");
    case "sftp": return "SFTP";
    case "ftps":
      if (securityStatus === "plaintext") return t("syncui.syncView.protoFtpPlaintext");
      if (securityStatus === "tls_identity_unverified") return t("syncui.syncView.protoFtpsUnverified");
      return "FTPS";
    case "webdav":
    case "web_dav": return "WebDAV";
    case "smb": return "SMB";
    default: return provider || "";
  }
}

export function syncHost(host, port) {
  if (!host) return "";
  const address = host.includes(":") && !host.startsWith("[") ? `[${host}]` : host;
  return port ? `${address}:${port}` : address;
}

export function syncRemotePath(root, path, share) {
  if (!path) return "";
  const parts = [share, root, path].filter(Boolean).flatMap(part => part.split("/").filter(Boolean));
  return "/" + parts.join("/");
}

export function boundSyncEndpoint(root, fallback = "", note = "") {
  const identity = root?.identity;
  if (!identity) return { path: fallback, note };
  const { provider } = root;
  if (!identity.server) return { provider, path: identity.display_path || fallback, note };
  const server = identity.server;
  return {
    provider,
    path: syncRemotePath(server.canonical_root, identity.virtual_root || fallback, server.share),
    host: server.origin || syncHost(server.host, server.port),
    ...(server.transport_security === "plaintext" ? { securityStatus: "plaintext" } : {}),
    note,
  };
}

// Vollständige Pfade als umbrochener Text. Die Reihenfolge entspricht den Panes,
// unabhängig davon, aus welcher Richtung die eigentliche Wirkung kommt.
export function syncRouteHtml({ direction = "lr", left = {}, right = {}, queued = false, paneSides = true } = {}) {
  const card = (side, endpoint) => {
    const role = syncSideRole(side, direction);
    const kind = !role ? "peer" : side === (direction === "rl" ? "right" : "left") ? "source" : "target";
    const path = endpoint.path || t("syncui.route.noPath");
    const connection = [syncProviderLabel(endpoint), endpoint.profileName, endpoint.host].filter(Boolean).join(" · ");
    return `<div class="sync-route-card" data-pane-side="${side}" data-sync-role="${kind}">` +
      `<div class="sync-route-heading"><strong>${escapeHtml(paneSides ? syncSideLabel(side, queued) : role)}</strong>` +
      (paneSides && role ? `<span class="sync-route-role">${escapeHtml(role)}</span>` : "") + "</div>" +
      (connection ? `<small class="sync-route-connection">${escapeHtml(connection)}</small>` : "") +
      `<code class="sync-route-path"${path.length > 200 ? ' tabindex="0"' : ""}><bdi dir="ltr">${escapeHtml(path)}</bdi></code>` +
      (endpoint.note ? `<small class="sync-route-note">${escapeHtml(endpoint.note)}</small>` : "") + "</div>";
  };
  const arrow = direction === "both" ? "↔" : direction === "rl" ? "←" : "→";
  const label = paneSides ? syncDirectionLabel(direction) : t("syncui.route.sourceToTarget");
  return `<div class="sync-route" role="group" aria-label="${escapeHtml(label)}">` +
    `<span class="sync-route-announcement" aria-hidden="true">${escapeHtml(label)}</span>` + card("left", left) + `<span class="sync-route-arrow" aria-hidden="true">${arrow}</span>` + card("right", right) + "</div>";
}

export function oneWayRouteHtml(source, target, context = {}) {
  const direction = context.direction || "lr";
  const from = { ...context.source, ...source };
  const to = { ...context.target, ...target };
  return syncRouteHtml(direction === "rl"
    ? { direction, left: to, right: from }
    : { direction, left: from, right: to, paneSides: Boolean(context.direction) });
}
