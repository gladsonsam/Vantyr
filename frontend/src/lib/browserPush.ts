import { api } from "@/api";
import { getExistingSubscription, subscribeToPush, subscriptionUsesKey } from "./pwa";

export interface BrowserSubscription {
  endpoint: string;
  keys: { p256dh: string; auth: string };
}

/** Explicit notification/reconnect gesture only. The registrar chooses network
 * or agent consent; these are separate flags on the existing subscription. */
export async function registerBrowserPush<T>(
  publicKey: string,
  save: (subscription: BrowserSubscription) => Promise<T>,
): Promise<T> {
  let existing = await getExistingSubscription();
  const enrollment = existing ? await api.pushSubscriptionStatus(existing.endpoint) : null;
  if (existing && (!enrollment?.registered || !subscriptionUsesKey(existing, publicKey))) {
    await api.pushUnsubscribe(existing.endpoint);
    if (!(await existing.unsubscribe()))
      throw new Error("Couldn’t reconnect this browser. Try again.");
    existing = null;
  }
  const sub = existing ?? (await subscribeToPush(publicKey));
  const json = sub.toJSON();
  if (!json.endpoint || !json.keys?.p256dh || !json.keys?.auth)
    throw new Error("Browser returned an incomplete push subscription.");
  try {
    return await save({
      endpoint: json.endpoint,
      keys: { p256dh: json.keys.p256dh, auth: json.keys.auth },
    });
  } catch (error) {
    if (!existing) await sub.unsubscribe();
    throw error;
  }
}
