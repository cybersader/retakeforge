import type { ReviewPack } from "../registry";
import { DivingBadge, DivingFilter, DivingPackEditor, DivingSummaryExport } from "./DivingPackViews";
import { groupDives, isDivingData, isDivingInput } from "./types";

export const divingForge: ReviewPack = {
  id: "diving-forge",
  action: "Dive note",
  validData: isDivingData,
  validPayload: isDivingInput,
  matches(data, filter) {
    const code = filter.code?.trim().toLowerCase();
    return (!filter.board || data?.board === filter.board) &&
      (!code || (typeof data?.dive_code === "string" && data.dive_code.toLowerCase().includes(code)));
  },
  groupTakes: groupDives,
  summaryAction: "Export notes",
  SummaryExport: DivingSummaryExport,
  Filter: DivingFilter,
  Badge: DivingBadge,
  Drawer: DivingPackEditor,
};
