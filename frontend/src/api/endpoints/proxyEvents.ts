import { get } from "@/api/client";
import type {
  ProxyHistoryRequest,
  ProxyHistoryResponse,
  ProxyStatsRequest,
  ProxyStatsResponse,
} from "@/api/types";

const base = (household: string) => `/network/households/${household}/proxy`;

/** The server rejects unknown query keys, so only these are ever sent. */
function query(request: ProxyHistoryRequest): string {
  const params = new URLSearchParams();
  if (request.deviceId) params.set("device_id", request.deviceId);
  if (request.personId) params.set("person_id", request.personId);
  if (request.from) params.set("from", request.from);
  if (request.to) params.set("to", request.to);
  if (request.limit !== undefined) params.set("limit", String(request.limit));
  if (request.cursor) params.set("cursor", request.cursor);
  const text = params.toString();
  return text ? `?${text}` : "";
}

/** Proxy history and counts. `network_admin` or `network_events`; reads need no CSRF. */
export const proxyEventsEndpoints = {
  proxyHistory: (
    household: string,
    request: ProxyHistoryRequest = {},
  ): Promise<ProxyHistoryResponse> => get(`${base(household)}/events${query(request)}`),
  proxyCounts: (household: string, request: ProxyStatsRequest = {}): Promise<ProxyStatsResponse> =>
    get(`${base(household)}/stats${query(request)}`),
};
