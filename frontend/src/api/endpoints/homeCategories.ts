import { get, postJsonRes } from "../client";

export interface HomeCategorySetup {
  ready: boolean;
  enabled: boolean;
  category_count: number;
  last_updated_at: string | null;
  update_failed: boolean;
  phase: "idle" | "downloading" | "importing" | "ready" | "error" | "interrupted" | "unknown";
  builtin_source: boolean;
  can_prepare: boolean;
  unavailable_reason: "instance_admin_required" | "custom_source" | null;
}

const path = (home: string) => `/network/households/${encodeURIComponent(home)}/category-setup`;
export const homeCategories = {
  status: (home: string) => get<HomeCategorySetup>(path(home)),
  prepare: (home: string) => postJsonRes<{ accepted: true }>(path(home), { approved: true }),
};
export const homeCategoryKey = (home: string) => ["home-categories", home];
