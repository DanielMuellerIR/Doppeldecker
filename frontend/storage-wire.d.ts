export type StorageCacheKind = "opened" | "diff" | "preview" | "archive";

interface SnapshotCacheUsageWire {
  snapshots: number;
  bytes: number;
  expired: number;
  unclassified: number;
  truncated: boolean;
}

export interface StorageOverviewWire {
  caches: Array<{
    kind: StorageCacheKind;
    usage: { Ok: SnapshotCacheUsageWire; Err?: never } | { Err: { code: string; message: string }; Ok?: never };
  }>;
  remoteEdits: number;
  queue: { reviewOperations: number; tempPaths: number; backupPaths: number } | null;
}
