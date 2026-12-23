import { expect, test } from "bun:test";
import { scopeRows, type AuditRow } from "../../frontend/src/features/logs/auditRows";

const row = (id: number, actor: string, action: string, status = "ok"): AuditRow => ({
  id,
  ts: "2026-12-20T12:00:00Z",
  actor,
  action,
  status,
  client_ip: null,
  agent_id: null,
  detail: {},
});

const rows = [
  row(1, "admin", "run_script"),
  row(2, "admin", "view_windows"),
  row(3, "network_gateway", "network_action"),
  row(4, "network_gateway", "network_action", "error"),
  row(5, "agent", "agent_enrollment_claim_auto_approve"),
  row(6, "auth", "login"),
];
const ids = (showSystem: boolean) =>
  scopeRows(rows, "all", false, showSystem).map((item) => item.id);

test("system activity is hidden, but what went wrong is not", () => {
  expect(ids(false)).toEqual([1, 4, 6]);
  expect(ids(true)).toEqual([1, 2, 3, 4, 5, 6]);
});
