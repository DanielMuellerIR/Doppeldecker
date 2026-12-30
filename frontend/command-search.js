import { $, escapeHtml } from "./ui-utils.js";
import { currentLanguage, t } from "./i18n.js";
import { isMac } from "./file-clipboard.js";
import { showOwnedModal, hideModal } from "./modal.js";
import { commandList } from "./command-list.js";

function shortcut(keys = "") {
  const de = currentLanguage() === "de";
  return keys.replace(/^M\+/, isMac ? "⌘" : de ? "Strg+" : "Ctrl+")
    .replace("S+", isMac ? "⇧" : de ? "Umschalt+" : "Shift+")
    .replace("Backspace", "⌫");
}

export function showCommands(onMenu, help = false) {
  showOwnedModal("command-search", token => {
    const close = () => hideModal(token);
    const dialog = $("#modal .modal");
    dialog.classList.add("commands");
    $("#modal-title").textContent = help ? t("work.help") : t("work.commands");
    const input = document.createElement("input");
    input.className = "modal-input";
    input.type = "search";
    input.placeholder = t("work.filter");
    input.setAttribute("aria-label", input.placeholder);
    input.setAttribute("aria-controls", "command-results");
    input.setAttribute("role", "combobox");
    input.setAttribute("aria-expanded", "true");
    const results = document.createElement("div");
    results.id = "command-results";
    results.className = "command-results";
    results.setAttribute("role", "listbox");
    const body = $("#modal-body");
    body.replaceChildren(input, results);
    const cancel = document.createElement("button");
    cancel.type = "button";
    cancel.className = "btn ghost";
    cancel.textContent = t("dock.close");
    cancel.onclick = close;
    $("#modal .modal-buttons").replaceChildren(cancel);
    const topics = help ? [
      [t("work.start"), t("work.guide")],
      [t("work.pairs"), t("work.guidePair")],
      [t("toolbar.tool.sync"), t("work.guideSync")],
      [t("sidebar.connections.title"), t("work.guideServer")],
      [t("toolbar.tool.queue"), t("work.guideRescue")],
      [t("toolbar.tool.viewOptions"), t("work.guideView")],
    ] : [];
    const commands = commandList().filter(([id]) => id !== (help ? "help_topics" : "commands"));
    let options = [], selected = -1;
    function select(index) {
      options[selected]?.setAttribute("aria-selected", "false");
      selected = index;
      input.removeAttribute("aria-activedescendant");
      if (options[index]) {
        options[index].setAttribute("aria-selected", "true");
        input.setAttribute("aria-activedescendant", options[index].id);
        options[index].scrollIntoView({ block: "nearest" });
      }
    }
    function render() {
      const query = input.value.toLocaleLowerCase().trim().split(/\s+/);
      const matches = text => query.every(term => text.toLocaleLowerCase().includes(term));
      results.replaceChildren();
      options = [];
      for (const [heading, text] of topics) {
        if (!matches(heading + " " + text)) continue;
        const section = document.createElement("div");
        section.className = "command-help";
        section.setAttribute("role", "note");
        section.innerHTML = "<strong>" + escapeHtml(heading) + "</strong>" + escapeHtml(text);
        results.append(section);
      }
      const hasInfo = Boolean(results.children.length);
      for (const [id, label, keys] of commands) {
        if (!matches(label + " " + shortcut(keys))) continue;
        const entry = document.createElement("button");
        entry.type = "button";
        entry.className = "command-result";
        entry.id = "command-" + id;
        entry.setAttribute("role", "option");
        entry.setAttribute("aria-selected", "false");
        entry.textContent = label;
        if (keys) {
          const key = document.createElement("kbd");
          key.textContent = shortcut(keys);
          entry.append(key);
        }
        entry.onclick = () => { if (hideModal(token)) onMenu(id); };
        results.append(entry);
        options.push(entry);
      }
      if (!results.childElementCount) results.textContent = t("work.empty");
      results.scrollTop = 0;
      select(!hasInfo && input.value.trim() && options.length ? 0 : -1);
    }
    input.oninput = render;
    input.onkeydown = event => {
      if (event.isComposing || !options.length) return;
      if (event.key === "ArrowDown") select((selected + 1) % options.length);
      else if (event.key === "ArrowUp") select(selected <= 0 ? options.length - 1 : selected - 1);
      else if (event.key === "Enter") options[selected]?.click();
      else return;
      event.preventDefault();
    };
    render();
    return { focusTarget: input, onEscape: close };
  });
}
