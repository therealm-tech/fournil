import { useBudgets } from "../api/models";
import type { ProfileBudgetResponse } from "../api/types";
import { Empty, Loaded } from "../components/states";
import { showAmount } from "../models";
import { managesWorkspace } from "../roles";
import { useWorkspace, WorkspaceLink } from "../workspace";

function unpricedNote(row: ProfileBudgetResponse): string | undefined {
  if (row.budget.unit !== "tokens" || row.unpriced.length === 0) return undefined;
  const models = row.unpriced
    .map(({ providerName, model }) => `${providerName ?? "unknown provider"} · ${model}`)
    .join(", ");
  return `Can't count dollars: ${models} ${row.unpriced.length === 1 ? "has" : "have"} no price.`;
}

function BudgetRow({ row }: { row: ProfileBudgetResponse }) {
  const { budget } = row;
  const note = unpricedNote(row);
  return (
    <tr>
      <th scope="row">
        <span className="stack">
          {row.profileName ?? "defaults"}
          <span className="meta mono">
            {row.profileName ? `fournil::profile::${row.profileName}` : "no label"}
          </span>
          {note ? <span className="meta">{note}</span> : null}
        </span>
      </th>
      <td>{budget.unit === "usd" ? "Dollars" : "Tokens"}</td>
      <td className="num">{showAmount(budget.unit, budget.perTicket)}</td>
      <td className="num">{budget.attempts}</td>
      <td className="num">{showAmount(budget.unit, budget.perDay)}</td>
      <td className="num">{showAmount(budget.unit, budget.perMilestone)}</td>
      <td className="num">{row.profileName ? "—" : showAmount(budget.unit, budget.perRelease)}</td>
    </tr>
  );
}

function BudgetTable({ rows }: { rows: ProfileBudgetResponse[] }) {
  if (rows.length === 0) return <Empty>No budget set.</Empty>;
  return (
    <section className="section" aria-label="Budgets">
      <div className="scroll">
        <table className="table">
          <thead>
            <tr>
              <th scope="col">Profile</th>
              <th scope="col">Unit</th>
              <th scope="col">Per ticket</th>
              <th scope="col">Attempts</th>
              <th scope="col">Per day</th>
              <th scope="col">Per milestone</th>
              <th scope="col">Per release</th>
            </tr>
          </thead>
          <tbody>
            {rows.map((row) => (
              <BudgetRow key={row.profileName ?? ""} row={row} />
            ))}
          </tbody>
        </table>
      </div>
    </section>
  );
}

/** What the defaults and each profile may spend, for everyone in the workspace. */
export function Budget() {
  const { role } = useWorkspace();
  const budgets = useBudgets();
  return (
    <main className="page">
      <div className="page-head">
        <div className="page-title">
          <h1>Budget</h1>
        </div>
        {managesWorkspace(role) ? (
          <WorkspaceLink to="/profiles" className="button">
            Edit on Profiles
          </WorkspaceLink>
        ) : null}
      </div>
      <p className="meta">
        Each profile has its own budget, in its own unit, counted apart. Tickets without a profile
        label, and releases, use the workspace defaults.
      </p>
      <Loaded query={budgets}>{(rows) => <BudgetTable rows={rows} />}</Loaded>
    </main>
  );
}
