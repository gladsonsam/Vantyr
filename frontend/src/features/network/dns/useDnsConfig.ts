import { createContext, useContext } from "react";
import type { DnsDesiredView, DnsSupportedView } from "@/api/types";
import type { DnsEditor } from "./dnsEditor";

export interface DnsManagement {
  householdId: string;
  desired: DnsDesiredView | null;
  supported: DnsSupportedView;
  editor: DnsEditor;
}

export const DnsManagementContext = createContext<DnsManagement | null>(null);

/** The saved config and its editor, or null when this person or this page has none. */
export function useOptionalDnsManagement(): DnsManagement | null {
  return useContext(DnsManagementContext);
}
