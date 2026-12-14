import type { RoleResponse, TicketStateResponse } from "../api/types";
import { ROLE_LABELS } from "../format";

type Tone = "todo" | "run" | "ship" | "person" | "done";

const STATE_TONES: Record<TicketStateResponse, Tone> = {
  ready: "todo",
  "spec-check": "todo",
  blocked: "todo",
  queued: "todo",
  running: "run",
  publishing: "ship",
  ci: "ship",
  review: "ship",
  merging: "ship",
  "waiting-user": "person",
  "needs-human": "person",
  "awaiting-merge": "person",
  merged: "done",
  closed: "done",
  untracked: "done",
};

export function Chip({ tone, children }: { tone: Tone; children: string }) {
  return <span className={`chip ${tone}`}>{children}</span>;
}

/** A ticket's state, as its `fournil::` label says it. */
export function StateChip({ state }: { state: TicketStateResponse }) {
  return <Chip tone={STATE_TONES[state]}>{state}</Chip>;
}

/** A ticket state named by an event, which may be one this UI does not know. */
export function StateNameChip({ state }: { state: string }) {
  const tone = state in STATE_TONES ? STATE_TONES[state as TicketStateResponse] : "todo";
  return <Chip tone={tone}>{state}</Chip>;
}

const ROLE_TONES: Record<RoleResponse, Tone> = {
  spec_check: "todo",
  author: "run",
  reviewer: "ship",
  releaser: "todo",
};

export function RoleChip({ role }: { role: RoleResponse }) {
  return <Chip tone={ROLE_TONES[role]}>{ROLE_LABELS[role]}</Chip>;
}
