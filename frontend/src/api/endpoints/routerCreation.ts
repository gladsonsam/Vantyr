import { z } from "zod";
import { get, postJsonRes } from "../client";
import type { HomeWifiScope } from "./homeWebProtection";

const network = z.object({
  name: z.string().min(1).max(32),
  gateway_cidr: z.string().max(64),
  vlan_id: z.number().int().min(2).max(4094),
  dhcp_start: z.string().max(15),
  dhcp_end: z.string().max(15),
});
const group = z.object({ id: z.string().max(128), name: z.string().max(128) });
const draft = z.object({
  network: z.discriminatedUnion("mode", [
    z.object({ mode: z.literal("existing"), network_id: z.string().max(128) }),
    z.object({ mode: z.literal("new"), settings: network }),
  ]),
  wifi: z.object({
    name: z.string().min(1).max(32),
    user_group_id: z.string().max(128),
    wlan_group_id: z.string().max(128),
    ap_group_ids: z.array(z.string().max(128)).min(1).max(16),
  }),
});
const choices = z.object({
  connection_revision: z.number().int().positive(),
  networks: z.array(group.extend({ dns_ready: z.boolean() })).max(400),
  user_groups: z.array(group).max(400),
  wlan_groups: z.array(group).max(400),
  ap_groups: z.array(group).max(400),
  network_suggestion: network.nullable(),
});
const preview = z.object({
  plan_id: z.uuid(),
  connection_revision: z.number().int().positive(),
  plan: z.object({
    draft,
    dns_address: z.string().max(15),
    expires_at: z.iso.datetime({ offset: true }),
  }),
});
const stage = z.enum([
  "preview",
  "network_creating",
  "network_created",
  "wifi_creating",
  "prepared",
  "uncertain",
  "network_uncertain",
  "wifi_uncertain",
  "recovered",
]);
const history = z.object({
  preparations: z
    .array(
      z.object({ plan_id: z.uuid(), wifi_name: z.string().max(32), stage, expires_at: z.string() }),
    )
    .max(100),
});
const receipt = z.object({ plan_id: z.uuid(), stage });
const base = (home: string, router: string) =>
  `/network/households/${encodeURIComponent(home)}/controllers/${encodeURIComponent(router)}/provisioning`;
export type CreationDraft = z.infer<typeof draft>;
export type NetworkDraft = z.infer<typeof network>;
export type CreationPreview = z.infer<typeof preview>;
export const routerCreation = {
  choices: async (home: string, router: string, site: string, revision: number) =>
    choices.parse(
      await postJsonRes<unknown>(`${base(home, router)}/choices`, {
        site_id: site,
        expected_revision: revision,
      }),
    ),
  preview: async (
    home: string,
    router: string,
    site: string,
    revision: number,
    draft: CreationDraft,
  ) =>
    preview.parse(
      await postJsonRes<unknown>(`${base(home, router)}/preview`, {
        site_id: site,
        expected_revision: revision,
        draft,
      }),
    ),
  prepare: async (home: string, router: string, plan: string, request: string) =>
    receipt.parse(
      await postJsonRes<unknown>(`${base(home, router)}/prepare`, {
        plan_id: plan,
        request_id: request,
        approved: true,
      }),
    ),
  check: async (home: string, router: string, plan: string) =>
    receipt.parse(
      await postJsonRes<unknown>(`${base(home, router)}/check`, {
        plan_id: plan,
        request_id: crypto.randomUUID(),
      }),
    ),
  history: async (home: string, router: string) =>
    history.parse(await get<unknown>(`${base(home, router)}/plans`)),
  select: (home: string, router: string, plan: string, revision: number, scopeRevision: number) =>
    postJsonRes<{ scope: HomeWifiScope }>(`${base(home, router)}/select`, {
      plan_id: plan,
      expected_connection_revision: revision,
      expected_scope_revision: scopeRevision,
      approved: true,
    }),
};
