import { describe, expect, it } from "vitest";
import {
  attentionLabel,
  boardOrder,
  countByGroup,
  groupOf,
  oldestAttention,
  stateDetail,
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
    ["spec-check", "queue"],
    ["blocked", "queue"],
    ["merged", "merged"],
  ] as const)("puts a %s ticket in %s", (state, group) => {
    expect(groupOf(state)?.id).toBe(group);
  });

  it("leaves a closed ticket off the Board", () => {
    expect(groupOf("closed")).toBeUndefined();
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

describe("boardOrder", () => {
  it("puts what waits on a person first, the blocked tickets last in the queue", () => {
    const tickets = [
      makeTicket("api", 1, "merged", { state: "merged" }),
      makeTicket("api", 2, "blocked", { state: "blocked", since: minutesAgo(90) }),
      makeTicket("api", 3, "queued", { state: "queued", since: minutesAgo(10) }),
      makeTicket("api", 4, "person", { state: "needs-human" }),
    ];

    const order = [...tickets].sort(boardOrder).map((ticket) => ticket.title);

    expect(order).toEqual(["person", "queued", "blocked", "merged"]);
  });

  it("puts the older ticket first within a group", () => {
    const tickets = [
      makeTicket("api", 1, "recent", { state: "running", since: minutesAgo(5) }),
      makeTicket("api", 2, "older", { state: "running", since: minutesAgo(50) }),
    ];

    const order = [...tickets].sort(boardOrder).map((ticket) => ticket.title);

    expect(order).toEqual(["older", "recent"]);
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

  it("names the spec check of a queued ticket", () => {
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
