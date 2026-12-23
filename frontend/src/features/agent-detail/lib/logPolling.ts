import { errorText, isApiError } from "@/api";

export const LOG_POLL_MS = 2000;

/** A 4xx (other than timeout/rate-limit) won't fix itself by retrying: authorisation, missing module, etc. */
export function isDefinitiveFailure(error: unknown): boolean {
  if (!isApiError(error)) return false;
  const s = error.status;
  return s >= 400 && s < 500 && s !== 408 && s !== 429;
}

/** The device didn't answer in time. Each attempt waits long, so asking again is left to the reader. */
const noAnswer = (error: unknown) =>
  isApiError(error) && (error.status === 504 || error.status === 408);

/** Poll interval for the live tail: stops while asking again by itself is no use. */
export function logPollInterval(autoRefresh: boolean, error: unknown): number | false {
  return autoRefresh && !isDefinitiveFailure(error) && !noAnswer(error) ? LOG_POLL_MS : false;
}

export function logRetry(failureCount: number, error: unknown): boolean {
  return !isDefinitiveFailure(error) && failureCount < (noAnswer(error) ? 1 : 2);
}

/** Why there is no log, in one or two lines. */
export function logProblem(error: unknown): { title: string; detail?: string } {
  const code = isApiError(error) ? (error.payload as { code?: unknown } | undefined)?.code : null;
  if (code === "nobody_signed_in")
    return { title: "Nobody is signed in on this PC, so its logs can’t be read right now." };
  if (code === "timeout" || noAnswer(error)) return { title: "The PC didn’t answer." };
  return { title: "Couldn’t load the log", detail: errorText(error) };
}
