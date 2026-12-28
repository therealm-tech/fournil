import { useState } from "react";
import { useBudgets, useDeleteBudget } from "../api/models";
import { useCosts } from "../api/queries";
import type { BudgetResponse } from "../api/types";
import { useNow } from "../clock";
import { BudgetForm, draftOf } from "../components/budgets";
import { Confirm } from "../components/Confirm";
import { Spent } from "../components/cost";
import { Eyebrow } from "../components/Eyebrow";
import { ModelFailure } from "../components/models";
import { Empty, Failure, Loaded, Loading } from "../components/states";
import { limit, startOfDaysAgo, startOfToday } from "../format";
import { managesWorkspace } from "../roles";
import { NO_COST } from "../spend";
import { useWorkspace, WorkspaceLink } from "../workspace";

/** The key the costs give the runs that count against no profile. */
const DEFAULTS = "defaults";

function Limit({ usd }: { usd: number | null | undefined }) {
  return usd === null || usd === undefined ? <span className="meta">None</span> : limit(usd);
}

function holders({ usedByDefaults, profileNames }: BudgetResponse): string[] {
  return [...(usedByDefaults ? [DEFAULTS] : []), ...profileNames];
}

/** A budget that limits nothing: neither the defaults nor a profile picked it. */
function NotPicked({ linked }: { linked: boolean }) {
  return linked ? (
    <span className="meta">
      Limits nothing until <WorkspaceLink to="/profiles">the defaults or a profile</WorkspaceLink>{" "}
      pick it
    </span>
  ) : (
    <span className="meta">None</span>
  );
}

function BudgetRow({ budget, onEdit }: { budget: BudgetResponse; onEdit?: () => void }) {
  const names = holders(budget);
  return (
    <tr>
      <th scope="row">{budget.name}</th>
      <td className="num">
        <Limit usd={budget.perTicketUsd} />
      </td>
      <td className="num">
        <Limit usd={budget.perDayUsd} />
      </td>
      <td>
        <Spent cost={budget.spentToday} limitUsd={budget.perDayUsd} />
      </td>
      <td>
        {names.length === 0 ? (
          <NotPicked linked={onEdit !== undefined} />
        ) : onEdit ? (
          <WorkspaceLink to="/profiles">{names.join(", ")}</WorkspaceLink>
        ) : (
          names.join(", ")
        )}
      </td>
      {onEdit ? (
        <td className="right">
          <button
            type="button"
            className="button small"
            aria-label={`Edit ${budget.name}`}
            onClick={onEdit}
          >
            Edit
          </button>
        </td>
      ) : null}
    </tr>
  );
}

function BudgetTable({
  budgets,
  onEdit,
}: {
  budgets: BudgetResponse[];
  /** Absent for those who may only read. */
  onEdit?: (budget: BudgetResponse) => void;
}) {
  if (budgets.length === 0) return <Empty>No budgets. Every ticket spends without a limit.</Empty>;
  return (
    <section className="section" aria-label="Budgets">
      <div className="scroll">
        <table className="table">
          <thead>
            <tr>
              <th scope="col">Budget</th>
              <th scope="col">Per ticket</th>
              <th scope="col">Per day</th>
              <th scope="col">Spent today</th>
              <th scope="col">Profiles</th>
              {onEdit ? (
                <th scope="col" className="right">
                  <span className="visually-hidden">Actions</span>
                </th>
              ) : null}
            </tr>
          </thead>
          <tbody>
            {budgets.map((budget) => (
              <BudgetRow
                key={budget.id}
                budget={budget}
                {...(onEdit ? { onEdit: () => onEdit(budget) } : {})}
              />
            ))}
          </tbody>
        </table>
      </div>
    </section>
  );
}

function DeleteBudget({ budget, onDeleted }: { budget: BudgetResponse; onDeleted: () => void }) {
  const remove = useDeleteBudget();
  return (
    <>
      <Confirm
        label="Delete"
        question={`Delete ${budget.name}?`}
        pending={remove.isPending}
        onConfirm={() => remove.mutate(budget.id, { onSuccess: onDeleted })}
      />
      {remove.error ? <ModelFailure error={remove.error} /> : null}
    </>
  );
}

/** What each profile spent, with or without a budget. */
function SpentByProfile({ budgets }: { budgets: BudgetResponse[] }) {
  const now = new Date(useNow(60_000));
  const today = useCosts({ groupBy: "profile", since: startOfToday(now) });
  const month = useCosts({ groupBy: "profile", since: startOfDaysAgo(29, now) });
  const error = today.error ?? month.error;
  if (error) return <Failure error={error} />;
  if (!today.data || !month.data) return <Loading />;
  // The API lists every existing profile, spent or not: one missing today was deleted.
  const spentToday = new Map(today.data.items.map(({ key, cost }) => [key, cost]));
  const profiles = month.data.items.toSorted(
    (a, b) => Number(b.key === DEFAULTS) - Number(a.key === DEFAULTS) || a.key.localeCompare(b.key),
  );
  if (profiles.length === 0) return null;
  return (
    <section className="section" aria-labelledby="spent-by-profile">
      <h2 id="spent-by-profile">Spent, by profile</h2>
      <div className="scroll">
        <table className="table">
          <thead>
            <tr>
              <th scope="col">Profile</th>
              <th scope="col">Budget</th>
              <th scope="col">Today</th>
              <th scope="col">Last 30 days</th>
            </tr>
          </thead>
          <tbody>
            {profiles.map(({ key, cost }) => (
              <tr key={key}>
                <th scope="row" className="mono">
                  {key}
                </th>
                <td>
                  {budgets.find((budget) => holders(budget).includes(key))?.name ??
                    (spentToday.has(key) ? "Unlimited" : <span className="meta">Deleted</span>)}
                </td>
                <td>
                  <Spent cost={spentToday.get(key) ?? NO_COST} />
                </td>
                <td>
                  <Spent cost={cost} />
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </section>
  );
}

type Editing = { budget?: BudgetResponse } | undefined;

/** The workspace's budgets, which everyone reads and its owners and admins change. */
export function Budget() {
  const { role } = useWorkspace();
  const budgets = useBudgets();
  const [editing, setEditing] = useState<Editing>(undefined);
  const manages = managesWorkspace(role);
  const done = () => setEditing(undefined);
  return (
    <main className="page">
      <div className="page-head">
        <div className="page-title">
          <Eyebrow project={undefined} />
          <h1>Budgets</h1>
        </div>
        {manages ? (
          <button type="button" className="button primary" onClick={() => setEditing({})}>
            New budget
          </button>
        ) : null}
      </div>
      <Loaded query={budgets}>
        {(list) => (
          <>
            <BudgetTable
              budgets={list}
              {...(manages ? { onEdit: (budget: BudgetResponse) => setEditing({ budget }) } : {})}
            />
            {editing ? (
              <section className="box" aria-label={editing.budget ? "Edit budget" : "New budget"}>
                <h2>{editing.budget ? `Edit ${editing.budget.name}` : "New budget"}</h2>
                <BudgetForm
                  key={editing.budget?.id ?? ""}
                  {...(editing.budget ? { budget: editing.budget } : {})}
                  initial={draftOf(editing.budget)}
                  submitLabel={editing.budget ? "Save" : "Create budget"}
                  actions={
                    <>
                      <button type="button" className="button" onClick={done}>
                        Cancel
                      </button>
                      {editing.budget ? (
                        <DeleteBudget budget={editing.budget} onDeleted={done} />
                      ) : null}
                    </>
                  }
                  onSaved={done}
                />
              </section>
            ) : null}
            <SpentByProfile budgets={list} />
          </>
        )}
      </Loaded>
    </main>
  );
}
