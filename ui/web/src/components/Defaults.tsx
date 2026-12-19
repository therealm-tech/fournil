import { type FormEvent, useState } from "react";
import { useSaveDefaults } from "../api/models";
import type { BudgetResponse, DefaultsResponse, ModelChoiceRequest } from "../api/types";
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

type RoleModels = Partial<Record<ModelRole, ModelChoiceRequest>>;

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
function initialModels(current: DefaultsResponse, choices: readonly Choice[]): RoleModels {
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
    const { specCheck, author, reviewer, releaser } = models;
    if (!specCheck || !author || !reviewer || !releaser) return;
    setSaved(false);
    save.mutate(
      {
        models: { specCheck, author, reviewer, releaser },
        budget: {
          unit: budget.unit,
          perTicket: Number(budget.perTicket),
          attempts: Number(budget.attempts),
          perDay: amount(budget.perDay),
          perMilestone: amount(budget.perMilestone),
          perRelease: Number(budget.perRelease),
        },
      },
      { onSuccess: () => setSaved(true) },
    );
  };

  return (
    <form className="stack-l" onSubmit={submit}>
      <fieldset className="stack-l">
        <legend>Models</legend>
        <div className="filters">
          {MODEL_ROLES.map((role) => (
            <ModelSelect
              key={role}
              label={ROLE_LABELS[role]}
              choices={choices}
              value={models[role]}
              {...(role === "releaser"
                ? { hint: "A release has no issue: always this model." }
                : {})}
              onChange={(choice) => setModels({ ...models, [role]: choice })}
            />
          ))}
        </div>
      </fieldset>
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
