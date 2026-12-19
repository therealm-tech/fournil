import { describe, expect, it } from "vitest";
import { grantableRoles, managesMember, managesWorkspace, readsTranscripts } from "./roles";

describe("roles", () => {
  it("lets an owner manage every role", () => {
    expect(grantableRoles("owner")).toEqual(["owner", "admin", "member", "viewer"]);
  });

  it("lets an admin manage only members and viewers", () => {
    expect(grantableRoles("admin")).toEqual(["member", "viewer"]);
  });

  it("keeps an admin from managing another admin", () => {
    expect(managesMember("admin", "admin")).toBe(false);
  });

  it("lets members and viewers manage nobody", () => {
    expect([...grantableRoles("member"), ...grantableRoles("viewer")]).toEqual([]);
  });

  it.each([
    ["owner", true],
    ["admin", true],
    ["member", false],
    ["viewer", false],
  ] as const)("opens the settings pages to a %s: %s", (role, opens) => {
    expect(managesWorkspace(role)).toBe(opens);
  });

  it("keeps transcripts from viewers", () => {
    expect(readsTranscripts("viewer")).toBe(false);
  });
});
