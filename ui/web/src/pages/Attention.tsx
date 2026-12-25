import { MAX_PAGE, useRepositoryIndex, useTicketPages } from "../api/queries";
import type { AttentionReason, TicketSummaryResponse } from "../api/types";
import { useNow } from "../clock";
import { Chip } from "../components/chips";
import { Cost } from "../components/cost";
import { RepoPicker } from "../components/RepoPicker";
import { ticketPath } from "../components/refs";
import { RepositoryName } from "../components/repository";
import { Empty, Failure, Loading } from "../components/states";
import { joinList, splitList, useFilters } from "../filters";
import { ago, inFuture, outOf, outOfUsd, when } from "../format";
import { useProject } from "../project";
import { WorkspaceLink } from "../workspace";

const SECTIONS: Record<
  AttentionReason,
  { label: string; chip: string; column: string; since: string }
> = {
  questions: { label: "Questions", chip: "waiting-user", column: "Question", since: "Asked" },
  stopped: { label: "Stopped", chip: "needs-human", column: "Reason", since: "Since" },
  to_merge: {
    label: "To merge",
    chip: "awaiting-merge",
    column: "Pull request",
    since: "Approved",
  },
};

const REASONS: AttentionReason[] = ["questions", "stopped", "to_merge"];

function What({ ticket }: { ticket: TicketSummaryResponse }) {
  const attention = ticket.attention;
  if (!attention) return null;
  switch (attention.reason) {
    case "questions":
      return (
        <ol>
          {attention.questions.map((question) => (
            <li key={question} className="text">
              {question}
            </li>
          ))}
        </ol>
      );
    case "stopped":
      return (
        <div className="stack">
          {attention.detail && <span className="text">{attention.detail}</span>}
          <span className="meta">
            {ticket.attempts.used}
            {outOf(ticket.attempts.limit)} attempts · estimated <Cost cost={ticket.cost} />
            {outOfUsd(ticket.budgetUsd)}
          </span>
        </div>
      );
    case "to_merge":
      return (
        <div className="stack">
          {ticket.pullRequest && (
            <a href={ticket.pullRequest.url}>
              #{ticket.pullRequest.number} {ticket.title ?? ""}
            </a>
          )}
          {attention.detail && <span className="meta text">{attention.detail}</span>}
        </div>
      );
  }
}

function Section({
  reason,
  tickets,
  repository,
}: {
  reason: AttentionReason;
  tickets: TicketSummaryResponse[];
  repository: ReturnType<typeof useRepositoryIndex>;
}) {
  const section = SECTIONS[reason];
  const now = useNow(30_000);
  const count = tickets.length;
  return (
    <section className="section" aria-label={section.label}>
      <h2>
        <Chip tone="person">{section.chip}</Chip> {section.label}{" "}
        <span className="meta-l">{count}</span>
      </h2>
      {count === 0 ? (
        <Empty>None.</Empty>
      ) : (
        <div className="scroll">
          <table className="table">
            <thead>
              <tr>
                <th scope="col" style={{ width: "28%" }}>
                  Ticket
                </th>
                <th scope="col" style={{ width: "12%" }}>
                  Repository
                </th>
                <th scope="col">{section.column}</th>
                <th scope="col" className="right" style={{ width: "16%" }}>
                  {section.since}
                </th>
              </tr>
            </thead>
            <tbody>
              {tickets.map((ticket) => (
                <tr key={ticket.id}>
                  <th scope="row">
                    <div className="stack">
                      <WorkspaceLink to={ticketPath(ticket.id)}>
                        {ticket.title ?? `Issue #${ticket.issue}`}
                      </WorkspaceLink>
                      <span className="mono meta">
                        #{ticket.issue}
                        {ticket.pullRequest && reason !== "to_merge"
                          ? ` · PR #${ticket.pullRequest.number}`
                          : ""}
                      </span>
                    </div>
                  </th>
                  <td>
                    <RepositoryName
                      id={ticket.repositoryId}
                      repository={repository(ticket.repositoryId)}
                    />
                  </td>
                  <td>
                    <What ticket={ticket} />
                  </td>
                  <td className="right num">
                    {ticket.attention && (
                      <div className="stack">
                        <span>
                          {reason === "stopped"
                            ? when(ticket.attention.since, now)
                            : ago(ticket.attention.since, now)}
                        </span>
                        {ticket.attention.reminderAt && (
                          <span className="meta">
                            reminder {inFuture(ticket.attention.reminderAt, now)}
                          </span>
                        )}
                      </div>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </section>
  );
}

export function Attention() {
  const { get, set } = useFilters();
  const { project, error } = useProject();
  const repositoryId = get("repositoryId");
  const pages = useTicketPages(
    { projectName: project?.name, attention: true, ...(repositoryId ? { repositoryId } : {}) },
    MAX_PAGE,
    project !== undefined,
  );
  const repository = useRepositoryIndex(project?.name);
  const tickets = pages.data?.pages.flatMap((page) => page.items) ?? [];

  if (error) return <Failure error={error} />;

  return (
    <main className="page">
      <div className="page-head">
        <div className="page-title">
          <h1>Needs a person</h1>
          <span className="meta-l">Answers and labels go on the issue.</span>
        </div>
        <div className="picker-slot">
          <RepoPicker
            projectName={project?.name}
            selected={splitList(repositoryId)}
            onChange={(ids) => set({ repositoryId: joinList(ids) })}
          />
        </div>
      </div>
      {pages.error ? (
        <Failure error={pages.error} />
      ) : pages.isPending ? (
        <Loading />
      ) : (
        REASONS.map((reason) => (
          <Section
            key={reason}
            reason={reason}
            tickets={tickets.filter((ticket) => ticket.attention?.reason === reason)}
            repository={repository}
          />
        ))
      )}
      {pages.hasNextPage && (
        <button type="button" className="button more" onClick={() => pages.fetchNextPage()}>
          Show more
        </button>
      )}
    </main>
  );
}
