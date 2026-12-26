import { glyph } from "./glyphs.js";
import { t } from "./i18n.js";
import { $, isWindowsLocalPath, pathSegments } from "./ui-utils.js";

// Die Anzeige kürzt nur die Beschriftung. Die Navigation verwendet immer das
// vollständige Präfix des gelisteten Pfades am unveränderten Endpunkt.
export function renderLocation(pane, navigate, edit) {
  const trail = $(".breadcrumbs", pane.el);
  const input = $(".path", pane.el);
  const remote = pane.provider !== "local";
  const profile = pane.profileName || pane.provider.toUpperCase();
  const displayName = path => remote ? null : pane.displayNames?.get(path);
  const windows = isWindowsLocalPath(pane.path, pane.provider);
  const segments = pathSegments(pane.path, pane.provider);
  const current = segments.pop();
  const parents = (windows ? segments : segments.slice(-2))
    .map(({ name, path }) => [displayName(path) || name, path]);
  const label = displayName(pane.path) || current?.name || (remote ? profile : pane.path || t("ws.location.enterPath"));
  const key = JSON.stringify([pane.path, pane.provider, profile, input.title, pane.securityStatus, parents, label]);
  if (trail.dataset.location === key) return;
  trail.dataset.location = key;
  trail.title = remote ? input.title + " · " + pane.path : pane.path;
  const location = glyph(remote ? "server" : "folder");
  trail.replaceChildren(location);

  function part(label, path, className) {
    const button = document.createElement("button");
    button.type = "button";
    button.className = className;
    button.textContent = label;
    button.title = path === null
      ? (windows ? t("ws.location.editPathWindows", { path: pane.path }) : t("ws.location.editPathOther", { path: pane.path }))
      : path;
    button.addEventListener("click", () => path === null ? edit() : navigate(path));
    trail.append(button);
  }

  if (remote && ["plaintext", "tls_identity_unverified"].includes(pane.securityStatus)) {
    const warning = document.createElement("span");
    warning.className = "path-warning";
    warning.textContent = pane.securityStatus === "plaintext" ? t("ws.pane.ftpPlaintextPill") : t("ws.location.identityUnverified");
    trail.append(warning);
  }
  if (remote && current) part(profile, "/", "path-profile");
  for (const [name, path] of parents) part(name, path, windows ? "path-parent path-windows-parent" : "path-parent");
  part(label, null, "path-current");
}
