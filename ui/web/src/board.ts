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

const PERSON: GroupInfo = {
  id: "person",
  label: "Needs a person",
  chip: "Needs a person",
  states: ["waiting-user", "needs-human", "awaiting-merge"],
};

export const GROUPS: readonly GroupInfo[] = [
  PERSON,
  { id: "build", label: "Build", chip: "Running", states: ["spec-check", "running", "publishing"] },
  { id: "ci", label: "CI", chip: "CI", states: ["ci"] },
  { id: "review", label: "Review", chip: "Review", states: ["review", "merging"] },
  { id: "queue", label: "Up next", chip: "Up next", states: ["ready", "queued", "blocked"] },
  { id: "merged", label: "Merged", chip: "Merged", states: ["merged"] },
];

/** Every state of a ticket Fournil has not finished with. */
export const OPEN_STATES = GROUPS.filter((group) => group.id !== "merged")
  .flatMap((group) => group.states)
  .join(",");

const BY_STATE = new Map(
  GROUPS.flatMap((group) => group.states.map((state) => [state, group] as const)),
);

type Standing = Pick<TicketSummaryResponse, "state" | "attention">;

export function isStuck(ticket: Standing): boolean {
  return ticket.attention?.reason === "stuck";
}

export function groupOf(ticket: Standing): GroupInfo | undefined {
  return isStuck(ticket) ? PERSON : BY_STATE.get(ticket.state);
}

export function isGroup(value: string | undefined): value is Group {
  return GROUPS.some((group) => group.id === value);
}

export function countByGroup(tickets: readonly Standing[]): Record<Group, number> {
  const counts: Record<Group, number> = {
    person: 0,
    build: 0,
    ci: 0,
    review: 0,
    queue: 0,
    merged: 0,
  };
  for (const ticket of tickets) {
    const group = groupOf(ticket);
    if (group) counts[group.id] += 1;
  }
  return counts;
}

const ORDER = new Map(GROUPS.map((group, index) => [group.id, index]));

function timeOf(time: string | null | undefined, unknown: number): number {
  return time ? new Date(time).getTime() : unknown;
}

function rank(ticket: Standing): number {
  return ORDER.get(groupOf(ticket)?.id ?? "merged") ?? 0;
}

/** The tickets Fournil works on: those that wait on a person first, the older first in each group. */
export function inProgress(tickets: readonly TicketSummaryResponse[]): TicketSummaryResponse[] {
  const since = (ticket: TicketSummaryResponse) => timeOf(ticket.since, Number.POSITIVE_INFINITY);
  return tickets
    .filter((ticket) => groupOf(ticket)?.id !== "queue")
    .sort((a, b) => rank(a) - rank(b) || since(a) - since(b));
}

/**
 * The tickets that wait their turn, in the order Fournil takes them: the most urgent first, then
 * the oldest ready.
 */
export function upNext(tickets: readonly TicketSummaryResponse[]): TicketSummaryResponse[] {
  const ready = (ticket: TicketSummaryResponse) => timeOf(ticket.readyAt, Number.NEGATIVE_INFINITY);
  const priority = (ticket: TicketSummaryResponse) =>
    ticket.priority?.rank ?? Number.MAX_SAFE_INTEGER;
  return tickets
    .filter((ticket) => groupOf(ticket)?.id === "queue")
    .sort((a, b) => priority(a) - priority(b) || ready(a) - ready(b) || a.id.localeCompare(b.id));
}

/** The states a ticket ends in, which no Board group holds. */
const LEFT: Partial<Record<TicketStateResponse, string>> = {
  closed: "Closed",
  untracked: "Label removed",
};

/** A ticket's state in a word or two. */
export function stateLabel(ticket: Standing): string {
  if (isStuck(ticket)) return "Stuck";
  if (ticket.state === "blocked") return "Blocked";
  return groupOf(ticket)?.chip ?? LEFT[ticket.state] ?? ticket.state;
}

/** Whether the ticket spent all its budget gives it: Fournil starts no other attempt. */
export function isOverBudget({
  cost,
  budgetUsd,
}: Pick<TicketSummaryResponse, "cost" | "budgetUsd">): boolean {
  return budgetUsd !== null && budgetUsd !== undefined && (cost.usd ?? 0) >= budgetUsd;
}

/** What a ticket's state does not say alone: why a person is needed, or which step it is at. */
export function stateDetail(ticket: TicketSummaryResponse): string | undefined {
  if (ticket.attention) return attentionLabel(ticket);
  if (rank(ticket) <= rank({ state: "review" }) && isOverBudget(ticket)) {
    return "Over budget: no next attempt";
  }
  switch (ticket.state) {
    case "spec-check":
      return "Spec check";
    case "publishing":
      return "Opening the pull request";
    case "merging":
      return "Merging";
    default:
      return undefined;
  }
}

/** Why Fournil stopped, by the code of what moved the ticket to a person. */
const STOPPED: Record<string, string> = {
  profile_labels_conflict: "Two profile labels",
  unknown_profile: "Unknown profile",
  model_unavailable: "Model unavailable",
  model_unpriced: "Model without a price",
  issue_edited: "Issue edited after ready",
  dependency_unsatisfiable: "Impossible dependency",
  budget_spent: "Budget spent",
  spec_check_failed: "Spec check failed",
  nothing_to_do: "Nothing to do",
  ci_timed_out: "CI timed out",
  reviewer_needs_human: "The reviewer asks for a person",
  sensitive_path_touched: "Changes a sensitive path",
  author_failed: "No attempt left",
  rebase_conflict: "No attempt left",
  merge_conflict: "No attempt left",
  ci_red: "No attempt left",
  changes_requested_by_reviewer: "No attempt left",
  changes_requested_by_person: "No attempt left",
};

export function stoppedLabel(trigger: string | null | undefined): string | undefined {
  return trigger ? STOPPED[trigger] : undefined;
}

/** Why a person is needed, in a word or two: a chip's text. */
export function attentionLabel(ticket: TicketSummaryResponse): string | undefined {
  const attention = ticket.attention;
  if (!attention) return undefined;
  switch (attention.reason) {
    case "questions":
      return attention.questions.length > 0
        ? plural(attention.questions.length, "question")
        : "Questions";
    case "stopped": {
      const label = stoppedLabel(attention.trigger);
      return label === "No attempt left" && isOverBudget(ticket)
        ? "Budget spent"
        : (label ?? attention.detail ?? "Stopped");
    }
    case "to_merge":
      return "To merge";
    case "stuck":
      return "Blocked for too long";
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
