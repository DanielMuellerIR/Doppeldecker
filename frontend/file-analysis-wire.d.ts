export type FileAnalysisMode = "checksum" | "duplicates" | "space";
export type FileAnalysisRequestWire =
  | {mode: "checksum", files: [{parent: string, name: string}, {parent: string, name: string}]}
  | {mode: "duplicates" | "space", root: string};

export interface AnalysisItemWire {
  path: string;
  parent: string;
  name: string;
  bytes: number;
}

export interface AnalysisFileWire extends AnalysisItemWire {
  device: number;
  inode: number;
  inode_high: number | null;
  hard_links: number | null;
  mtime: number | null;
  version: string;
}

export interface AnalysisStatsWire {
  entries: number;
  directories: number;
  bytes_read: number;
  issues: number;
}

export interface AnalysisProgressWire {
  client_token: number;
  stats: AnalysisStatsWire;
}

export interface AnalysisReportWire {
  status: "complete" | "partial" | "limited";
  limit: "entries" | "directories" | "depth" | "paths" | "content" | "results" | null;
  stats: AnalysisStatsWire;
  issues: {path: string, code: string, message: string}[];
}

export type FileAnalysisResultWire =
  | { mode: "checksum", equal: boolean, files: {path: string, bytes: number, digest: string}[] }
  | { mode: "duplicates", root: string, groups: {bytes: number, files: AnalysisFileWire[]}[], report: AnalysisReportWire }
  | { mode: "space", root: string, bytes: number, files: AnalysisItemWire[], folders: AnalysisItemWire[], report: AnalysisReportWire };
