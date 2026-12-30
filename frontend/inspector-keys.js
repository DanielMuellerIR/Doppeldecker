// WebKit lässt bei abgeschalteter systemweiter Tastaturnavigation Knöpfe
// aus. Im Inspektor ist die Reihenfolge deshalb explizit und endet wieder
// in der Liste. Verdeckte Inhalte geschlossener Details bleiben außen vor.
function stepFocus(panel, listing, event) {
  const targets = [...panel.querySelectorAll("button, summary, input, select, textarea, [tabindex], video, audio")]
    .filter(node => (node.tabIndex >= 0 || node.matches("summary")) && !node.disabled && node.getClientRects().length
      && !node.matches("details:not([open]) > :not(summary), details:not([open]) > :not(summary) *"));
  // Statusmeldungen können per Programm fokussiert sein, gehören aber
  // nicht selbst in die Tabfolge. Von ihrer Position aus weitergehen.
  const direction = event.shiftKey ? Node.DOCUMENT_POSITION_PRECEDING : Node.DOCUMENT_POSITION_FOLLOWING;
  if (event.shiftKey) targets.reverse();
  const next = targets.find(node => event.target.compareDocumentPosition(node) & direction);
  (next || listing).focus();
}

export function handleInspectorKey(event, { panel, body, tab, listing, switchTab, player, move }) {
  if (panel.hidden || event.isComposing || event.altKey || event.defaultPrevented) return false;
  const target = event.target;
  const inPanel = panel.contains(target);
  if (!inPanel && !listing.contains(target)) return false;
  const plain = !event.ctrlKey && !event.metaKey && !event.shiftKey;
  if (plain && event.key === "F4") {
    if (!event.repeat) switchTab(inPanel);
    return true;
  }
  if (event.key === "Tab" && !event.ctrlKey && !event.metaKey) {
    if (inPanel) stepFocus(panel, listing, event);
    else if (!event.shiftKey) tab.focus();
    else return false; // Umschalt+Tab wechselt nach wie vor die Pane.
    return true;
  }
  if (target.matches(".inspector-player input") &&
      (event.code === "KeyK" || event.metaKey || event.ctrlKey || target.matches(".inspector-seek")) &&
      player?.(event)) return true;
  if (target.closest("textarea, select, input, [contenteditable=true]")) {
    if (plain && event.key === "Enter" && target.matches("input[type=checkbox]")) {
      target.click();
      return true;
    }
    return false;
  }
  if (plain && event.key === "Enter" && target.matches("summary, button")) {
    if (!event.repeat) target.click();
    return true;
  }
  if (tab.id === "inspector-info-tab" && plain && ["PageDown", "PageUp"].includes(event.key)) {
    body.scrollTop += Math.max(1, body.clientHeight - 28) * (event.key === "PageDown" ? 1 : -1);
    return true;
  }
  if (target.closest("pre, [role=separator]")) return false;
  if (inPanel && plain && ["ArrowUp", "ArrowDown"].includes(event.key)) {
    listing.focus();
    move(event.key === "ArrowDown" ? 1 : -1);
    return true;
  }
  return Boolean(player?.(event));
}
