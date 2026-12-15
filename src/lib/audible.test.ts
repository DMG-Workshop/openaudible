import { describe, expect, it } from "vitest";
import { formatMinutes, USERNAME_LOGIN_DOMAINS } from "./api";

describe("formatMinutes", () => {
  it("formats hours and minutes", () => {
    expect(formatMinutes(615)).toBe("10h 15m");
    expect(formatMinutes(45)).toBe("45m");
    expect(formatMinutes(null)).toBe("—");
  });
});

describe("username sign-in", () => {
  it("is limited to US, UK and Germany", () => {
    expect(USERNAME_LOGIN_DOMAINS.sort()).toEqual(["co.uk", "com", "de"]);
  });
});
