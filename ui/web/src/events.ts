import type { EventResponse } from "./api/types";
import { inUnit, plural, tokens, usd } from "./format";

const PREFIX = "tech.therealm.fournil.";

/** What a history line says about an event: text only, whoever wrote the event's fields. */
export interface EventSummary {
  /** The event's type without the common prefix, such as `run.started`. */
  name: string;
  /** One line on what happened. */
  label: string;
  /** The ticket state it moved to, when it moved one. */
  state?: string;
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

/** A budget's spend against its limit, in its unit; `usd` in an event written before units. */
function spent(data: Record<string, unknown>): string {
  const unit = text(data, "unit") === "tokens" ? "tokens" : "usd";
  const amount = (field: string, legacy: string) =>
    inUnit(number(data, field) ?? number(data, legacy) ?? 0, unit);
  return `${amount("spent", "spentUsd")} of ${amount("limit", "limitUsd")}`;
}

/** A run's cost beside its tokens: `n/a` when its model has no price. */
function runCost(data: Record<string, unknown>): string {
  const cost = number(data, "costUsd");
  const used = number(data, "tokens");
  const dollars = cost === undefined ? "n/a" : usd(cost);
  return used ? `${dollars}, ${tokens(used)}` : dollars;
}

function role(data: Record<string, unknown>): string {
  return (text(data, "role") ?? "agent").replace(/_/g, " ");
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
    case "ticket.observed":
      return {
        name,
        label: `Seen as ${text(data, "state") ?? "unknown"}`,
        state: text(data, "state") ?? "",
      };
    case "ticket.moved": {
      const to = text(data, "to");
      const trigger = text(data, "trigger")?.replace(/_/g, " ");
      return to
        ? { name, label: `Moved to ${to}${trigger ? `: ${trigger}` : ""}`, state: to }
        : { name, label: "Left to people: its label was removed" };
    }
    case "ticket.escalated":
      return {
        name,
        label: "Handed to a person",
        state: "needs-human",
        quoted: [text(data, "reason") ?? ""],
      };
    case "ticket_budget.exceeded":
      return { name, label: `Budget spent: ${spent(data)}` };
    case "run.started":
      return {
        name,
        label: `${role(data)} run started${text(data, "resumedSession") ? ", resumed" : ""}`,
      };
    case "run.ended": {
      const outcome = text(data, "outcome") ?? text(data, "end")?.replace(/_/g, " ") ?? "ended";
      const partial = data.costComplete === false ? " (partial)" : "";
      return {
        name,
        label: `${role(data)} run ended: ${outcome}, estimated ${runCost(data)}${partial}`,
      };
    }
    case "questions.posted": {
      const questions = texts(data, "questions");
      return {
        name,
        label: `${plural(questions.length, "question")} posted`,
        state: "waiting-user",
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
        label: `Review on${prLabel}: ${(text(data, "verdict") ?? "").replace(/_/g, " ")}`,
      };
    case "auto_merge.enabled":
      return { name, label: `Auto-merge on for${prLabel}` };
    case "ci.restarted":
      return { name, label: `CI restarted on${prLabel}` };
    case "daily_budget.exceeded":
      return { name, label: `Daily budget spent: ${spent(data)}` };
    case "milestone_budget.exceeded":
      return {
        name,
        label: `Budget of ${text(data, "milestone") ?? "the milestone"} spent: ${spent(data)}`,
      };
    case "milestone.closed":
      return { name, label: `${text(data, "milestone") ?? "Milestone"} closed` };
    case "milestone.stuck":
      return {
        name,
        label: `${text(data, "milestone") ?? "Milestone"} cannot close`,
        quoted: [text(data, "reason") ?? ""],
      };
    case "release_pull_request.opened":
      return {
        name,
        label: `Release pull request${prLabel} opened for ${text(data, "version") ?? ""}`,
      };
    case "release.published":
      return { name, label: `${text(data, "version") ?? "Release"} published` };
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
      "ci.restarted",
    ],
  },
  messages: { label: "Messages", types: ["message.posted", "message.read"] },
  budgets: {
    label: "Budgets",
    types: ["ticket_budget.exceeded", "daily_budget.exceeded", "milestone_budget.exceeded"],
  },
} as const;

export type EventCategory = keyof typeof EVENT_CATEGORIES;

export function categoryTypes(category: EventCategory): string {
  return EVENT_CATEGORIES[category].types.map((type) => `${PREFIX}${type}`).join(",");
}
