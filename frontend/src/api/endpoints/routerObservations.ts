import { z } from "zod";
export const routerApplicationSchema = z.object({
  application_id: z.number().int(),
  category_id: z.number().int(),
  name: z.string().nullable(),
  category_name: z.string().nullable().optional(),
  received_bytes: z.number().nonnegative(),
  transmitted_bytes: z.number().nonnegative(),
});
export const routerClientSchema = z.object({
  id: z.string(),
  device_id: z.uuid().nullable(),
  canonical_key: z.string(),
  label: z.string(),
  address: z.string().nullable(),
  network_id: z.string().nullable(),
  wired: z.boolean().nullable(),
  last_seen: z.number().nullable(),
  connected: z.boolean().optional(),
  applications: z.array(routerApplicationSchema),
});
export const routerObservationsSchema = z.object({
  server_as_of: z.string(),
  truncated: z.boolean(),
  sites: z.array(
    z.object({
      connection_id: z.uuid(),
      router_label: z.string(),
      site_id: z.string(),
      observed_at: z.string(),
      stale: z.boolean(),
      snapshot: z.object({
        clients: z.array(routerClientSchema),
        applications: z.array(routerApplicationSchema),
        traffic_status: z.string(),
        window_start: z.number(),
        window_end: z.number(),
      }),
    }),
  ),
});
export type RouterApplication = z.infer<typeof routerApplicationSchema>;
export type RouterObservedClient = z.infer<typeof routerClientSchema>;
