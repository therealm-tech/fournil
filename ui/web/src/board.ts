import type { TicketStateResponse, TicketSummaryResponse } from "./api/types";
import { plural } from "./format";

/** Where a ticket stands on the Board, from what it waits for. */
export type Group = "person" | "build" | "ci" | "review" | "queue" | "merged";

export interface GroupInfo {
  id: Group;
  /** The filter's name. */
  label: string;
  /** What a ticket's state reads in the table. */
  chip: string;
  states: readonly TicketStateResponse[];
}

export const GROUPS: readonly GroupInfo[] = [
  {
    id: "person",
    label: "Needs a person",
    chip: "Needs a person",
    states: ["waiting-user", "needs-human", "awaiting-merge"],
  },
  { id: "build", label: "Build", chip: "Running", states: ["running", "publishing"] },
  { id: "ci", label: "CI", chip: "CI", states: ["ci"] },
  { id: "review", label: "Review", chip: "Review", states: ["review", "merging"] },
  {
    id: "queue",
    label: "Queue",
    chip: "Queue",
    states: ["ready", "spec-check", "queued", "blocked"],
  },
  { id: "merged", label: "Merged", chip: "Merged", states: ["merged"] },
];

/** Every state of a ticket Fournil has not finished with. */
export const OPEN_STATES = GROUPS.filter((group) => group.id !== "merged")
  .flatMap((group) => group.states)
  .join(",");

const BY_STATE = new Map(
  GROUPS.flatMap((group) => group.states.map((state) => [state, group] as const)),
);

export function groupOf(state: TicketStateResponse): GroupInfo | undefined {
  return BY_STATE.get(state);
}

export function isGroup(value: string | undefined): value is Group {
  return GROUPS.some((group) => group.id === value);
}

export function countByGroup(tickets: readonly TicketSummaryResponse[]): Record<Group, number> {
  const counts: Record<Group, number> = {
    person: 0,
    build: 0,
    ci: 0,
    review: 0,
    queue: 0,
    merged: 0,
  };
  for (const ticket of tickets) {
    const group = groupOf(ticket.state);
    if (group) counts[group.id] += 1;
  }
  return counts;
}

const ORDER = new Map(GROUPS.map((group, index) => [group.id, index]));

function sinceTime(ticket: TicketSummaryResponse): number {
  return ticket.since ? new Date(ticket.since).getTime() : Number.POSITIVE_INFINITY;
}

/** What waits on a person first, then the work in flight, the queue, and what has merged. */
export function boardOrder(a: TicketSummaryResponse, b: TicketSummaryResponse): number {
  const byGroup =
    (ORDER.get(groupOf(a.state)?.id ?? "merged") ?? 0) -
    (ORDER.get(groupOf(b.state)?.id ?? "merged") ?? 0);
  if (byGroup !== 0) return byGroup;
  const blocked = Number(a.state === "blocked") - Number(b.state === "blocked");
  return blocked !== 0 ? blocked : sinceTime(a) - sinceTime(b);
}

/** The line under a ticket's state: why a person is needed, or which step it is at. */
export function stateDetail(ticket: TicketSummaryResponse): string | undefined {
  const attention = ticket.attention;
  if (attention) {
    return attention.reason === "to_merge"
      ? (attention.detail ?? "To merge")
      : attentionLabel(ticket);
  }
  switch (ticket.state) {
    case "spec-check":
      return "Spec check";
    case "ready":
      return "Ready";
    case "publishing":
      return "Opening the pull request";
    case "merging":
      return "Merging";
    default:
      return undefined;
  }
}

/** Why a person is needed, in a word or two: a chip's text. */
export function attentionLabel(ticket: TicketSummaryResponse): string | undefined {
  const attention = ticket.attention;
  if (!attention) return undefined;
  switch (attention.reason) {
    case "questions":
      return plural(attention.questions.length, "question");
    case "stopped":
      return attention.detail ?? "Stopped";
    case "to_merge":
      return "To merge";
  }
}

/** The ticket that has waited longest on a person, and since when. */
export function oldestAttention(tickets: readonly TicketSummaryResponse[]): string | undefined {
  let oldest: string | undefined;
  for (const ticket of tickets) {
    const since = ticket.attention?.since;
    if (since && (oldest === undefined || since < oldest)) oldest = since;
  }
  return oldest;
}
