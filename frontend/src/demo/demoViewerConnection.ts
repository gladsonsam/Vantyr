import { useCallback, useEffect, useRef, useState } from "react";
import type { WsEvent, WsStatus } from "@/api/types";
import type { ViewerConnection, ViewerConnectionOptions } from "@/api/viewerConnection";
import { demoAgents, demoAgentInfo, demoLiveStatus } from "./data";
import { onDemoEvent } from "./demoEvents";
import { createDemoFileSystem, type DemoFsCommand } from "./demoFileSystem";

const LEASE_MESSAGES = ["control_acquire", "control_heartbeat", "control_release"];

/**
 * Demo mode has no server: this stands in for the viewer WebSocket, announcing the fake fleet,
 * drifting its live status, and answering remote-control lease commands locally.
 */
export const useDemoViewerConnection: ViewerConnection = ({
  onMessage,
  onStatusChange,
  enabled = true,
}: ViewerConnectionOptions) => {
  const leases = useRef(new Map<string, string>());
  const msgCbRef = useRef(onMessage);
  const statusCbRef = useRef(onStatusChange);
  // The timers below fire long after render; mirror the latest callbacks here
  // so they never close over a stale render snapshot.
  useEffect(() => {
    msgCbRef.current = onMessage;
    statusCbRef.current = onStatusChange;
  });

  const reportStatus = useCallback((status: WsStatus) => {
    statusCbRef.current?.(status);
  }, []);

  // The synthetic file system answers the file browser's `control` commands.
  const emitDemoEvent = useCallback((event: WsEvent) => msgCbRef.current(event), []);
  const [demoFs] = useState(createDemoFileSystem);
  useEffect(() => () => demoFs.dispose(), [demoFs]);

  const send = useCallback(
    (data: unknown) => {
      const message = data as Record<string, unknown>;
      if (message.type === "control" && message.cmd && typeof message.cmd === "object") {
        const id = String(message.agent_id);
        if (demoAgents.some((agent) => agent.id === id && agent.online))
          demoFs.handle(emitDemoEvent, id, message.cmd as DemoFsCommand);
        return;
      }
      if (!LEASE_MESSAGES.includes(String(message.type))) return;
      const id = String(message.agent_id),
        current = leases.current.get(id);
      const matching = current === message.lease_token;
      let token = current;
      let status: "granted" | "released" | "denied" = "denied";
      if (
        message.type === "control_acquire" &&
        demoAgents.some((agent) => agent.id === id && agent.online)
      ) {
        token = current ?? crypto.randomUUID();
        leases.current.set(id, token);
        status = "granted";
      }
      if (message.type === "control_heartbeat" && current && matching) status = "granted";
      if (message.type === "control_release" && current && matching) {
        leases.current.delete(id);
        status = "released";
      }
      const event: WsEvent = {
        event: "control_lease",
        agent_id: id,
        request_id: typeof message.request_id === "string" ? message.request_id : undefined,
        status,
        ...(status === "granted" ? { lease_token: token, expires_in_ms: 15000 } : {}),
        ...(status === "denied"
          ? { error: "Demo device is offline or the control session ended" }
          : {}),
      };
      queueMicrotask(() => msgCbRef.current(event));
    },
    [demoFs, emitDemoEvent],
  );

  useEffect(() => {
    if (!enabled) {
      reportStatus("disconnected");
      return;
    }
    const emit = (event: WsEvent) => msgCbRef.current(event);

    const offDemoEvent = onDemoEvent(emit);
    reportStatus("connecting");
    const initTimer = setTimeout(() => {
      reportStatus("connected");
      emit({ event: "init", agents: demoAgents });
      for (const [agentId, info] of Object.entries(demoAgentInfo)) {
        emit({ event: "agent_info", agent_id: agentId, data: info });
      }
      for (const [agentId, status] of Object.entries(demoLiveStatus)) {
        if (status.window || status.app) {
          emit({
            event: "window_focus",
            agent_id: agentId,
            title: status.window,
            app: status.app,
          });
        }
        if (status.url) {
          emit({ event: "url", agent_id: agentId, url: status.url });
        }
        if (status.activity === "afk") {
          emit({ event: "afk", agent_id: agentId, idle_secs: status.idleSecs ?? 300 });
        } else if (status.activity === "active") {
          emit({ event: "active", agent_id: agentId });
        }
      }
    }, 250);

    let tick = 0;
    const updateTimer = setInterval(() => {
      const online = demoAgents.filter((a) => a.online);
      const agent = online[tick % online.length];
      tick += 1;
      const status = agent && demoLiveStatus[agent.id];
      if (!agent || !status) return;
      emit({
        event: "window_focus",
        agent_id: agent.id,
        title: status.window,
        app: status.app,
      });
      emit(
        tick % 5 === 0
          ? { event: "afk", agent_id: agent.id, idle_secs: 180 }
          : { event: "active", agent_id: agent.id },
      );
    }, 8_000);

    return () => {
      clearTimeout(initTimer);
      clearInterval(updateTimer);
      offDemoEvent();
      reportStatus("disconnected");
    };
  }, [enabled, reportStatus]);

  return { send };
};
