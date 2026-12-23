import type {
  BudgetResponse,
  DefaultsResponse,
  ModelChoiceRequest,
  ModelProviderKind,
  ModelProviderResponse,
  ModelResponse,
} from "./api/types";
import { usd } from "./format";

export type ModelRole = "specCheck" | "author" | "reviewer";

export const MODEL_ROLES: readonly ModelRole[] = ["specCheck", "author", "reviewer"];

export const ROLE_LABELS: Record<ModelRole, string> = {
  specCheck: "Spec check",
  author: "Author",
  reviewer: "Reviewer",
};

export const KIND_LABELS: Record<ModelProviderKind, string> = {
  anthropicApiKey: "Anthropic API key",
  claudeSubscription: "Claude subscription token",
  openaiCompatible: "OpenAI-compatible endpoint",
};

/** What a budget needs of a model: both its prices. */
export function priced(model: ModelResponse): boolean {
  return (
    model.inputUsdPerMtok !== null &&
    model.inputUsdPerMtok !== undefined &&
    model.outputUsdPerMtok !== null &&
    model.outputUsdPerMtok !== undefined
  );
}

/** A dated snapshot, such as `claude-haiku-4-5-20251001`, is never the one to suggest. */
const DATED = /^\d{8}$/;

/** The newest `claude-<family>-<version>` of `models`, by its numeric version. */
export function latestOf(models: readonly ModelResponse[], family: string): string | undefined {
  const prefix = `claude-${family}-`;
  let best: { id: string; version: number[] } | undefined;
  for (const { id } of models) {
    if (!id.startsWith(prefix)) continue;
    const segments = id.slice(prefix.length).split("-");
    if (segments.some((segment) => !/^\d+$/.test(segment) || DATED.test(segment))) continue;
    const version = segments.map(Number);
    if (best === undefined || newer(version, best.version)) best = { id, version };
  }
  return best?.id;
}

function newer(version: number[], than: number[]): boolean {
  for (let index = 0; index < Math.max(version.length, than.length); index += 1) {
    const difference = (version[index] ?? 0) - (than[index] ?? 0);
    if (difference !== 0) return difference > 0;
  }
  return false;
}

const FAMILIES: Record<ModelRole, string> = {
  specCheck: "haiku",
  author: "opus",
  reviewer: "opus",
};

/** The model each role starts on with `provider`, for defaults never set. */
export function suggestedModels(
  provider: ModelProviderResponse,
  models: readonly ModelResponse[],
): Partial<Record<ModelRole, ModelChoiceRequest>> {
  const pick = (role: ModelRole) =>
    provider.kind === "openaiCompatible" ? models[0]?.id : latestOf(models, FAMILIES[role]);
  const suggested: Partial<Record<ModelRole, ModelChoiceRequest>> = {};
  for (const role of MODEL_ROLES) {
    const model = pick(role);
    if (model !== undefined) suggested[role] = { providerId: provider.id, model };
  }
  return suggested;
}

/** The attempts and the budget of the defaults or of a profile, as their form holds them. */
export interface TermsDraft {
  attempts: string;
  /** Empty for no limit. */
  budgetId: string;
}

/** A budget as its form holds it: an empty amount sets no limit. */
export interface BudgetDraft {
  name: string;
  perTicket: string;
  perDay: string;
}

export const SUGGESTED_BUDGET: BudgetDraft = { name: "default", perTicket: "10", perDay: "80" };

export function termsDraft(
  current: Pick<DefaultsResponse, "attempts" | "budget"> | undefined,
): TermsDraft {
  return { attempts: String(current?.attempts ?? 4), budgetId: current?.budget?.id ?? "" };
}

export function termsRequest(draft: TermsDraft): { attempts: number; budgetId: string | null } {
  return { attempts: Number(draft.attempts), budgetId: draft.budgetId || null };
}

/** An amount as a form shows it: a bare number, or nothing. */
export function draftAmount(value: number | null | undefined): string {
  return value === null || value === undefined ? "" : String(value);
}

/** A form amount as the API takes it: a number, or `null` for none. */
export function amount(value: string): number | null {
  const trimmed = value.trim();
  return trimmed === "" ? null : Number(trimmed);
}

/** "small · $3.00 per ticket, $20.00 per day". */
export function describeBudget(
  budget: Pick<BudgetResponse, "name" | "perTicketUsd" | "perDayUsd">,
): string {
  const limits = [
    { limit: budget.perTicketUsd, per: "ticket" },
    { limit: budget.perDayUsd, per: "day" },
  ].flatMap(({ limit, per }) =>
    limit === null || limit === undefined ? [] : [`${usd(limit)} per ${per}`],
  );
  return `${budget.name} · ${limits.join(", ")}`;
}
