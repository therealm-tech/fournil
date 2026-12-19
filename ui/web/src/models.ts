import type {
  BudgetUnit,
  ModelChoiceRequest,
  ModelProviderKind,
  ModelProviderResponse,
  ModelResponse,
} from "./api/types";

export type ModelRole = "specCheck" | "author" | "reviewer" | "releaser";

export const MODEL_ROLES: readonly ModelRole[] = ["specCheck", "author", "reviewer", "releaser"];

export type ProfileRole = Exclude<ModelRole, "releaser">;

/** The roles a profile may change: the releaser always runs with its default model. */
export const PROFILE_ROLES: readonly ProfileRole[] = ["specCheck", "author", "reviewer"];

export const ROLE_LABELS: Record<ModelRole, string> = {
  specCheck: "Spec check",
  author: "Author",
  reviewer: "Reviewer",
  releaser: "Releaser",
};

export const KIND_LABELS: Record<ModelProviderKind, string> = {
  anthropicApiKey: "Anthropic API key",
  claudeSubscription: "Claude subscription token",
  openaiCompatible: "OpenAI-compatible endpoint",
};

/** What a dollar budget needs of a model: both its prices. */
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
  releaser: "sonnet",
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

export interface BudgetDraft {
  unit: BudgetUnit;
  perTicket: string;
  attempts: string;
  perDay: string;
  perMilestone: string;
  perRelease: string;
}

export const SUGGESTED_BUDGET: BudgetDraft = {
  unit: "usd",
  perTicket: "10",
  attempts: "4",
  perDay: "80",
  perMilestone: "",
  perRelease: "5",
};

/** An amount as the budget form shows it: a bare number, or nothing. */
export function draftAmount(value: number | null | undefined): string {
  return value === null || value === undefined ? "" : String(value);
}

/** A form amount as the API takes it: a number, or `null` for none. */
export function amount(value: string): number | null {
  const trimmed = value.trim();
  return trimmed === "" ? null : Number(trimmed);
}

/** A budget's amount as a person reads it, in its unit. */
export function showAmount(unit: BudgetUnit, value: number | null | undefined): string {
  if (value === null || value === undefined) return "—";
  if (unit === "usd") return `$${value}`;
  return value >= 1_000_000 ? `${value / 1_000_000}M tokens` : `${value} tokens`;
}
