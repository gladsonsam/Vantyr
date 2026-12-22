import { useMemo } from "react";
import { useQuery } from "@tanstack/react-query";
import { networkQueries } from "@/api/queries/network";

/** The name behind an id, or `fallback` for something that has been deleted. */
export interface HouseholdNames {
  device: (id: string, fallback?: string) => string;
  person: (id: string, fallback?: string) => string;
}

/** Records and policies store ids. This turns them into the names people gave their devices and family. */
export function useHouseholdNames(household: string): HouseholdNames {
  const devices = useQuery(networkQueries.devices(household));
  const persons = useQuery(networkQueries.persons(household));
  return useMemo(() => {
    const deviceNames = new Map((devices.data?.devices ?? []).map((d) => [d.id, d.label]));
    const personNames = new Map((persons.data?.persons ?? []).map((p) => [p.id, p.display_name]));
    return {
      device: (id, fallback = "Unknown device") => deviceNames.get(id) ?? fallback,
      person: (id, fallback = "Unknown person") => personNames.get(id) ?? fallback,
    };
  }, [devices.data, persons.data]);
}
