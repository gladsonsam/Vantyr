import type { DashboardRole } from "@/api/types";

export const ROLE_OPTIONS: { label: string; value: DashboardRole; description: string }[] = [
  { label: "Viewer", value: "viewer", description: "Can look, not change anything" },
  { label: "Operator", value: "operator", description: "Can also control devices and run scripts" },
  { label: "Admin", value: "admin", description: "Can change everything" },
];
