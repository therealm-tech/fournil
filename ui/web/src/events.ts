import type { EventResponse } from "./api/types";
import { stoppedLabel } from "./board";
import { between, duration, plural, repositoryName, tokens, usd } from "./format";

const PREFIX = "tech.therealm.fournil.";

/** What a history line says about an event: text only, whoever wrote the event's fields. */
export interface EventSummary {
  /** The event's type without the common prefix, such as `run.started`. */
  name: string;
  /** One line on what happened. */
  label: string;
  /** Words an agent or a person wrote, shown apart as untrusted text. */
  quoted?: string[];
  /** A link to the forge, such as the pull request it opened. */
  link?: { href: string; label: string };
}

function text(data: Record<string, unknown>, field: string): string | undefined {
  const value = data[field];
  return typeof value === "string" ? value : undefined;
}

function number(data: Record<string, unknown>, field: string): number | undefined {
  const value = data[field];
  return typeof value === "number" ? value : undefined;
}

function texts(data: Record<string, unknown>, field: string): string[] {
  const value = data[field];
  return Array.isArray(value) ? value.filter((v): v is string => typeof v === "string") : [];
}

/** Each ticket of a list, as "worker #131". */
function tickets(data: Record<string, unknown>, field: string): string[] {
  const value = data[field];
  if (!Array.isArray(value)) return [];
  return value.map((ticket: Record<string, unknown>) => {
    return `${repositoryName(undefined, text(ticket, "repository") ?? "")} #${number(ticket, "issue")}`;
  });
}

/** A budget's spend against its limit. */
function spent(data: Record<string, unknown>): string {
  return `${usd(number(data, "spentUsd") ?? 0)} of ${usd(number(data, "limitUsd") ?? 0)}`;
}

/** What a run spent: its tokens when its model has no price. */
function runCost(data: Record<string, unknown>): string {
  const cost = number(data, "costUsd");
  const dollars =
    cost === undefined ? `${tokens(number(data, "tokens") ?? 0)}, no price` : usd(cost);
  return data.costComplete === false ? `${dollars}, partial` : dollars;
}

const ROLES: Record<string, string> = {
  spec_check: "Spec check",
  author: "Author run",
  reviewer: "Review",
};

function run(data: Record<string, unknown>): string {
  return ROLES[text(data, "role") ?? ""] ?? "Run";
}

/** How a run ended, after its name. */
const ENDS: Record<string, string> = {
  ready: "passed",
  needs_input: "ended with questions",
  done: "ended",
  nothing_to_do: "found nothing to do",
  flaky: "found a flaky CI",
  failed: "failed",
  approve: "ended",
  request_changes: "ended",
  needs_human: "ended",
  budget_spent: "stopped, budget spent",
  cancelled: "cancelled",
  connection_unusable: "stopped, connection lost",
  timed_out: "stopped, too long",
  crashed: "crashed",
  tools_unavailable: "stopped, tools unavailable",
  interrupted: "interrupted",
};

const VERDICTS: Record<string, string> = {
  approve: "approved",
  request_changes: "changes requested",
  needs_human: "a person is needed",
};

const MOVES: Record<string, string> = {
  ready: "Ready",
  "spec-check": "Spec check next",
  "waiting-user": "Waits for an answer",
  blocked: "Blocked by its dependencies",
  queued: "Waits for a slot",
  running: "Handed to the author",
  publishing: "Publishing the change",
  ci: "Waits for CI",
  review: "Ready for review",
  merging: "Approved, merging",
  "awaiting-merge": "Approved, waits for a person to merge",
};

function moved(to: string | undefined, trigger: string | undefined): string {
  if (to === undefined) return trigger === "issue_closed" ? "Issue closed" : "Label removed";
  if (to === "needs-human") {
    const why = stoppedLabel(trigger);
    return why ? `Stopped: ${why.charAt(0).toLowerCase()}${why.slice(1)}` : "Stopped";
  }
  if (trigger === "head_not_reviewed") return "New commits not reviewed, back to CI";
  if (trigger === "merge_held_back") return "Changes requested, waits for a person to merge";
  return MOVES[to] ?? `Moved to ${to}`;
}

function stuck(event: EventResponse): string {
  const since = text(event.data, "blockedSince");
  const lasted = since ? ` for ${duration(between(since, event.time))}` : "";
  const by = tickets(event.data, "waitsOn");
  return `Stuck: blocked${lasted}${by.length > 0 ? ` by ${by.join(", ")}` : ""}`;
}

export function eventName(type: string): string {
  return type.startsWith(PREFIX) ? type.slice(PREFIX.length) : type;
}

export function summarize(event: EventResponse): EventSummary {
  const name = eventName(event.type);
  const data = event.data;
  const pr = number(data, "pullRequest");
  const prLabel = pr === undefined ? "" : ` #${pr}`;
  switch (name) {
    case "ticket.observed": {
      const state = text(data, "state") ?? "unknown";
      return {
        name,
        label: state === "ready" ? "fournil::ready set" : `Found with fournil::${state}`,
      };
    }
    case "ticket.moved":
      return { name, label: moved(text(data, "to"), text(data, "trigger")) };
    case "ticket.escalated":
      return { name, label: "Handed to a person", quoted: [text(data, "reason") ?? ""] };
    case "ticket.stuck":
      return { name, label: stuck(event) };
    case "ticket_budget.exceeded":
      return { name, label: `Ticket budget spent: ${spent(data)}` };
    case "run.started":
      return {
        name,
        label: `${run(data)} started${text(data, "resumedSession") ? ", resumed" : ""}`,
      };
    case "run.ended": {
      const end = text(data, "outcome") ?? text(data, "end") ?? "";
      return { name, label: `${run(data)} ${ENDS[end] ?? "ended"}: ${runCost(data)}` };
    }
    case "questions.posted": {
      const questions = texts(data, "questions");
      return {
        name,
        label: `${plural(questions.length, "question")} posted`,
        quoted: questions,
      };
    }
    case "reply.received":
      return { name, label: `Answered by @${text(data, "from") ?? "someone"}` };
    case "branch.pushed":
      return { name, label: `Pushed ${text(data, "branch") ?? "a branch"}` };
    case "pull_request.opened": {
      const url = text(data, "url");
      return {
        name,
        label: `Pull request${prLabel} opened`,
        ...(url ? { link: { href: url, label: `Pull request${prLabel}` } } : {}),
      };
    }
    case "verdict.posted":
      return {
        name,
        label: `Review on${prLabel}: ${VERDICTS[text(data, "verdict") ?? ""] ?? "ended"}`,
      };
    case "auto_merge.enabled":
      return { name, label: `Auto-merge on for${prLabel}` };
    case "auto_merge.disabled":
      return { name, label: `Auto-merge off for${prLabel}: not what was approved` };
    case "ci.restarted":
      return { name, label: `CI restarted on${prLabel}` };
    case "connection.expiring":
      return {
        name,
        label: `Forge connection ${text(data, "connectionName") ?? ""} expires in ${plural(number(data, "days") ?? 0, "day")}`,
      };
    case "connection.replaced":
      return {
        name,
        label: `Forge connection ${text(data, "connectionName") ?? ""} replaced by ${text(data, "substituteName") ?? ""}`,
      };
    case "daily_budget.exceeded":
      return {
        name,
        label: `Budget ${text(data, "budgetName") ?? ""} spent for the day: ${spent(data)}`,
      };
    case "message.posted":
      return { name, label: "Message posted", quoted: [text(data, "text") ?? ""] };
    case "message.read":
      return { name, label: `${plural(texts(data, "messageIds").length, "message")} read` };
    default:
      return { name, label: "Unknown event" };
  }
}

/** The history's categories, as type filters. */
export const EVENT_CATEGORIES = {
  tickets: {
    label: "Tickets",
    types: [
      "ticket.observed",
      "ticket.moved",
      "ticket.escalated",
      "ticket.stuck",
      "questions.posted",
      "reply.received",
    ],
  },
  runs: { label: "Runs", types: ["run.started", "run.ended"] },
  pullRequests: {
    label: "Pull requests",
    types: [
      "branch.pushed",
      "pull_request.opened",
      "verdict.posted",
      "auto_merge.enabled",
      "auto_merge.disabled",
      "ci.restarted",
    ],
  },
  messages: { label: "Messages", types: ["message.posted", "message.read"] },
  budgets: {
    label: "Budgets",
    types: ["ticket_budget.exceeded", "daily_budget.exceeded"],
  },
} as const;

export type EventCategory = keyof typeof EVENT_CATEGORIES;

export function categoryTypes(category: EventCategory): string {
  return EVENT_CATEGORIES[category].types.map((type) => `${PREFIX}${type}`).join(",");
}
