import { useEffect, useSyncExternalStore } from "react";
import { fleetServerScope, useVerifiedUser } from "@/hooks/useVerifiedUser";
import {
  isRecallMigrationSettled,
  migrateRecallPreferences,
  preferenceKey,
  subscribeRecallMigration,
} from "@/features/recall/lib/recallRetrieval";
function subscribe(callback: () => void) {
  window.addEventListener("storage", callback);
  window.addEventListener("focus", callback);
  return () => {
    window.removeEventListener("storage", callback);
    window.removeEventListener("focus", callback);
  };
}
/**
 * Never reuse browser-local Recall searches across unverified account/server scopes. The key is withheld
 * (null, like an unverified scope) until this scope's one-time storage copy has been attempted, so saved
 * searches and bookmarks are in place before any reader loads them. The move runs in an effect, not during
 * render; if storage fails the old entries are kept and the copy is retried on the next page load.
 */
export function useRecallPreferenceKey(agentId: string | null) {
  const server = useSyncExternalStore(subscribe, fleetServerScope, () => "");
  const user = useVerifiedUser(server);
  // The resolved scope (server origin + user + agent). Everything below follows it, so switching server
  // with the same user and agent ids runs the move again for the new scope.
  const key = agentId && user ? preferenceKey(user, agentId) : null;
  const ready = useSyncExternalStore(
    subscribeRecallMigration,
    () => (agentId && user ? isRecallMigrationSettled(user, agentId) : false),
    () => false,
  );
  useEffect(() => {
    if (key && agentId && user) migrateRecallPreferences(user, agentId);
  }, [key, agentId, user]);
  return key && ready ? key : null;
}
