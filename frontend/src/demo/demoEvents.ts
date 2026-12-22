import type { WsEvent } from "@/api/types";
import { demoAgentInfo, demoAgents } from "./data";

type Listener = (event: WsEvent) => void;

const listeners = new Set<Listener>();

/** The simulated live feed listens here for things the fake REST API sets in motion. */
export function onDemoEvent(listener: Listener): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

const emit: Listener = (event) => {
  for (const listener of listeners) listener(event);
};

function connect(id: string, version?: string) {
  const agent = demoAgents.find((candidate) => candidate.id === id);
  if (!agent) return;
  const now = new Date().toISOString();
  Object.assign(agent, { online: true, connected_at: now, last_seen: now });
  if (version) agent.agent_version = version;
  demoAgentInfo[id] = {
    ...demoAgentInfo[id],
    agent_version: agent.agent_version ?? undefined,
    uptime_secs: 60,
  };
  emit({ event: "agent_connected", agent_id: id, name: agent.name, connected_at: now });
  emit({ event: "agent_info", agent_id: id, data: demoAgentInfo[id] });
}

/** A sleeping demo device takes a few seconds to answer the wake signal. */
export function demoWake(id: string) {
  setTimeout(() => connect(id), 5000);
}

/** A demo update downloads, drops the connection, and comes back on the new version. */
export function demoUpdate(id: string, version: string) {
  setTimeout(() => {
    const agent = demoAgents.find((candidate) => candidate.id === id);
    if (!agent) return;
    agent.online = false;
    emit({ event: "agent_disconnected", agent_id: id, disconnected_at: new Date().toISOString() });
  }, 3000);
  setTimeout(() => connect(id, version), 8000);
}
