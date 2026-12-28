import { describe, expect, it } from "vitest";
import {
  attentionLabel,
  countByGroup,
  groupOf,
  inProgress,
  oldestAttention,
  stateDetail,
  upNext,
} from "./board";
import { makeTicket, minutesAgo } from "./fake/data";

describe("groupOf", () => {
  it.each([
    ["waiting-user", "person"],
    ["needs-human", "person"],
    ["awaiting-merge", "person"],
    ["running", "build"],
    ["publishing", "build"],
    ["ci", "ci"],
    ["review", "review"],
    ["merging", "review"],
    ["spec-check", "build"],
    ["queued", "queue"],
    ["blocked", "queue"],
    ["merged", "merged"],
  ] as const)("puts a %s ticket in %s", (state, group) => {
    expect(groupOf({ state })?.id).toBe(group);
  });

  it("leaves a closed ticket off the Board", () => {
    expect(groupOf({ state: "closed" })).toBeUndefined();
  });

  it("puts a ticket blocked for too long with those that need a person", () => {
    const attention = { reason: "stuck", questions: [], since: minutesAgo(5) } as const;

    expect(groupOf({ state: "blocked", attention: { ...attention, questions: [] } })?.id).toBe(
      "person",
    );
  });
});

describe("countByGroup", () => {
  it("counts the tickets of each group", () => {
    const tickets = [
      makeTicket("api", 1, "a", { state: "running" }),
      makeTicket("api", 2, "b", { state: "publishing" }),
      makeTicket("api", 3, "c", { state: "waiting-user" }),
    ];

    const counts = countByGroup(tickets);

    expect(counts).toEqual({ person: 1, build: 2, ci: 0, review: 0, queue: 0, merged: 0 });
  });
});

describe("inProgress", () => {
  it("puts what waits on a person first and leaves out the tickets that wait their turn", () => {
    const tickets = [
      makeTicket("api", 1, "running", { state: "running" }),
      makeTicket("api", 2, "blocked", { state: "blocked" }),
      makeTicket("api", 3, "queued", { state: "queued" }),
      makeTicket("api", 4, "person", { state: "needs-human" }),
    ];

    const order = inProgress(tickets).map((ticket) => ticket.title);

    expect(order).toEqual(["person", "running"]);
  });

  it("puts the older ticket first within a group", () => {
    const tickets = [
      makeTicket("api", 1, "recent", { state: "running", since: minutesAgo(5) }),
      makeTicket("api", 2, "older", { state: "running", since: minutesAgo(50) }),
    ];

    const order = inProgress(tickets).map((ticket) => ticket.title);

    expect(order).toEqual(["older", "recent"]);
  });
});

describe("upNext", () => {
  it("puts the ticket ready for the longest first, blocked or not", () => {
    const tickets = [
      makeTicket("api", 1, "recent", { state: "queued", readyAt: minutesAgo(5) }),
      makeTicket("api", 2, "oldest", { state: "blocked", readyAt: minutesAgo(90) }),
      makeTicket("api", 3, "older", { state: "ready", readyAt: minutesAgo(50) }),
    ];

    const order = upNext(tickets).map((ticket) => ticket.title);

    expect(order).toEqual(["oldest", "older", "recent"]);
  });

  it("puts the most urgent ticket first, and those with no priority last", () => {
    const tickets = [
      makeTicket("api", 1, "none", { readyAt: minutesAgo(90) }),
      makeTicket("api", 2, "low", { readyAt: minutesAgo(60), priority: { label: "P2", rank: 2 } }),
      makeTicket("api", 3, "high", { readyAt: minutesAgo(5), priority: { label: "P1", rank: 1 } }),
      makeTicket("api", 4, "older high", {
        readyAt: minutesAgo(30),
        priority: { label: "P1", rank: 1 },
      }),
    ];

    const order = upNext(tickets).map((ticket) => ticket.title);

    expect(order).toEqual(["older high", "high", "low", "none"]);
  });
});

describe("stateDetail", () => {
  it("counts a ticket's questions", () => {
    const ticket = makeTicket("api", 1, "a", {
      state: "waiting-user",
      attention: {
        reason: "questions",
        questions: ["Which currency?", "Convert old orders?"],
        since: minutesAgo(5),
      },
    });

    expect(stateDetail(ticket)).toBe("2 questions");
  });

  it("says why a ticket stopped", () => {
    const ticket = makeTicket("api", 1, "a", {
      state: "needs-human",
      attention: { reason: "stopped", questions: [], detail: "Budget spent", since: minutesAgo(5) },
    });

    expect(stateDetail(ticket)).toBe("Budget spent");
  });

  it("names what stopped a ticket from its code rather than its long reason", () => {
    const ticket = makeTicket("api", 1, "a", {
      state: "needs-human",
      attention: {
        reason: "stopped",
        questions: [],
        detail: "Two profile labels, cheap and local: keep one.",
        trigger: "profile_labels_conflict",
        since: minutesAgo(5),
      },
    });

    expect(stateDetail(ticket)).toBe("Two profile labels");
  });

  it("says a ticket that spent its budget gets no other attempt", () => {
    const ticket = makeTicket("api", 1, "a", {
      state: "ci",
      budgetUsd: 3,
      cost: { usd: 3.6, tokens: 10, unpricedRuns: 0, complete: true },
    });

    expect(stateDetail(ticket)).toBe("Over budget: no next attempt");
  });

  it("names the spec check of a ticket", () => {
    expect(stateDetail(makeTicket("api", 1, "a", { state: "spec-check" }))).toBe("Spec check");
  });

  it("adds nothing to a running ticket", () => {
    expect(stateDetail(makeTicket("api", 1, "a", { state: "running" }))).toBeUndefined();
  });
});

describe("attentionLabel", () => {
  it("says a pull request waits for its merge, whatever its detail", () => {
    const ticket = makeTicket("api", 1, "a", {
      state: "awaiting-merge",
      attention: { reason: "to_merge", questions: [], detail: "PR !41", since: minutesAgo(5) },
    });

    expect(attentionLabel(ticket)).toBe("To merge");
  });

  it("has nothing to say of a ticket nobody waits on", () => {
    expect(attentionLabel(makeTicket("api", 1, "a"))).toBeUndefined();
  });
});

describe("oldestAttention", () => {
  it("finds the ticket that has waited longest on a person", () => {
    const longest = minutesAgo(600);
    const tickets = [
      makeTicket("api", 1, "a", {
        attention: { reason: "questions", questions: ["?"], since: minutesAgo(5) },
      }),
      makeTicket("api", 2, "b", {
        attention: { reason: "stopped", questions: [], since: longest },
      }),
      makeTicket("api", 3, "c"),
    ];

    expect(oldestAttention(tickets)).toBe(longest);
  });

  it("finds none when nobody is waited on", () => {
    expect(oldestAttention([makeTicket("api", 1, "a")])).toBeUndefined();
  });
});
