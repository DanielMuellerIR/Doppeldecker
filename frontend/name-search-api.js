// @ts-check

import { invoke } from "./tauri-api.js";

/** @typedef {import("./pane-endpoint.js").BidirectionalEndpointRequest} BidirectionalEndpointRequest */
/** @typedef {"any" | "file" | "folder" | "link" | "other"} NameSearchKind */
/** @typedef {{
 * query: string, caseSensitive?: boolean, includeHidden?: boolean, wildcard?: boolean,
 * kind?: NameSearchKind, minBytes?: number, maxBytes?: number,
 * modifiedFrom?: number, modifiedBefore?: number, content?: string
 * }} NameSearchOptions */
/** @typedef {{
 * side: "left" | "right", endpoint: BidirectionalEndpointRequest,
 * sessionGeneration?: number | null, options: NameSearchOptions, clientToken: number
 * }} NameSearchRequest */

/** @param {NameSearchRequest} request */
export const startNameSearch = request => invoke("start_name_search", { request });

/** @param {number} clientToken */
export const cancelNameSearch = clientToken => invoke("cancel_name_search", { clientToken });

/** @param {{
 * endpoint: BidirectionalEndpointRequest, sessionGeneration?: number | null, clientToken: number,
 * hits: {parent: string, name: string, observation: {
 *   kind: NameSearchKind, size: string | null, mtime: number | null,
 *   device: string | null, inode: string | null, inode_high: string | null, provider_version?: string | null
 * }}[]
 * }} request */
export const verifyNameSearchHits = request => invoke("verify_name_search_hits", { request });
