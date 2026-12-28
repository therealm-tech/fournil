import type { RoleResponse } from "../api/types";
import { ROLE_LABELS } from "../format";

type Tone = "todo" | "run" | "ship" | "person" | "done";

export function Chip({ tone, children }: { tone: Tone; children: string }) {
  return <span className={`chip ${tone}`}>{children}</span>;
}

const ROLE_TONES: Record<RoleResponse, Tone> = {
  spec_check: "todo",
  author: "run",
  reviewer: "ship",
};

export function RoleChip({ role }: { role: RoleResponse }) {
  return <Chip tone={ROLE_TONES[role]}>{ROLE_LABELS[role]}</Chip>;
}
