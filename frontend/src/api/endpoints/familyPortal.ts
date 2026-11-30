import { z } from "zod";
import { get, patchJson, putJson } from "../client";

export const familyMemberSchema = z.object({
  id: z.uuid(),
  display_name: z.string().max(320),
  person_id: z.uuid().nullable(),
  revision: z.number().int().nonnegative(),
  state: z.enum(["pending", "approved", "revoked"]),
});
export type FamilyMember = z.infer<typeof familyMemberSchema>;
const settingsSchema = z.object({
  enabled: z.boolean(),
  revision: z.number().int().nonnegative(),
  identity_provider_available: z.boolean(),
  callback_url: z.url().nullable(),
  login_path: z.string().regex(/^\/api\/family\/[0-9a-f-]+\/login$/),
  members: z.array(familyMemberSchema).max(128),
});
const path = (home: string) => `/network/households/${encodeURIComponent(home)}/family`;
export const familyKey = (home: string) => ["family-portal", home] as const;
export const familyPortal = {
  settings: async (home: string) => settingsSchema.parse(await get<unknown>(path(home))),
  configure: async (home: string, enabled: boolean, expected_revision: number) =>
    settingsSchema.parse(await putJson<unknown>(path(home), { enabled, expected_revision })),
  approve: async (home: string, member: FamilyMember, enabled: boolean, person_id: string | null) =>
    settingsSchema.parse(
      await patchJson<unknown>(`${path(home)}/members/${encodeURIComponent(member.id)}`, {
        enabled,
        person_id,
        expected_revision: member.revision,
      }),
    ),
};
