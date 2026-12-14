import type {
  MilestoneResponse,
  RepositoryResponse,
  TicketStateResponse,
  TicketSummaryResponse,
} from "./api/types";

/** The tickets of one repository in `running`, which its concurrency limit counts. */
export interface Lane {
  repository: RepositoryResponse;
  running: TicketSummaryResponse[];
  /** The slots no ticket holds. */
  free: number;
}

export interface Flow {
  queue: TicketSummaryResponse[];
  lanes: Lane[];
  ci: TicketSummaryResponse[];
  review: TicketSummaryResponse[];
  merging: TicketSummaryResponse[];
  person: TicketSummaryResponse[];
  /** The milestone's merged tickets, the latest first. */
  recentlyMerged: TicketSummaryResponse[];
  merged: number;
  total: number;
  /** Tickets merged each day of the milestone, oldest first, its last `HISTORY_DAYS` at most. */
  mergedPerDay: number[];
}

export interface FlowInput {
  milestone: MilestoneResponse;
  /** The tickets of the milestone. */
  tickets: TicketSummaryResponse[];
  /** The tickets in `running` of the project, whichever their milestone, as slots count them. */
  running: TicketSummaryResponse[];
  repositories: RepositoryResponse[];
  now: Date;
}

export const HISTORY_DAYS = 14;

const QUEUE_ORDER: TicketStateResponse[] = ["queued", "spec-check", "ready", "blocked"];
const PERSON_STATES: TicketStateResponse[] = ["awaiting-merge", "needs-human", "waiting-user"];

function inStates(tickets: TicketSummaryResponse[], states: TicketStateResponse[]) {
  return states.flatMap((state) => tickets.filter((ticket) => ticket.state === state));
}

function startOfDay(time: Date): Date {
  const day = new Date(time);
  day.setHours(0, 0, 0, 0);
  return day;
}

function perDay(merged: TicketSummaryResponse[], startedAt: string | undefined, now: Date) {
  const today = startOfDay(now);
  const oldest = new Date(today);
  oldest.setDate(today.getDate() - (HISTORY_DAYS - 1));
  const since = new Date(
    Math.min(
      today.getTime(),
      ...[startedAt, ...merged.map((ticket) => ticket.since ?? undefined)]
        .filter((time): time is string => time !== undefined)
        .map((time) => startOfDay(new Date(time)).getTime()),
    ),
  );
  const days: Date[] = [];
  for (const day = since < oldest ? oldest : since; day <= today; day.setDate(day.getDate() + 1)) {
    days.push(new Date(day));
  }
  return days.map(
    (day) =>
      merged.filter(
        (ticket) => ticket.since && startOfDay(new Date(ticket.since)).getTime() === day.getTime(),
      ).length,
  );
}

/** Where each ticket stands on the way from the queue to a merge. */
export function liveFlow({ milestone, tickets, running, repositories, now }: FlowInput): Flow {
  const lanes = [...repositories]
    .sort((a, b) => a.path.localeCompare(b.path))
    .map((repository) => {
      const held = running.filter((ticket) => ticket.repositoryId === repository.id);
      return { repository, running: held, free: Math.max(0, repository.concurrency - held.length) };
    });
  return {
    queue: inStates(tickets, QUEUE_ORDER),
    lanes,
    ci: inStates(tickets, ["publishing", "ci"]),
    review: inStates(tickets, ["review"]),
    merging: inStates(tickets, ["merging"]),
    person: inStates(tickets, PERSON_STATES),
    recentlyMerged: inStates(tickets, ["merged"]).sort((a, b) =>
      (b.since ?? "").localeCompare(a.since ?? ""),
    ),
    merged: milestone.tickets.merged,
    total: milestone.tickets.total,
    mergedPerDay: perDay(inStates(tickets, ["merged"]), milestone.startedAt ?? undefined, now),
  };
}
