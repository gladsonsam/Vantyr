import { describe, expect, test } from "bun:test";
import { shortUserName } from "../../frontend/src/features/fleet/lib/fleetUtils";

describe("shortUserName", () => {
  test("drops the computer or domain in front of a Windows user", () => {
    expect(shortUserName("SITTING-ROOM\\User")).toBe("User");
    expect(shortUserName("NT AUTHORITY\\SYSTEM")).toBe("SYSTEM");
  });
  test("keeps plain names and tolerates nothing", () => {
    expect(shortUserName("sam")).toBe("sam");
    expect(shortUserName(null)).toBe("");
  });
  test("the computer's own account is nobody", () => {
    expect(shortUserName("WORKGROUP\\SITTING-ROOM$")).toBe("");
    expect(shortUserName("SITTING-ROOM$ ")).toBe("");
  });
});
