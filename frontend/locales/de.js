// Deutscher Sprachkatalog für Doppeldecker — rein statisch gebündelte Teilkataloge, ohne HTML.
import work from "./de/work.js";
import core from "./de/core.js";
import workspace from "./de/workspace.js";
import tools from "./de/tools.js";
import sync from "./de/sync.js";

/** @param {Record<string, string>[]} parts */
function mergeCatalogs(parts) {
  /** @type {Record<string, string>} */
  const merged = {};
  for (const part of parts) {
    for (const [key, value] of Object.entries(part)) {
      if (Object.prototype.hasOwnProperty.call(merged, key)) {
        throw new Error(`Doppelter DE-Katalogschlüssel: ${key}`);
      }
      merged[key] = value;
    }
  }
  return Object.freeze(merged);
}

export default mergeCatalogs([core, workspace, tools, sync, work]);
