import { expect, test } from "bun:test";
import { deepPages, matchScore } from "../../frontend/src/app/shell/commandItems";

const pages = deepPages({ isAdmin: true, showNetwork: true });
const find = (search: string) =>
  pages
    .map((page) => ({ label: page.label, score: matchScore(search, page.label, page.keywords) }))
    .filter((page) => page.score > 0)
    .sort((a, b) => b.score - a.score)
    .map((page) => page.label);

test("pages are found by what people call them", () => {
  expect(find("router")[0]).toBe("Router");
  expect(find("unifi")).toEqual(["Router"]);
  expect(find("ads")).toEqual(["Blocking"]);
  expect(find("log")[0]).toBe("Query log");
  expect(find("dns")).toContain("Redirects");
  expect(find("alerts")[0]).toBe("Alerts");
  expect(find("xyz")).toEqual([]);
});

test("every typed word counts, and a name beats a synonym", () => {
  expect(matchScore("query log", "Query log")).toBeGreaterThan(0);
  expect(matchScore("query cat", "Query log", ["dns"])).toBe(0);
  expect(matchScore("192.168.1.4", "Phone", ["192.168.1.40"])).toBeGreaterThan(0);
  expect(matchScore("dns", "DNS settings")).toBeGreaterThan(
    matchScore("dns", "Redirects", ["dns"]),
  );
});

test("people without the rights aren't offered pages they can't open", () => {
  const labels = deepPages({ isAdmin: false, showNetwork: false }).map((page) => page.label);
  expect(labels).not.toContain("Redirects");
  expect(labels).not.toContain("Alerts");
});
