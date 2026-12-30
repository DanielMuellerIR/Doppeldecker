import type { BidirectionalEndpointRequest } from "./pane-endpoint.js";

export interface FilePreviewRequest {
  endpoint: BidirectionalEndpointRequest;
  path: string;
  requestId?: string;
  downloadBytes?: number;
}

export type PreviewContent =
  | { kind: "text"; text: string }
  | { kind: "image"; data_url: string; width: number; height: number }
  | { kind: "media"; mime: string; data: string }
  | { kind: "stream"; url: string; mime: string; id: string }
  | { kind: "download"; reason: string }
  | { kind: "pdf"; pages: string[]; total_pages: number | null }
  | { kind: "unsupported"; reason: string };

export interface FilePreviewWire {
  bytes: number;
  content: PreviewContent;
  limitations: string[];
}

export type TagInspectionResultWire =
  | { kind: "unavailable" | "unsupported" }
  | { kind: "download"; bytes: number; reason: string }
  | { kind: "report"; report: TagInspectionWire; limitations: string[] };

export interface TagInspectionWire {
  formatDisplayName: string;
  formatVersion: string | null;
  detectionNote: string | null;
  isTruncated: boolean;
  warnings: { message: string }[];
  sections: { title: string; fields: { key: string | null; label: string; value: string }[] }[];
  tables: { id: string; title: string; columns: string[]; firstPage: { rows: string[][]; hasMore: boolean } }[];
  textPreviews: { title: string; text: string; isTruncated: boolean }[];
  embeddedItems: { displayName: string; byteSize: number | null; mimeType: string | null }[];
}
