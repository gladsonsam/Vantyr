import { z } from "zod";
import { get, postJsonRes } from "../client";

const service = z.object({
  configured: z.literal(true),
  server_name: z.string().min(1).max(253),
  certificate_expires_at: z.iso.datetime({ offset: true }),
  phone_verification: z.literal("pending"),
});
const plan = z.object({
  wifi_id: z.string().min(1).max(128),
  wifi_label: z.string().min(1).max(32),
  normalizes_options: z.boolean(),
  network_id: z.string().min(1).max(128),
  radius_address: z.string().min(1).max(45),
  radius_port: z.number().int().min(1).max(65535),
  nas_addresses: z.array(z.string().min(1).max(45)).min(1).max(128),
  expires_at: z.iso.datetime({ offset: true }),
});
const operation = z.enum([
  "running",
  "applied_verified",
  "restored_verified",
  "uncertain",
  "rejected",
]);
const preview = z.object({
  plan_id: z.uuid(),
  plan,
  service,
  connection_revision: z.number().int().positive(),
  scope_revision: z.number().int().positive(),
  phone_verification: z.literal("pending"),
});
const review = z.object({
  plan_id: z.uuid(),
  plan,
  state: operation.nullable(),
  has_effects: z.boolean(),
  recovered: z.boolean(),
});
const base = (home: string, router: string) =>
  `/network/households/${encodeURIComponent(home)}/controllers/${encodeURIComponent(router)}/enterprise`;
export type EnterprisePreview = z.infer<typeof preview>;
export const routerEnterprise = {
  service: async (home: string) =>
    service.parse(
      await get<unknown>(`/network/households/${encodeURIComponent(home)}/personal-wifi`),
    ),
  history: async (home: string, router: string) =>
    z.object({ reviews: z.array(review).max(100) }).parse(await get<unknown>(base(home, router))),
  preview: async (home: string, router: string, revision: number, scopeRevision: number) =>
    preview.parse(
      await postJsonRes<unknown>(`${base(home, router)}/preview`, {
        expected_revision: revision,
        expected_scope_revision: scopeRevision,
      }),
    ),
  change: async (
    home: string,
    router: string,
    action: "apply" | "recover",
    planId: string,
    requestId: string,
  ) =>
    z.object({ operation_id: z.uuid(), state: operation }).parse(
      await postJsonRes<unknown>(`${base(home, router)}/${action}`, {
        plan_id: planId,
        request_id: requestId,
        approved: true,
      }),
    ),
};
