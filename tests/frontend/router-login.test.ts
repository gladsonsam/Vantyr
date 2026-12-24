import { describe, expect, test } from "bun:test";
import { ApiError } from "../../frontend/src/api";
import {
  loginRefused,
  replaceLoginBody,
  replaceLoginError,
} from "../../frontend/src/features/network/router/routerLogin";

const login = {
  mode: "session" as const,
  username: "ana",
  password: "pw",
  key: "",
};

describe("changing the router login", () => {
  test("sends only the fields for the chosen method", () => {
    expect(replaceLoginBody(4, login)).toEqual({
      expected_revision: 4,
      username: "ana",
      password: "pw",
    });
    expect(
      replaceLoginBody(4, { ...login, mode: "api_key", key: "k" }),
    ).toEqual({
      expected_revision: 4,
      api_key: "k",
    });
  });

  test("errors say what to do and never repeat the server text", () => {
    const busy = new ApiError("controller operation is running", 409);
    expect(replaceLoginError(busy)).toContain("Try again");
    expect(
      replaceLoginError(new ApiError("secret-ish detail", 500)),
    ).not.toContain("secret");
  });

  test("spots a refused saved login", () => {
    expect(
      loginRefused(new ApiError("x", 503, { code: "controller_auth_denied" })),
    ).toBe(true);
    expect(
      loginRefused(new ApiError("x", 503, { code: "controller_unavailable" })),
    ).toBe(false);
  });
});
