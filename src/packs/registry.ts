import type { Component } from "solid-js";
import type { ReviewTakeDto } from "../types/review";
import type { PackSlot } from "../lib/packs";
import { divingForge } from "./diving-forge";

export type PackFilter = Readonly<Record<string, string>>;
export type PackData = Record<string, unknown>;

export interface TakeGroup {
  title: string;
  subtitle?: string;
  takes: ReviewTakeDto[];
}

/** Only locally registered views can interpret the opaque payloads on the wire. */
export interface ReviewPack {
  id: string;
  action: string;
  validData(data: PackData): boolean;
  validPayload(payload: PackData): boolean;
  matches(data: PackData | undefined, filter: PackFilter): boolean;
  groupTakes?(takes: ReviewTakeDto[], data: (id: string) => PackData | undefined): TakeGroup[];
  summaryAction?: string;
  SummaryExport?: Component<{ slot: PackSlot }>;
  Filter: Component<{ slot: PackSlot }>;
  Badge: Component<{ data: PackData }>;
  Drawer: Component<{ slot: PackSlot; takeId: string }>;
}

export const reviewPacks: readonly ReviewPack[] = [divingForge];
