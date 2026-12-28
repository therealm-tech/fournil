import { MAX_PAGE, useRepositoryIndex, useTicket, useTicketPages } from "../api/queries";
import type { AttentionReason, RepositoryResponse, TicketSummaryResponse } from "../api/types";
import { attentionLabel } from "../board";
import { useNow } from "../clock";
import { Eyebrow } from "../components/Eyebrow";
import { RepoPicker } from "../components/RepoPicker";
import { Empty, Failure, Loading } from "../components/states";
import { TicketCell } from "../components/TicketTable";
import { StuckFor } from "../components/ticket-state";
import { joinList, splitList, useFilters } from "../filters";
import { ago, inFuture, repositoryName } from "../format";
import { useProject } from "../project";

const REASONS: Record<AttentionReason, string> = {
  stuck: "Stuck",
  questions: "Questions",
  stopped: "Stopped",
  to_merge: "To merge",
};

const ORDER = Object.keys(REASONS);

function order(ticket: TicketSummaryResponse): number {
  return ORDER.indexOf(ticket.attention?.reason ?? "to_merge");
}

function Why({
  ticket,
  repository,
}: {
  ticket: TicketSummaryResponse;
  repository: RepositoryResponse | undefined;
}) {
  const attention = ticket.attention;
  switch (attention?.reason) {
    case "stuck":
      return (
        <span>
          <StuckFor ticket={ticket} />
        </span>
      );
    case "questions":
      return attention.questions.length === 0 ? null : (
        <ol>
          {attention.questions.map((question) => (
            <li key={question} className="text">
              {question}
            </li>
          ))}
        </ol>
      );
    case "stopped":
      return <span className="text">{attention.detail ?? attentionLabel(ticket)}</span>;
    case "to_merge":
      return (
        <span>
          {repository?.settings?.autoMerge === false
            ? "Approved. Auto-merge is off for this repository."
            : "Approved. A person merges it."}
        </span>
      );
    case undefined:
      return null;
  }
}

function ForgeButton({ url, label }: { url: string; label: string }) {
  return (
    <a className="button small" href={url}>
      {label}
    </a>
  );
}

/** Opens what a stuck ticket waits on, or its own issue when that ticket is not readable. */
function OpenBlocker({ ticket }: { ticket: TicketSummaryResponse }) {
  const { data: blocker } = useTicket(ticket.waitsOn[0]);
  return blocker ? (
    <ForgeButton
      url={blocker.url}
      label={`Open ${repositoryName(undefined, blocker.repositoryId)} #${blocker.issue}`}
    />
  ) : (
    <ForgeButton url={ticket.url} label="Open the issue" />
  );
}

function NextStep({ ticket }: { ticket: TicketSummaryResponse }) {
  switch (ticket.attention?.reason) {
    case "stuck":
      return <OpenBlocker ticket={ticket} />;
    case "questions":
      return <ForgeButton url={ticket.url} label="Answer on the issue" />;
    case "to_merge":
      return ticket.pullRequest ? (
        <ForgeButton
          url={ticket.pullRequest.url}
          label={`Open pull request #${ticket.pullRequest.number}`}
        />
      ) : (
        <ForgeButton url={ticket.url} label="Open the issue" />
      );
    default:
      return <ForgeButton url={ticket.url} label="Fix on the issue" />;
  }
}

function Row({
  ticket,
  repository,
}: {
  ticket: TicketSummaryResponse;
  repository: RepositoryResponse | undefined;
}) {
  const now = useNow(30_000);
  const attention = ticket.attention;
  if (!attention) return null;
  return (
    <tr>
      <TicketCell ticket={ticket} />
      <td>
        <div className="stack">
          <span className="pill" data-group="person">
            {REASONS[attention.reason]}
          </span>
          <Why ticket={ticket} repository={repository} />
        </div>
      </td>
      <td className="num">
        <div className="stack">
          <span>{ago(attention.since, now)}</span>
          {attention.reminderAt && (
            <span className="meta">reminder {inFuture(attention.reminderAt, now)}</span>
          )}
        </div>
      </td>
      <td className="right">
        <NextStep ticket={ticket} />
      </td>
    </tr>
  );
}

export function Attention() {
  const { get, set } = useFilters();
  const { project, shownName, error } = useProject();
  const repositoryId = get("repositoryId");
  const pages = useTicketPages(
    { projectId: project?.id, attention: true, ...(repositoryId ? { repositoryId } : {}) },
    MAX_PAGE,
    project !== undefined,
  );
  const repository = useRepositoryIndex(project?.id);
  const tickets = (pages.data?.pages.flatMap((page) => page.items) ?? []).sort(
    (a, b) =>
      order(a) - order(b) || (a.attention?.since ?? "").localeCompare(b.attention?.since ?? ""),
  );

  if (error) return <Failure error={error} />;

  return (
    <main className="page">
      <div className="page-head">
        <div className="page-title">
          <Eyebrow project={shownName} />
          <h1>Needs a person</h1>
        </div>
        <div className="picker-slot">
          <RepoPicker
            projectId={project?.id}
            selected={splitList(repositoryId)}
            onChange={(ids) => set({ repositoryId: joinList(ids) })}
          />
        </div>
      </div>
      {pages.error ? (
        <Failure error={pages.error} />
      ) : pages.isPending ? (
        <Loading />
      ) : tickets.length === 0 ? (
        <Empty>No ticket needs a person.</Empty>
      ) : (
        <div className="scroll">
          <table className="table" aria-label="Tickets waiting for a person">
            <thead>
              <tr>
                <th scope="col" style={{ width: "26%" }}>
                  Ticket
                </th>
                <th scope="col">Why</th>
                <th scope="col" style={{ width: "14%" }}>
                  Since
                </th>
                <th scope="col" className="right" style={{ width: "22%" }}>
                  Next step
                </th>
              </tr>
            </thead>
            <tbody>
              {tickets.map((ticket) => (
                <Row key={ticket.id} ticket={ticket} repository={repository(ticket.repositoryId)} />
              ))}
            </tbody>
          </table>
        </div>
      )}
      {pages.hasNextPage && (
        <button type="button" className="button more" onClick={() => pages.fetchNextPage()}>
          Show more
        </button>
      )}
    </main>
  );
}
