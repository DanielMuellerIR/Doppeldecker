// @ts-check
import { invoke } from "./tauri-api.js";

/** @param {import("./file-analysis-wire.js").FileAnalysisRequestWire} request @param {number} clientToken */
export const analyzeFiles = (request, clientToken) => invoke("analyze_files_in_window", { request, clientToken });

/** @param {number} clientToken */
export const cancelFileAnalysis = clientToken => invoke("cancel_file_analysis", { clientToken });
