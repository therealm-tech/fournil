import type { RepositoryResponse } from "./api/types";

const NBSP = " ";

const dollars = new Intl.NumberFormat("en-US", { style: "currency", currency: "USD" });
const amount = new Intl.NumberFormat("en-US", {
  minimumFractionDigits: 2,
  maximumFractionDigits: 2,
});

export function usd(value: number): string {
  return dollars.format(value);
}

/** An amount in a column whose header states the currency. */
export function bareUsd(value: number): string {
  return amount.format(value);
}

const compact = new Intl.NumberFormat("en-US", { notation: "compact", maximumFractionDigits: 1 });

/** "840 tokens", "42K tokens", "1.2M tokens". */
export function tokens(value: number): string {
  return `${compact.format(value)}${NBSP}tokens`;
}

/** " of 4", or nothing for a workspace without defaults. */
export function outOf(limit: number | null | undefined): string {
  return limit === null || limit === undefined ? "" : ` of ${limit}`;
}

/** " of $5.00", or nothing without a limit. */
export function outOfUsd(limit: number | null | undefined): string {
  return limit === null || limit === undefined ? "" : ` of ${usd(limit)}`;
}

/** "45 s", "14 min", "3 h", "2 d". */
export function duration(milliseconds: number): string {
  const seconds = Math.max(0, Math.round(milliseconds / 1000));
  if (seconds < 60) return `${seconds}${NBSP}s`;
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return `${minutes}${NBSP}min`;
  const hours = Math.round(minutes / 60);
  if (hours < 48) return `${hours}${NBSP}h`;
  return `${Math.round(hours / 24)}${NBSP}d`;
}

export function between(start: string, end: string | Date): number {
  return new Date(end).getTime() - new Date(start).getTime();
}

export function ago(time: string, now: Date): string {
  return `${duration(between(time, now))} ago`;
}

export function inFuture(time: string, now: Date): string {
  return `in ${duration(between(now.toISOString(), time))}`;
}

const clock = new Intl.DateTimeFormat("en-GB", { hour: "2-digit", minute: "2-digit" });
const day = new Intl.DateTimeFormat("en-US", { month: "short", day: "numeric" });

function sameDay(a: Date, b: Date): boolean {
  return a.toDateString() === b.toDateString();
}

/** "10:53" today, "Yesterday 17:42", "Dec 4 09:12" before. */
export function when(time: string, now: Date): string {
  const at = new Date(time);
  if (sameDay(at, now)) return clock.format(at);
  const yesterday = new Date(now);
  yesterday.setDate(now.getDate() - 1);
  if (sameDay(at, yesterday)) return `Yesterday ${clock.format(at)}`;
  return `${day.format(at)} ${clock.format(at)}`;
}

export function date(time: string): string {
  return day.format(new Date(time));
}

/** Midnight UTC, where the API's days start. */
export function startOfToday(now: Date): string {
  const start = new Date(now);
  start.setUTCHours(0, 0, 0, 0);
  return start.toISOString();
}

/** "$3" or "$2.50": a limit, without the cents nobody set. */
export function limit(usdValue: number): string {
  return usd(usdValue).replace(/\.00$/, "");
}

/** Midnight UTC, `days` days before today's. */
export function startOfDaysAgo(days: number, now: Date): string {
  const start = new Date(startOfToday(now));
  start.setUTCDate(start.getUTCDate() - days);
  return start.toISOString();
}

/** The first characters of an opaque id, enough to tell runs apart on a page. */
export function shortId(id: string): string {
  return id.replace(/-/g, "").slice(-8);
}

/** The repository's own name, without its owner or group. */
export function repositoryName(repository: RepositoryResponse | undefined, id: string): string {
  const path = repository?.path ?? id;
  return path.slice(path.lastIndexOf("/") + 1);
}

/** A repository's name and forge as text, where a label takes no markup. */
export function repositoryText(repository: RepositoryResponse | undefined, id: string): string {
  const name = repositoryName(repository, id);
  return repository ? `${name} on ${repository.forgeId}` : name;
}

export function plural(count: number, one: string, many = `${one}s`): string {
  return `${count}${NBSP}${count === 1 ? one : many}`;
}

export const ROLE_LABELS = {
  spec_check: "spec check",
  author: "author",
  reviewer: "reviewer",
} as const;
