import { expect, it } from "vitest";
import type { EventResponse } from "./api/types";
import { summarize } from "./events";

function label(type: string, data: Record<string, unknown>): string {
  const event = {
    type: `tech.therealm.fournil.${type}`,
    time: "2026-12-20T10:00:00Z",
    data,
  } as unknown as EventResponse;
  return summarize(event).label;
}

it("names the tickets a stuck ticket waits for and since when", () => {
  const shown = label("ticket.stuck", {
    blockedSince: "2026-12-13T10:00:00Z",
    waitsOn: [
      { forge: "corp", repository: "platform/auth", issue: 3 },
      { forge: "github", repository: "acme/shop", issue: 40 },
    ],
  });

  expect(shown).toBe("Stuck: blocked for 7\u00a0d by auth #3, shop #40");
});

it.each([
  ["ticket.observed", { state: "ready" }, "fournil::ready set"],
  [
    "ticket.moved",
    { to: "awaiting-merge", trigger: "approved" },
    "Approved, waits for a person to merge",
  ],
  ["ticket.moved", { to: "needs-human", trigger: "unknown_profile" }, "Stopped: unknown profile"],
  [
    "ticket.moved",
    { to: "ci", trigger: "head_not_reviewed" },
    "New commits not reviewed, back to CI",
  ],
  [
    "ticket.moved",
    { to: "awaiting-merge", trigger: "merge_held_back" },
    "Changes requested, waits for a person to merge",
  ],
  ["ticket.moved", { to: null, trigger: "issue_closed" }, "Issue closed"],
  ["ticket.moved", { to: null, trigger: "unlabelled" }, "Label removed"],
  [
    "run.ended",
    { role: "author", outcome: "done", costUsd: 1.4, costComplete: true },
    "Author run ended: $1.40",
  ],
  [
    "run.ended",
    { role: "spec_check", outcome: "ready", costUsd: 0.12, costComplete: true },
    "Spec check passed: $0.12",
  ],
  [
    "run.ended",
    { role: "author", end: "crashed", costUsd: null, tokens: 42_000, costComplete: false },
    "Author run crashed: 42K\u00a0tokens, no price, partial",
  ],
  [
    "run.ended",
    { role: "author", end: "tools_unavailable", costUsd: 0, costComplete: true },
    "Author run stopped, tools unavailable: $0.00",
  ],
  ["auto_merge.disabled", { pullRequest: 161 }, "Auto-merge off for #161: not what was approved"],
  [
    "verdict.posted",
    { pullRequest: 161, verdict: "request_changes" },
    "Review on #161: changes requested",
  ],
])("tells a %s event in one sentence", (type, data, sentence) => {
  const shown = label(type, data);

  expect(shown).toBe(sentence);
});
