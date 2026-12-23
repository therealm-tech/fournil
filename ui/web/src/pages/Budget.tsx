import { useState } from "react";
import { useBudgets, useDeleteBudget } from "../api/models";
import type { BudgetResponse } from "../api/types";
import { BudgetForm, draftOf } from "../components/budgets";
import { Confirm } from "../components/Confirm";
import { Cost } from "../components/cost";
import { ModelFailure } from "../components/models";
import { Empty, Loaded } from "../components/states";
import { outOfUsd, usd } from "../format";
import { managesWorkspace } from "../roles";
import { useWorkspace } from "../workspace";

function limit(value: number | null | undefined): string {
  return value === null || value === undefined ? "None" : usd(value);
}

function holders({ usedByDefaults, profileNames }: BudgetResponse): string {
  return [...(usedByDefaults ? ["defaults"] : []), ...profileNames].join(", ");
}

function BudgetRow({ budget, onEdit }: { budget: BudgetResponse; onEdit?: () => void }) {
  const remove = useDeleteBudget();
  return (
    <tr>
      <th scope="row">
        {budget.name}
        {remove.error ? <ModelFailure error={remove.error} /> : null}
      </th>
      <td className="num">{limit(budget.perTicketUsd)}</td>
      <td className="num">{limit(budget.perDayUsd)}</td>
      <td className="num">
        <Cost cost={budget.spentToday} />
        {outOfUsd(budget.perDayUsd)}
      </td>
      <td>{holders(budget) || "—"}</td>
      {onEdit ? (
        <td className="right">
          <span className="row">
            <button type="button" className="button small" onClick={onEdit}>
              Edit
            </button>
            <Confirm
              label="Delete"
              question={`Delete ${budget.name}?`}
              pending={remove.isPending}
              onConfirm={() => remove.mutate(budget.id)}
            />
          </span>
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
          <h1>Budget</h1>
        </div>
        {manages && !editing ? (
          <button type="button" className="button primary" onClick={() => setEditing({})}>
            New budget
          </button>
        ) : null}
      </div>
      <p className="meta">
        The day is shared by all its profiles, and wins: once it is spent, none of their tickets
        goes on.
      </p>
      {editing ? (
        <section className="box" aria-label={editing.budget ? "Edit budget" : "New budget"}>
          <h2>{editing.budget ? `Edit ${editing.budget.name}` : "New budget"}</h2>
          <BudgetForm
            key={editing.budget?.id ?? ""}
            {...(editing.budget ? { budget: editing.budget } : {})}
            initial={draftOf(editing.budget)}
            submitLabel={editing.budget ? "Save" : "Create budget"}
            actions={
              <button type="button" className="button" onClick={done}>
                Cancel
              </button>
            }
            onSaved={done}
          />
        </section>
      ) : null}
      <Loaded query={budgets}>
        {(list) => (
          <BudgetTable
            budgets={list}
            {...(manages ? { onEdit: (budget: BudgetResponse) => setEditing({ budget }) } : {})}
          />
        )}
      </Loaded>
    </main>
  );
}
