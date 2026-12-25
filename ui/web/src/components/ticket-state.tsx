import { useTicket } from "../api/queries";
import type { TicketSummaryResponse } from "../api/types";
import { groupOf, isStuck, stateDetail, stateLabel } from "../board";
import { useNow } from "../clock";
import { ago, between, duration, repositoryName } from "../format";
import { WorkspaceLink } from "../workspace";
import { ticketPath } from "./refs";

/** "worker #131", in full on hover: two forges may hold a repository of the same name. */
export function TicketRef({ ticketId, link = false }: { ticketId: string; link?: boolean }) {
  const { data } = useTicket(ticketId);
  const text = data ? `${repositoryName(undefined, data.repositoryId)} #${data.issue}` : ticketId;
  return link ? (
    <WorkspaceLink to={ticketPath(ticketId)} className="mono" title={ticketId}>
      {text}
    </WorkspaceLink>
  ) : (
    <span title={ticketId}>{text}</span>
  );
}

/** "by web #146, api #12", nothing when it waits on none. */
export function BlockedBy({ ticketIds }: { ticketIds: string[] }) {
  if (ticketIds.length === 0) return null;
  return (
    <>
      by{" "}
      {ticketIds.map((id, index) => (
        <span key={id}>
          {index > 0 && ", "}
          <TicketRef ticketId={id} link />
        </span>
      ))}
    </>
  );
}

/** "Blocked for 8 d by worker #131". */
export function StuckFor({ ticket }: { ticket: TicketSummaryResponse }) {
  const now = useNow(60_000);
  return (
    <>
      Blocked{ticket.since ? ` for ${duration(between(ticket.since, now))}` : ""}{" "}
      <BlockedBy ticketIds={ticket.waitsOn} />
    </>
  );
}

export function StatePill({ ticket }: { ticket: TicketSummaryResponse }) {
  const blocked = ticket.state === "blocked" && !isStuck(ticket);
  return (
    <span className="pill" data-group={blocked ? "blocked" : groupOf(ticket)?.id}>
      {stateLabel(ticket)}
    </span>
  );
}

function Detail({ ticket }: { ticket: TicketSummaryResponse }) {
  const now = useNow(60_000);
  if (isStuck(ticket)) return <StuckFor ticket={ticket} />;
  if (ticket.state === "blocked") return <BlockedBy ticketIds={ticket.waitsOn} />;
  if (ticket.state === "merged" && ticket.since) return <>{ago(ticket.since, now)}</>;
  return <>{stateDetail(ticket)}</>;
}

/** A ticket's state, and the line that says why under it. */
export function StateCell({ ticket }: { ticket: TicketSummaryResponse }) {
  return (
    <div className="stack state-cell">
      <StatePill ticket={ticket} />
      <span className="meta">
        <Detail ticket={ticket} />
      </span>
    </div>
  );
}
