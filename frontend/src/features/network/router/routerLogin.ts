import { isApiError } from "@/api";

export type RouterLoginMode = "session" | "api_key";

export type RouterLogin = {
  mode: RouterLoginMode;
  username: string;
  password: string;
  key: string;
};

export function loginReady({ mode, username, password, key }: RouterLogin) {
  return mode === "session" ? !!username.trim() && !!password : !!key.trim();
}

/** The request for a new login. The server refuses a different sign-in method than the saved one. */
export function replaceLoginBody(revision: number, login: RouterLogin) {
  return {
    expected_revision: revision,
    ...(login.mode === "session"
      ? { username: login.username, password: login.password }
      : { api_key: login.key }),
  };
}

/** Says what to do, never echoing anything the person typed. */
export function replaceLoginError(error: unknown): string {
  if (isApiError(error)) {
    if (error.status === 409 && /running/i.test(error.message))
      return "The router is busy with a change. Try again in a minute.";
    if (error.status === 409) return "The router was updated. Close this and try again.";
    if (error.status === 400) return "Check the login and try again.";
    if (error.status === 403) return "Only a parent can change the router login.";
  }
  return "The login wasn’t saved. Try again.";
}

/** Discovery fails this way when the console refuses the saved login. */
export function loginRefused(error: unknown): boolean {
  if (!isApiError(error)) return false;
  const payload = error.payload as { code?: unknown } | undefined;
  return payload?.code === "controller_auth_denied";
}
