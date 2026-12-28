import type { TicketSummaryResponse } from "../api/types";
import { repositoryName } from "../format";
import { WorkspaceLink } from "../workspace";
import { Spent } from "./cost";
import { ticketPath } from "./refs";
import { Empty } from "./states";
import { StateCell } from "./ticket-state";

/** A ticket's title over its repository and issue number: the first cell of its row. */
export function TicketCell({ ticket }: { ticket: TicketSummaryResponse }) {
  return (
    <th scope="row">
      <div className="stack">
        <WorkspaceLink to={ticketPath(ticket.id)} className="row-title">
          {ticket.title ?? `Issue #${ticket.issue}`}
        </WorkspaceLink>
        <span className="mono meta" title={ticket.id}>
          {repositoryName(undefined, ticket.repositoryId)} #{ticket.issue}
        </span>
      </div>
    </th>
  );
}

/** Whether no profile counts for the ticket: its labels name two. */
function hasNoProfile(ticket: TicketSummaryResponse): boolean {
  return ticket.attention?.trigger === "profile_labels_conflict";
}

export function ProfileCell({ ticket }: { ticket: TicketSummaryResponse }) {
  return (
    <td className="mono">{hasNoProfile(ticket) ? "—" : (ticket.profileName ?? "defaults")}</td>
  );
}

function Attempts({ ticket }: { ticket: TicketSummaryResponse }) {
  if (hasNoProfile(ticket)) return <>—</>;
  const { used, limit } = ticket.attempts;
  return (
    <>
      {used}
      {limit ? <>&nbsp;/&nbsp;{limit}</> : null}
    </>
  );
}

/** Tickets with their state, profile, spend and attempts. */
export function TicketTable({
  tickets,
  label,
  empty,
}: {
  tickets: TicketSummaryResponse[];
  label: string;
  empty: string;
}) {
  if (tickets.length === 0) return <Empty>{empty}</Empty>;
  return (
    <div className="scroll">
      <table className="table dense ticket-table" aria-label={label}>
        <thead>
          <tr>
            <th scope="col">Ticket</th>
            <th scope="col">State</th>
            <th scope="col">Profile</th>
            <th scope="col">Spent</th>
            <th scope="col" className="right">
              Attempts
            </th>
          </tr>
        </thead>
        <tbody>
          {tickets.map((ticket) => (
            <tr key={ticket.id}>
              <TicketCell ticket={ticket} />
              <td>
                <StateCell ticket={ticket} />
              </td>
              <ProfileCell ticket={ticket} />
              <td>
                <Spent cost={ticket.cost} limitUsd={ticket.budgetUsd} />
              </td>
              <td className="right num">
                <Attempts ticket={ticket} />
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}
