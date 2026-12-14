import { describe, expect, it } from "vitest";
import { makeRun } from "./fake/data";
import { roleSummary, runMatches, runOutcome } from "./runs";

describe("runOutcome", () => {
  it("names a reviewer's request for changes", () => {
    expect(runOutcome(makeRun("a1", null, { outcome: "request_changes" }))).toEqual({
      label: "Changes requested",
      tone: "ember",
    });
  });

  it("falls back on how the run ended when its agent gave no outcome", () => {
    expect(runOutcome(makeRun("a1", null, { outcome: null, end: "budget_spent" }))).toEqual({
      label: "Budget spent",
      tone: "alert",
    });
  });

  it("spells out an outcome it does not know", () => {
    expect(runOutcome(makeRun("a1", null, { outcome: "gave_up" }))?.label).toBe("gave up");
  });

  it("has nothing to say of a run still going", () => {
    expect(runOutcome(makeRun("a1", null, { outcome: null, end: null }))).toBeUndefined();
  });
});

describe("roleSummary", () => {
  it("counts the runs of each role, the busiest first", () => {
    const runs = [
      makeRun("a1", null, { role: "reviewer" }),
      makeRun("a2", null),
      makeRun("a3", null),
    ];

    expect(roleSummary(runs)).toBe("2 author · 1 reviewer");
  });

  it("says nothing when no run was made", () => {
    expect(roleSummary([])).toBe("");
  });
});

describe("runMatches", () => {
  const run = makeRun("7f3a2c", "api#147", { releaseVersion: null });
  const ticket = { issue: 147, title: "Webhook delivery table" };

  it.each([
    ["the issue number", "#147"],
    ["part of the title, in any case", "webhook"],
    ["part of the run id", "7f3a2c"],
    ["nothing", "  "],
  ])("finds a run by %s", (_, typed) => {
    expect(runMatches(run, ticket, typed)).toBe(true);
  });

  it("leaves out a run that matches nothing typed", () => {
    expect(runMatches(run, ticket, "refund")).toBe(false);
  });

  it("finds a release run by its version", () => {
    expect(runMatches(makeRun("b1", null, { releaseVersion: "0.3.2" }), undefined, "0.3")).toBe(
      true,
    );
  });
});
