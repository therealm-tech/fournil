import { useBudgets } from "../api/models";
import type { BudgetResponse, RepositoryResponse, TicketSummaryResponse } from "../api/types";
import { useNow } from "../clock";
import { ago, between, duration, repositoryName } from "../format";
import { slots } from "./repository";
import { Empty } from "./states";
import { ProfileCell, TicketCell } from "./TicketTable";
import { BlockedBy, StatePill } from "./ticket-state";

function budgetOf(
  ticket: TicketSummaryResponse,
  budgets: readonly BudgetResponse[],
): BudgetResponse | undefined {
  const { profileName } = ticket;
  return budgets.find((budget) =>
    profileName ? budget.profileNames.includes(profileName) : budget.usedByDefaults,
  );
}

function isDaySpent({ perDayUsd, spentToday }: BudgetResponse): boolean {
  return perDayUsd !== null && perDayUsd !== undefined && (spentToday.usd ?? 0) >= perDayUsd;
}

function WaitsFor({
  ticket,
  repository,
  running,
  budgets,
}: {
  ticket: TicketSummaryResponse;
  repository: RepositoryResponse | undefined;
  /** The tickets of its repository that hold a slot. */
  running: number;
  budgets: readonly BudgetResponse[];
}) {
  const now = useNow(60_000);
  if (ticket.state === "blocked") {
    return (
      <div className="row">
        <StatePill ticket={ticket} />
        <span className="meta">
          <BlockedBy ticketIds={ticket.waitsOn} />
          {ticket.since && <>, for {duration(between(ticket.since, now))}</>}
        </span>
      </div>
    );
  }
  const budget = budgetOf(ticket, budgets);
  if (budget && isDaySpent(budget)) return <>Budget {budget.name}, spent for today</>;
  if (ticket.state === "ready") return <>Its spec check</>;
  if (repository && running >= slots(repository)) {
    return <>A slot in {repositoryName(repository, repository.id)}</>;
  }
  return <>Nothing, starts next</>;
}

/** The tickets that wait their turn, and what for. */
export function UpNextTable({
  tickets,
  open,
  repository,
}: {
  tickets: TicketSummaryResponse[];
  /** Every open ticket on the Board, those that hold the slots included. */
  open: readonly TicketSummaryResponse[];
  repository: (id: string) => RepositoryResponse | undefined;
}) {
  const now = useNow(60_000);
  const { data: budgets = [] } = useBudgets();
  const prioritised = tickets.some((ticket) => ticket.priority);
  if (tickets.length === 0) return <Empty>Nothing waits.</Empty>;
  const running = (repositoryId: string) =>
    open.filter((ticket) => ticket.state === "running" && ticket.repositoryId === repositoryId)
      .length;
  return (
    <div className="scroll">
      <table className="table dense ticket-table" aria-label="Up next">
        <thead>
          <tr>
            <th scope="col">Ticket</th>
            <th scope="col">Waits for</th>
            {prioritised ? <th scope="col">Priority</th> : null}
            <th scope="col">Profile</th>
            <th scope="col" className="right">
              Ready
            </th>
          </tr>
        </thead>
        <tbody>
          {tickets.map((ticket) => (
            <tr key={ticket.id}>
              <TicketCell ticket={ticket} />
              <td>
                <WaitsFor
                  ticket={ticket}
                  repository={repository(ticket.repositoryId)}
                  running={running(ticket.repositoryId)}
                  budgets={budgets}
                />
              </td>
              {prioritised ? <td>{ticket.priority?.label ?? "—"}</td> : null}
              <ProfileCell ticket={ticket} />
              <td className="right num">{ticket.readyAt ? ago(ticket.readyAt, now) : "—"}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}
