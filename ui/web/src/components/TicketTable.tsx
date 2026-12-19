import type { useRepositoryIndex } from "../api/queries";
import type { TicketStateResponse, TicketSummaryResponse } from "../api/types";
import { groupOf, stateDetail } from "../board";
import { WorkspaceLink } from "../workspace";
import { SpentOfBudget } from "./cost";
import { IssueNumber, ticketPath } from "./refs";
import { RepositoryName } from "./repository";
import { Empty } from "./states";

type RepositoryIndex = ReturnType<typeof useRepositoryIndex>;

/** The states a ticket ends in, which no Board group holds. */
const LEFT: Partial<Record<TicketStateResponse, string>> = {
  closed: "Closed",
  untracked: "Label removed",
};

/** The tickets a blocked one waits on, by issue number. */
function BlockedBy({ ticketIds }: { ticketIds: string[] }) {
  if (ticketIds.length === 0) return null;
  return (
    <span className="meta">
      by{" "}
      {ticketIds.map((id, index) => (
        <span key={id}>
          {index > 0 && ", "}
          <IssueNumber ticketId={id} />
        </span>
      ))}
    </span>
  );
}

function StateCell({ ticket }: { ticket: TicketSummaryResponse }) {
  const group = groupOf(ticket.state);
  const detail = stateDetail(ticket);
  const blocked = ticket.state === "blocked";
  return (
    <div className="stack state-cell">
      <span className="pill" data-group={blocked ? "blocked" : group?.id}>
        {blocked ? "Blocked" : (group?.chip ?? LEFT[ticket.state] ?? ticket.state)}
      </span>
      {blocked ? (
        <BlockedBy ticketIds={ticket.dependsOn} />
      ) : detail ? (
        <span className="meta">{detail}</span>
      ) : null}
    </div>
  );
}

/**
 * Tickets with their state, profile, spend against their budget and attempts: the Tickets page,
 * and the Board's open milestone, which leaves out the milestone column.
 */
export function TicketTable({
  tickets,
  repository,
  milestone = true,
  empty,
}: {
  tickets: TicketSummaryResponse[];
  repository: RepositoryIndex;
  milestone?: boolean;
  empty: string;
}) {
  if (tickets.length === 0) return <Empty>{empty}</Empty>;
  return (
    <div className="scroll">
      <table className="table dense">
        <thead>
          <tr>
            <th scope="col">Ticket</th>
            {milestone ? <th scope="col">Milestone</th> : null}
            <th scope="col">State</th>
            <th scope="col">Profile</th>
            <th scope="col">Spent / budget</th>
            <th scope="col" className="right">
              Attempts
            </th>
          </tr>
        </thead>
        <tbody>
          {tickets.map((ticket) => (
            <tr key={ticket.id}>
              <th scope="row">
                <div className="stack">
                  <WorkspaceLink to={ticketPath(ticket.id)} className="row-title">
                    {ticket.title ?? `Issue #${ticket.issue}`}
                  </WorkspaceLink>
                  <span className="meta row">
                    <RepositoryName
                      id={ticket.repositoryId}
                      repository={repository(ticket.repositoryId)}
                    />
                    <span className="mono">#{ticket.issue}</span>
                  </span>
                </div>
              </th>
              {milestone ? <td className="mono">{ticket.milestoneTitle ?? "—"}</td> : null}
              <td>
                <StateCell ticket={ticket} />
              </td>
              <td className="mono">{ticket.profileName ?? "defaults"}</td>
              <td>
                <SpentOfBudget cost={ticket.cost} limit={ticket.budget} />
              </td>
              <td className="right num">
                {ticket.attempts.used}
                {ticket.attempts.limit ? <>&nbsp;/&nbsp;{ticket.attempts.limit}</> : null}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}
