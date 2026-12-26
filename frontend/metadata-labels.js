import { t } from "./i18n.js";

export const metadataClassLabels = {
  get Mtime() { return t("tools.metadata.mtime"); },
  get Owner() { return t("tools.metadata.owner"); },
  get Acl() { return t("tools.metadata.acl"); },
  get NormalMode() { return t("tools.metadata.normalMode"); },
  get SpecialModeBits() { return t("tools.metadata.specialModeBits"); },
  get Xattrs() { return t("tools.metadata.xattrs"); },
  get ResourceFork() { return t("tools.metadata.resourceFork"); },
  get NamedStreams() { return t("tools.metadata.namedStreams"); },
  get SparseExtents() { return t("tools.metadata.sparseExtents"); },
  get Hardlinks() { return t("tools.metadata.hardlinks"); },
};
