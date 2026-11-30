import { delJson, get, postJsonRes } from "../client";

export interface HomeWebDevice {
  device_id: string;
  label: string;
  expires_at: string;
  revoked_at: string | null;
  authorization_current?: boolean;
}

export interface HomeWebSetup {
  setup_url: string;
  setup_qr_svg_base64: string;
  expires_in_seconds: number;
}

export interface HomeWifiCandidate {
  network_id: string;
  label: string;
  ranges: string[];
  wifi_ssids: string[];
  fingerprint: string;
  creation_plan_id?: string;
}
export interface HomeWifiScope {
  version: number;
  revision: number;
  connection_id: string;
  connection_revision: number;
  site_id: string;
  selected_at: string;
  network: HomeWifiCandidate;
}

const home = (id: string) => `/network/households/${encodeURIComponent(id)}`;
const device = (hid: string, did: string) =>
  `${home(hid)}/devices/${encodeURIComponent(did)}/web-protection`;

export const homeWebProtection = {
  wifi: (hid: string) =>
    get<{ scope: HomeWifiScope | null }>(`${home(hid)}/web-protection/home-network`),
  wifiCandidates: (hid: string, cid: string, site: string) =>
    get<{ connection_revision: number; networks: HomeWifiCandidate[] }>(
      `${home(hid)}/controllers/${encodeURIComponent(cid)}/sites/${encodeURIComponent(site)}/phone-networks`,
    ),
  chooseWifi: (
    hid: string,
    body: {
      connection_id: string;
      site_id: string;
      network_id: string;
      expected_connection_revision: number;
      expected_scope_revision: number;
      candidate_fingerprint: string;
      approved: true;
    },
  ) => postJsonRes<{ scope: HomeWifiScope }>(`${home(hid)}/web-protection/home-network`, body),
  devices: (hid: string) =>
    get<{
      devices: HomeWebDevice[];
      service: {
        phase: string;
        activity?: {
          last_saved_at: string | null;
          pending: number;
          known_unsaved: number;
          needs_attention: boolean;
          history_complete: false;
        };
      };
      coverage: "unverified";
    }>(`${home(hid)}/web-protection/devices`),
  setup: (hid: string, did: string) => postJsonRes<HomeWebSetup>(`${device(hid, did)}/setup`, {}),
  remove: (hid: string, did: string) => delJson<{ ok: boolean }>(device(hid, did)),
};

export const homeWifiKey = (hid: string) => ["home-web-protection", hid, "wifi"];
