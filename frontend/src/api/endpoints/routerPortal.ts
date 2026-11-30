import { z } from "zod";
import { get, postJsonRes } from "../client";

const wifi = z.object({
  name: z.string().max(32),
  networkconf_id: z.string().max(128),
  is_guest: z.boolean(),
  enabled: z.boolean().optional(),
});
const site = z.object({
  portal_enabled: z.boolean(),
  auth: z.enum(["none", "custom", "hotspot"]),
  custom_ip: z.string().max(45),
  redirect_to_https: z.boolean().optional(),
  redirect_https: z.boolean().optional(),
});
const siteChange = z.object({ before: z.object({ present: site }), proposed: site });
const wifiChange = z.object({ before: z.object({ present: wifi }), proposed: wifi });
const access = z
  .record(z.string().regex(/^allowed_subnet_([1-9]|[12][0-9]|3[0-2])$/), z.string().max(18))
  .refine((v) => Object.keys(v).length === 32);
const accessChange = z.object({ before: z.object({ present: access }), proposed: access });
const operation = z.object({
  id: z.uuid(),
  kind: z.enum(["apply", "verify", "rollback"]),
  state: z.enum([
    "running",
    "applied_verified",
    "already_applied",
    "restored_verified",
    "already_restored",
    "uncertain",
    "rejected",
  ]),
  reason_code: z.string().nullable(),
});
const preview = z
  .object({
    id: z.uuid(),
    connection_revision: z.number().int().positive(),
    scope_revision: z.number().int().positive().optional(),
    plan: z.object({
      identity: z.object({
        api_doc_version: z.enum([
          "session-existing-wifi-portal-v1",
          "session-created-wifi-portal-v1",
        ]),
        site_id: z.string().max(128),
      }),
      disposition: z.enum(["ready", "needs_manual", "unsupported", "unknown"]),
      expires_at: z.iso.datetime({ offset: true }),
      selected_network_ids: z.array(z.string().max(128)).length(1),
      changes: z.union([
        z.tuple([siteChange, wifiChange]),
        z.tuple([siteChange, wifiChange, accessChange]),
      ]),
      dependencies: z
        .array(
          z.object({
            name: z.string().max(256),
            satisfied: z.boolean(),
            evidence: z.string().max(4096),
          }),
        )
        .max(16),
    }),
  })
  .superRefine(({ plan }, ctx) => {
    const portal = plan.changes[0];
    for (const flag of ["redirect_to_https", "redirect_https"] as const) {
      if (
        (portal.before.present[flag] !== undefined || portal.proposed[flag] !== undefined) &&
        (portal.before.present[flag] !== true || portal.proposed[flag] !== false)
      ) {
        ctx.addIssue({ code: "custom", message: "Invalid welcome-page HTTPS change" });
      }
    }
    const change = plan.changes[1];
    if (plan.identity.api_doc_version === "session-created-wifi-portal-v1") {
      if (change.before.present.enabled !== false || change.proposed.enabled !== true) {
        ctx.addIssue({ code: "custom", message: "Invalid Wi-Fi activation preview" });
      }
    } else if (
      change.before.present.enabled !== undefined ||
      change.proposed.enabled !== undefined
    ) {
      ctx.addIssue({ code: "custom", message: "Unexpected Wi-Fi activation fields" });
    }
  });
const choices = z.object({
  wifi: z
    .array(
      z.object({
        id: z.string().max(128),
        label: z.string().max(32),
        guest: z.boolean().nullable(),
      }),
    )
    .max(100),
  network_label: z.string().max(512),
  connection_revision: z.number().int().positive(),
  scope_revision: z.number().int().positive(),
});
const history = z.object({
  plans: z
    .array(z.object({ id: z.uuid(), created_at: z.string(), operation: operation.nullable() }))
    .max(100),
});
export type PortalPreview = z.infer<typeof preview>;
export type PortalOperation = z.infer<typeof operation>;
const base = (home: string, router: string) =>
  `/network/households/${encodeURIComponent(home)}/controllers/${encodeURIComponent(router)}`;
export const routerPortal = {
  join: async (home: string, router: string, plan: string, scopeRevision: number) =>
    z
      .object({
        ssid: z.string().min(1).max(32),
        passphrase: z.string().min(16).max(63),
        join_qr_svg_base64: z
          .string()
          .min(1)
          .max(131072)
          .regex(/^[A-Za-z0-9+/=]+$/),
        clear_after_seconds: z.literal(60),
      })
      .parse(
        await postJsonRes<unknown>(
          `${base(home, router)}/provisioning/${encodeURIComponent(plan)}/join`,
          {
            expected_scope_revision: scopeRevision,
          },
        ),
      ),
  wifi: async (home: string, router: string) =>
    choices.parse(await get<unknown>(`${base(home, router)}/portal/wifi`)),
  history: async (home: string, router: string) =>
    history.parse(await get<unknown>(`${base(home, router)}/portal/plans`)),
  read: async (home: string, router: string, id: string) =>
    preview.parse(await get<unknown>(`${base(home, router)}/plans/${encodeURIComponent(id)}`)),
  preview: async (
    home: string,
    router: string,
    body: { wifi_id: string; expected_revision: number; expected_scope_revision: number },
  ) => preview.parse(await postJsonRes<unknown>(`${base(home, router)}/portal/preview`, body)),
  change: async (
    home: string,
    router: string,
    action: "apply" | "verify" | "rollback",
    body: { plan_id: string; request_id: string; approved: boolean },
  ) =>
    z
      .object({ operation })
      .parse(await postJsonRes<unknown>(`${base(home, router)}/${action}`, body)),
};
