import { useId } from "react";
import { ApiError } from "../api/client";
import { useBudgets, useModelProviders, useProviderModels } from "../api/models";
import type {
  ModelChoiceRequest,
  ModelChoiceResponse,
  ModelProviderResponse,
  ModelResponse,
} from "../api/types";
import { describeBudget, priced, type TermsDraft } from "../models";
import { WorkspaceLink } from "../workspace";
import { minutes } from "./Login";
import { Failure } from "./states";

/** A model of one of the workspace's providers, as a picker offers it. */
export interface Choice {
  provider: ModelProviderResponse;
  model: ModelResponse;
}

/** Every model of every provider of the workspace; `undefined` while any is unread. */
export function useChoices(): Choice[] | undefined {
  const { data: providers } = useModelProviders();
  const models = useProviderModels(providers ?? []);
  if (providers === undefined || models.some((list) => list === undefined)) return undefined;
  return providers.flatMap((provider, index) =>
    (models[index] ?? []).map((model) => ({ provider, model })),
  );
}

export function choiceKey(choice: ModelChoiceRequest): string {
  return `${choice.providerId}/${choice.model}`;
}

export function showChoice(choice: ModelChoiceResponse): string {
  return `${choice.providerName ?? "unknown provider"} · ${choice.model}`;
}

interface ModelSelectProps {
  label: string;
  choices: readonly Choice[];
  value: ModelChoiceRequest | undefined;
  /** The option that leaves the role on the workspace default, when there is one. */
  followsDefault?: string;
  hint?: string;
  onChange: (choice: ModelChoiceRequest | undefined) => void;
}

export function ModelSelect({
  label,
  choices,
  value,
  followsDefault,
  hint,
  onChange,
}: ModelSelectProps) {
  const id = useId();
  const hintId = useId();
  return (
    <div className="field">
      <label htmlFor={id}>{label}</label>
      <select
        id={id}
        required={followsDefault === undefined}
        aria-describedby={hint ? hintId : undefined}
        value={value ? choiceKey(value) : ""}
        onChange={(event) => {
          const picked = choices.find(
            ({ provider, model }) =>
              choiceKey({ providerId: provider.id, model: model.id }) === event.target.value,
          );
          onChange(picked ? { providerId: picked.provider.id, model: picked.model.id } : undefined);
        }}
      >
        {followsDefault !== undefined ? (
          <option value="">{followsDefault}</option>
        ) : value === undefined ? (
          <option value="">Choose a model</option>
        ) : null}
        {choices.map(({ provider, model }) => (
          <option
            key={choiceKey({ providerId: provider.id, model: model.id })}
            value={choiceKey({ providerId: provider.id, model: model.id })}
          >
            {provider.name} · {model.id}
            {priced(model) ? "" : " (no price)"}
          </option>
        ))}
      </select>
      {hint ? (
        <span id={hintId} className="meta">
          {hint}
        </span>
      ) : null}
    </div>
  );
}

/** The attempts of a ticket, and the budget it counts in. */
export function TermsFields({
  draft,
  onChange,
}: {
  draft: TermsDraft;
  onChange: (draft: TermsDraft) => void;
}) {
  const budgets = useBudgets();
  const attemptsId = useId();
  const budgetId = useId();
  return (
    <div className="filters">
      <div className="field fit">
        <label htmlFor={attemptsId}>Attempts</label>
        <input
          id={attemptsId}
          type="number"
          inputMode="numeric"
          min={1}
          max={100}
          required
          value={draft.attempts}
          onChange={(event) => onChange({ ...draft, attempts: event.target.value })}
        />
      </div>
      <div className="field">
        <label htmlFor={budgetId}>Budget</label>
        <select
          id={budgetId}
          disabled={budgets.data === undefined}
          value={draft.budgetId}
          onChange={(event) => onChange({ ...draft, budgetId: event.target.value })}
        >
          <option value="">Unlimited</option>
          {budgets.data?.map((budget) => (
            <option key={budget.id} value={budget.id}>
              {describeBudget(budget)}
            </option>
          ))}
        </select>
      </div>
      <WorkspaceLink to="/budget">Manage budgets</WorkspaceLink>
      {budgets.error ? <Failure error={budgets.error} /> : null}
    </div>
  );
}

/** The first of `models` without a price, which a budget cannot count. */
export function unpricedModel(
  models: readonly (ModelChoiceRequest | null | undefined)[],
  choices: readonly Choice[],
): string | undefined {
  return choices.find(
    ({ provider, model }) =>
      !priced(model) &&
      models.some((choice) => choice?.providerId === provider.id && choice.model === model.id),
  )?.model.id;
}

/** Why a form cannot be saved with a budget. */
export function Unpriced({ model }: { model: string }) {
  return (
    <p className="error" role="alert">
      {model} has no price. <WorkspaceLink to="/providers">Add its price</WorkspaceLink>, or leave
      the budget unlimited.
    </p>
  );
}

const FIELDS: Record<string, string> = {
  credential: "Credential",
  baseUrl: "Base URL",
  url: "URL",
  manifestCode: "GitHub",
  models: "Models",
  budgetId: "Budget",
  perTicketUsd: "Per ticket",
  perDayUsd: "Per day",
  name: "Name",
};

/** The message of a 422 on one field: `field: message` in the problem's detail. */
function invalid(detail: string): string {
  const [field, ...rest] = detail.split(": ");
  const label = field === undefined ? undefined : FIELDS[field];
  return label && rest.length > 0 ? `${label}: ${rest.join(": ")}` : detail;
}

/** Why a change to providers, defaults or profiles was refused, or the usual failure. */
export function ModelFailure({ error }: { error: unknown }) {
  if (error instanceof ApiError) {
    const message = (() => {
      switch (error.kind) {
        case "no-credentials-key":
          return "The operator has set no key to encrypt credentials: set `model_providers.key_file`.";
        case "name-taken":
          return "This name is taken. Choose another.";
        case "provider-in-use":
          return `In use by ${error.detail ?? "the defaults or a profile"}. Move them to another model first.`;
        case "budget-in-use":
          return `In use by ${error.detail ?? "the defaults or a profile"}. Give them another budget first.`;
        case "run-in-progress":
          return `A run is in progress on ${error.detail ?? "a repository"}. Try again once it ends.`;
        case "unpriced-profiles":
          return `Profiles with a budget would follow a model with no price: ${error.detail ?? ""}.`;
        case "credential-unreadable":
          return "The stored credential no longer opens with the operator's key. Enter it again.";
        case "provider-unavailable":
          return "The provider did not answer. Try again in a moment.";
        case "too-many-checks":
          return `Too many checks. Try again in ${minutes(error.retryAfter)}.`;
        default:
          return error.status === 422 && error.detail ? invalid(error.detail) : undefined;
      }
    })();
    if (message) {
      return (
        <p className="error" role="alert">
          {message}
        </p>
      );
    }
  }
  return <Failure error={error} />;
}
