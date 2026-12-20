import { type FormEvent, useState } from "react";
import { useSaveDefaults } from "../api/models";
import type {
  BudgetResponse,
  DefaultsResponse,
  ModelChoiceRequest,
  UpdateDefaultsRequest,
} from "../api/types";
import {
  amount,
  type BudgetDraft,
  draftAmount,
  MODEL_ROLES,
  type ModelRole,
  ROLE_LABELS,
  SUGGESTED_BUDGET,
  suggestedModels,
} from "../models";
import { BudgetFields, type Choice, ModelFailure, ModelSelect } from "./models";

export type RoleModels = Partial<Record<ModelRole, ModelChoiceRequest>>;

export function budgetDraft(budget: BudgetResponse | null | undefined): BudgetDraft {
  if (!budget) return SUGGESTED_BUDGET;
  return {
    unit: budget.unit,
    perTicket: draftAmount(budget.perTicket),
    attempts: String(budget.attempts),
    perDay: draftAmount(budget.perDay),
    perMilestone: draftAmount(budget.perMilestone),
    perRelease: draftAmount(budget.perRelease),
  };
}

/** The models the defaults name, or those suggested for the workspace's first provider. */
export function initialModels(current: DefaultsResponse, choices: readonly Choice[]): RoleModels {
  if (current.budget !== null && current.budget !== undefined) {
    const models: RoleModels = {};
    for (const role of MODEL_ROLES) {
      const choice = current.models[role];
      if (choice) models[role] = { providerId: choice.providerId, model: choice.model };
    }
    return models;
  }
  const first =
    choices.find(({ provider }) => provider.kind !== "openaiCompatible")?.provider ??
    choices[0]?.provider;
  if (first === undefined) return {};
  return suggestedModels(
    first,
    choices.filter(({ provider }) => provider.id === first.id).map(({ model }) => model),
  );
}

/** What `PUT /defaults` takes, once every role has a model. */
export function defaultsRequest(
  models: RoleModels,
  budget: BudgetDraft,
): UpdateDefaultsRequest | undefined {
  const { specCheck, author, reviewer, releaser } = models;
  if (!specCheck || !author || !reviewer || !releaser) return undefined;
  return {
    models: { specCheck, author, reviewer, releaser },
    budget: {
      unit: budget.unit,
      perTicket: Number(budget.perTicket),
      attempts: Number(budget.attempts),
      perDay: amount(budget.perDay),
      perMilestone: amount(budget.perMilestone),
      perRelease: Number(budget.perRelease),
    },
  };
}

/** The model of each role of the defaults. */
export function DefaultModelFields({
  choices,
  models,
  onChange,
}: {
  choices: Choice[];
  models: RoleModels;
  onChange: (models: RoleModels) => void;
}) {
  return (
    <fieldset className="stack-l">
      <legend>Models</legend>
      <div className="filters">
        {MODEL_ROLES.map((role) => (
          <ModelSelect
            key={role}
            label={ROLE_LABELS[role]}
            choices={choices}
            value={models[role]}
            {...(role === "releaser" ? { hint: "A release has no issue: always this model." } : {})}
            onChange={(choice) => onChange({ ...models, [role]: choice })}
          />
        ))}
      </div>
    </fieldset>
  );
}

export function DefaultsForm({
  current,
  choices,
}: {
  current: DefaultsResponse;
  choices: Choice[];
}) {
  const save = useSaveDefaults();
  const [models, setModels] = useState(() => initialModels(current, choices));
  const [budget, setBudget] = useState(() => budgetDraft(current.budget));
  const [saved, setSaved] = useState(false);

  const submit = (event: FormEvent) => {
    event.preventDefault();
    const request = defaultsRequest(models, budget);
    if (!request) return;
    setSaved(false);
    save.mutate(request, { onSuccess: () => setSaved(true) });
  };

  return (
    <form className="stack-l" onSubmit={submit}>
      <DefaultModelFields choices={choices} models={models} onChange={setModels} />
      <BudgetFields draft={budget} release onChange={setBudget} />
      <p className="meta">For tickets without a profile label, and for releases.</p>
      <span className="row">
        <button type="submit" className="button primary" disabled={save.isPending}>
          Save
        </button>
        {saved ? <span role="status">Saved</span> : null}
      </span>
      {save.error ? <ModelFailure error={save.error} /> : null}
    </form>
  );
}
