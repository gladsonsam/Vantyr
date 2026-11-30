import { z } from "zod";
import { get, postJsonRes } from "../client";

const flow = z.object({
  address: z.string().min(1).max(45),
  protocol: z.enum(["tcp", "udp"]),
  port: z.number().int().min(1).max(65535),
});
const plan = z.object({
  network_id: z.string().min(1).max(128),
  flows: z.array(flow).min(1).max(32),
  exceptions: z.array(z.object({ flow })).max(32),
  expires_at: z.iso.datetime({ offset: true }),
});
const state = z.enum(["running", "applied_verified", "restored_verified", "uncertain", "rejected"]);
const preview = z.object({
  plan_id: z.uuid(),
  plan,
  connection_revision: z.number().int().positive(),
  scope_revision: z.number().int().positive(),
  client_verification: z.literal("pending"),
});
const review = z.object({
  plan_id: z.uuid(),
  plan,
  operation_id: z.uuid().nullable(),
  state: state.nullable(),
  has_effects: z.boolean(),
  recovered: z.boolean(),
});
const base = (home: string, router: string) =>
  `/network/households/${encodeURIComponent(home)}/controllers/${encodeURIComponent(router)}/access`;
export type AccessPreview = z.infer<typeof preview>;
export type AccessReview = z.infer<typeof review>;
export const routerAccess = {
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
    z.object({ operation_id: z.uuid(), state }).parse(
      await postJsonRes<unknown>(`${base(home, router)}/${action}`, {
        plan_id: planId,
        request_id: requestId,
        approved: true,
      }),
    ),
};
