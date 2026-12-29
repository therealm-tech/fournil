import type { RoleResponse, RunSummaryResponse, TicketResponse } from "./api/types";
import { ROLE_LABELS, shortId } from "./format";

export type OutcomeTone = "ok" | "ember" | "alert" | "muted";

export interface ShownOutcome {
  label: string;
  tone: OutcomeTone;
}

const OUTCOMES: Record<string, ShownOutcome> = {
  ready: { label: "Ready", tone: "ok" },
  done: { label: "Done", tone: "ok" },
  approve: { label: "Approved", tone: "ok" },
  request_changes: { label: "Changes requested", tone: "ember" },
  needs_input: { label: "Questions", tone: "alert" },
  needs_human: { label: "Needs a person", tone: "alert" },
  failed: { label: "Failed", tone: "alert" },
  flaky: { label: "Flaky CI", tone: "muted" },
  nothing_to_do: { label: "Nothing to do", tone: "muted" },
};

const ENDS: Record<NonNullable<RunSummaryResponse["end"]>, ShownOutcome> = {
  finished: { label: "Finished", tone: "muted" },
  budget_spent: { label: "Budget spent", tone: "alert" },
  crashed: { label: "Crashed", tone: "alert" },
  tools_unavailable: { label: "Tools unavailable", tone: "alert" },
  cancelled: { label: "Cancelled", tone: "muted" },
  connection_unusable: { label: "Connection lost", tone: "alert" },
  timed_out: { label: "Timed out", tone: "alert" },
  interrupted: { label: "Interrupted", tone: "muted" },
};

/** What a run came to: its agent's outcome, or how it ended when it gave none. */
export function runOutcome(run: RunSummaryResponse): ShownOutcome | undefined {
  if (run.outcome) {
    return OUTCOMES[run.outcome] ?? { label: run.outcome.replace(/_/g, " "), tone: "muted" };
  }
  return run.end ? ENDS[run.end] : undefined;
}

export const ROLES: RoleResponse[] = ["author", "reviewer", "spec_check"];

export function isRole(value: string | undefined): value is RoleResponse {
  return ROLES.some((role) => role === value);
}

/** How many runs each role made, as "3 author · 1 reviewer", busiest role first. */
export function roleSummary(runs: readonly RunSummaryResponse[]): string {
  return ROLES.map((role) => ({ role, count: runs.filter((run) => run.role === role).length }))
    .filter(({ count }) => count > 0)
    .sort((a, b) => b.count - a.count)
    .map(({ role, count }) => `${count} ${ROLE_LABELS[role]}`)
    .join(" · ");
}

/**
 * Whether a run answers what the user typed: part of its id, or its ticket's issue number or
 * title. Case is ignored, and so is a leading `#`.
 */
export function runMatches(
  run: RunSummaryResponse,
  ticket: Pick<TicketResponse, "issue" | "title"> | undefined,
  typed: string,
): boolean {
  const wanted = typed.trim().toLowerCase().replace(/^#/, "");
  if (wanted === "") return true;
  const haystack = [
    run.id,
    shortId(run.id),
    ticket ? String(ticket.issue) : "",
    ticket?.title ?? "",
  ];
  return haystack.some((text) => text.toLowerCase().includes(wanted));
}
