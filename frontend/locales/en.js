// English locale catalog for Doppeldecker — static ES module sub-catalogs, strictly plain text (no HTML).
import work from "./en/work.js";
import core from "./en/core.js";
import workspace from "./en/workspace.js";
import tools from "./en/tools.js";
import sync from "./en/sync.js";

/** @param {Record<string, string>[]} parts */
function mergeCatalogs(parts) {
  /** @type {Record<string, string>} */
  const merged = {};
  for (const part of parts) {
    for (const [key, value] of Object.entries(part)) {
      if (Object.prototype.hasOwnProperty.call(merged, key)) {
        throw new Error(`Duplicate EN catalog key: ${key}`);
      }
      merged[key] = value;
    }
  }
  return Object.freeze(merged);
}

export default mergeCatalogs([core, workspace, tools, sync, work]);
