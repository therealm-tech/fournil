import { useId } from "react";
import { ApiError } from "../api/client";
import { useModelProviders, useProviderModels } from "../api/models";
import type {
  BudgetUnit,
  ModelChoiceRequest,
  ModelChoiceResponse,
  ModelProviderResponse,
  ModelResponse,
} from "../api/types";
import { type BudgetDraft, priced } from "../models";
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

const UNITS: readonly { unit: BudgetUnit; label: string }[] = [
  { unit: "usd", label: "Dollars" },
  { unit: "tokens", label: "Tokens" },
];

function Amount({
  label,
  value,
  unit,
  required,
  onChange,
}: {
  label: string;
  value: string;
  /** `undefined` for a count of attempts. */
  unit: BudgetUnit | undefined;
  required?: boolean;
  onChange: (value: string) => void;
}) {
  const id = useId();
  return (
    <div className="field fit">
      <label htmlFor={id}>{label}</label>
      <input
        id={id}
        type="number"
        inputMode={unit === "usd" ? "decimal" : "numeric"}
        min={unit === undefined ? 1 : 0}
        max={unit === undefined ? 100 : undefined}
        step={unit === "usd" ? "0.01" : "1"}
        required={required}
        value={value}
        onChange={(event) => onChange(event.target.value)}
      />
    </div>
  );
}

/** A budget's unit and amounts; with `release`, the release budget too. */
export function BudgetFields({
  draft,
  release,
  onChange,
}: {
  draft: BudgetDraft;
  release?: boolean;
  onChange: (draft: BudgetDraft) => void;
}) {
  const set = (field: keyof BudgetDraft) => (value: string) =>
    onChange({ ...draft, [field]: value });
  return (
    <fieldset className="stack-l">
      <legend>Budget</legend>
      <div className="row" role="radiogroup" aria-label="Unit">
        {UNITS.map(({ unit, label }) => (
          <label key={unit} className="row">
            <input
              type="radio"
              name="unit"
              checked={draft.unit === unit}
              onChange={() => onChange({ ...draft, unit })}
            />
            {label}
          </label>
        ))}
      </div>
      <div className="filters">
        <Amount
          label="Per ticket"
          value={draft.perTicket}
          unit={draft.unit}
          required
          onChange={set("perTicket")}
        />
        <Amount
          label="Attempts"
          value={draft.attempts}
          unit={undefined}
          required
          onChange={set("attempts")}
        />
        <Amount label="Per day" value={draft.perDay} unit={draft.unit} onChange={set("perDay")} />
        <Amount
          label="Per milestone"
          value={draft.perMilestone}
          unit={draft.unit}
          onChange={set("perMilestone")}
        />
        {release ? (
          <Amount
            label="Per release"
            value={draft.perRelease}
            unit={draft.unit}
            required
            onChange={set("perRelease")}
          />
        ) : null}
      </div>
    </fieldset>
  );
}

const FIELDS: Record<string, string> = {
  credential: "Credential",
  baseUrl: "Base URL",
  url: "URL",
  manifestCode: "GitHub",
  models: "Models",
  budget: "Budget",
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
        case "unpriced-profiles":
          return `Dollar profiles would follow a model with no price: ${error.detail ?? ""}.`;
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
