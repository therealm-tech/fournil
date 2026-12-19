import { useTicket } from "../api/queries";
import { shortId } from "../format";
import { WorkspaceLink } from "../workspace";

export function ticketPath(ticketId: string): string {
  return `/tickets/${encodeURIComponent(ticketId)}`;
}

export function runPath(runId: string): string {
  return `/runs/${encodeURIComponent(runId)}`;
}

export function RunLink({ runId }: { runId: string }) {
  return (
    <WorkspaceLink className="mono" to={runPath(runId)} title={runId}>
      {shortId(runId)}
    </WorkspaceLink>
  );
}

/** A ticket named by id, shown by its issue number and, with `title`, its title. */
export function TicketLink({ ticketId, title = false }: { ticketId: string; title?: boolean }) {
  const { data: ticket } = useTicket(ticketId);
  if (ticket === undefined) {
    return <WorkspaceLink to={ticketPath(ticketId)}>{ticketId}</WorkspaceLink>;
  }
  return (
    <WorkspaceLink to={ticketPath(ticketId)}>
      #{ticket.issue}
      {title && ticket.title ? ` ${ticket.title}` : ""}
    </WorkspaceLink>
  );
}

/** A ticket's issue number, read from its id. */
export function IssueNumber({ ticketId }: { ticketId: string }) {
  const { data } = useTicket(ticketId);
  return <>{data ? `#${data.issue}` : shortId(ticketId)}</>;
}
