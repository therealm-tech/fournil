import { type FormEvent, useState } from "react";
import { useDefaults, useSaveDefaults } from "../api/models";
import type { BudgetResponse, DefaultsResponse, ModelChoiceRequest } from "../api/types";
import {
  BudgetFields,
  type Choice,
  ModelFailure,
  ModelSelect,
  showChoice,
  useChoices,
} from "../components/models";
import { Empty, Loaded, Loading } from "../components/states";
import {
  amount,
  type BudgetDraft,
  draftAmount,
  MODEL_ROLES,
  type ModelRole,
  ROLE_LABELS,
  SUGGESTED_BUDGET,
  showAmount,
  suggestedModels,
} from "../models";
import { managesWorkspace } from "../roles";
import { useWorkspace, WorkspaceLink } from "../workspace";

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

function DefaultsForm({ current, choices }: { current: DefaultsResponse; choices: Choice[] }) {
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
              onChange={(choice) => setModels({ ...models, [role]: choice })}
            />
          ))}
        </div>
      </fieldset>
      <BudgetFields draft={budget} release onChange={setBudget} />
      <p className="meta">For tickets without a profile, and for releases.</p>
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

function Editor({ current }: { current: DefaultsResponse }) {
  const choices = useChoices();
  if (choices === undefined) return <Loading />;
  if (choices.length === 0) {
    return (
      <Empty>
        No models to choose from.{" "}
        <WorkspaceLink to="/providers">Add a model provider</WorkspaceLink>
      </Empty>
    );
  }
  return <DefaultsForm current={current} choices={choices} />;
}

function Summary({ current }: { current: DefaultsResponse }) {
  const budget = current.budget;
  if (!budget) return <Empty>No default models or budget. Owners and admins set them.</Empty>;
  const rows: [string, string][] = [
    ["Unit", budget.unit === "usd" ? "Dollars" : "Tokens"],
    ["Per ticket", showAmount(budget.unit, budget.perTicket)],
    ["Attempts", String(budget.attempts)],
    ["Per day", showAmount(budget.unit, budget.perDay)],
    ["Per milestone", showAmount(budget.unit, budget.perMilestone)],
    ["Per release", showAmount(budget.unit, budget.perRelease)],
  ];
  return (
    <div className="stack-l">
      <section className="section" aria-label="Models">
        <h2>Models</h2>
        <table className="table">
          <tbody>
            {MODEL_ROLES.map((role) => {
              const choice = current.models[role];
              return (
                <tr key={role}>
                  <th scope="row">{ROLE_LABELS[role]}</th>
                  <td>{choice ? showChoice(choice) : "—"}</td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </section>
      <section className="section" aria-label="Budget">
        <h2>Budget</h2>
        <table className="table">
          <tbody>
            {rows.map(([label, value]) => (
              <tr key={label}>
                <th scope="row">{label}</th>
                <td className="num">{value}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </section>
    </div>
  );
}

/** The default model of each role and the default budget: changed by owners and admins. */
export function Budget() {
  const { role } = useWorkspace();
  const defaults = useDefaults();
  return (
    <main className="page">
      <div className="page-head">
        <div className="page-title">
          <h1>Budget</h1>
        </div>
      </div>
      <Loaded query={defaults}>
        {(current) =>
          managesWorkspace(role) ? <Editor current={current} /> : <Summary current={current} />
        }
      </Loaded>
    </main>
  );
}
