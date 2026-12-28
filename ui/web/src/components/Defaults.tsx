import { type FormEvent, useState } from "react";
import { useSaveDefaults } from "../api/models";
import type { DefaultsResponse, ModelChoiceRequest, UpdateDefaultsRequest } from "../api/types";
import {
  MODEL_ROLES,
  type ModelRole,
  ROLE_LABELS,
  suggestedModels,
  type TermsDraft,
  termsDraft,
  termsRequest,
} from "../models";
import {
  type Choice,
  ModelFailure,
  ModelSelect,
  TermsFields,
  Unpriced,
  unpricedModel,
} from "./models";

export type RoleModels = Partial<Record<ModelRole, ModelChoiceRequest>>;

/** Whether the workspace ever saved its defaults. */
export function areSet(defaults: DefaultsResponse): boolean {
  return defaults.attempts !== null && defaults.attempts !== undefined;
}

/** The models the defaults name, or those suggested for the workspace's first provider. */
export function initialModels(current: DefaultsResponse, choices: readonly Choice[]): RoleModels {
  if (areSet(current)) {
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
  terms: TermsDraft,
): UpdateDefaultsRequest | undefined {
  const { specCheck, author, reviewer } = models;
  if (!specCheck || !author || !reviewer) return undefined;
  return {
    models: { specCheck, author, reviewer },
    ...termsRequest(terms),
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
    <div className="filters">
      {MODEL_ROLES.map((role) => (
        <ModelSelect
          key={role}
          label={ROLE_LABELS[role]}
          choices={choices}
          value={models[role]}
          onChange={(choice) => onChange({ ...models, [role]: choice })}
        />
      ))}
    </div>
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
  const [terms, setTerms] = useState(() => termsDraft(current));
  const [saved, setSaved] = useState(false);
  const unpriced = terms.budgetId ? unpricedModel(Object.values(models), choices) : undefined;

  const submit = (event: FormEvent) => {
    event.preventDefault();
    const request = defaultsRequest(models, terms);
    if (!request) return;
    setSaved(false);
    save.mutate(request, { onSuccess: () => setSaved(true) });
  };

  return (
    <form className="stack-l" onSubmit={submit}>
      <DefaultModelFields choices={choices} models={models} onChange={setModels} />
      <TermsFields draft={terms} onChange={setTerms} />
      {unpriced ? <Unpriced model={unpriced} /> : null}
      <span className="row">
        <button
          type="submit"
          className="button primary"
          disabled={save.isPending || unpriced !== undefined}
        >
          Save
        </button>
        {saved ? <span role="status">Saved</span> : null}
      </span>
      {save.error ? <ModelFailure error={save.error} /> : null}
    </form>
  );
}
