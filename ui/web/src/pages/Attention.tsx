import { Link } from "react-router";
import { MAX_PAGE, useMilestones, useRepositoryIndex, useTicketPages } from "../api/queries";
import type { AttentionReason, MilestoneResponse, TicketSummaryResponse } from "../api/types";
import { useNow } from "../clock";
import { Chip } from "../components/chips";
import { LoginNeeded } from "../components/LoginNeeded";
import { RepoPicker } from "../components/RepoPicker";
import { ticketPath } from "../components/refs";
import { Empty, Failure, Loading } from "../components/states";
import { joinList, splitList, useFilters } from "../filters";
import { ago, inFuture, repositoryName, usd, when } from "../format";
import { useProject } from "../project";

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
            {ticket.attempts.used} of {ticket.attempts.limit} attempts · estimated{" "}
            {usd(ticket.cost.usd)} of {usd(ticket.budgetUsd)}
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
  return (
    <section className="section" aria-label={section.label}>
      <h2>
        <Chip tone="person">{section.chip}</Chip> {section.label}{" "}
        <span className="meta-l">{tickets.length}</span>
      </h2>
      {tickets.length === 0 ? (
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
                      <Link to={ticketPath(ticket.id)}>
                        {ticket.title ?? `Issue #${ticket.issue}`}
                      </Link>
                      <span className="mono meta">
                        #{ticket.issue}
                        {ticket.pullRequest && reason !== "to_merge"
                          ? ` · PR #${ticket.pullRequest.number}`
                          : ""}
                      </span>
                    </div>
                  </th>
                  <td>{repositoryName(repository(ticket.repositoryId), ticket.repositoryId)}</td>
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

/** The repositories where a milestone waits for a person to close it, every check passed. */
function toClose(milestone: MilestoneResponse) {
  return milestone.repositories.filter(
    (repository) =>
      repository.open &&
      repository.nextRelease &&
      !repository.nextRelease.autoRelease &&
      repository.nextRelease.checks.every((check) => check.passed),
  );
}

function MilestonesToClose({
  projectName,
  selected,
  repository,
}: {
  projectName: string;
  selected: string[];
  repository: ReturnType<typeof useRepositoryIndex>;
}) {
  const open = useMilestones(projectName, "open");
  const rows = (open.data?.items ?? []).flatMap((milestone) =>
    toClose(milestone)
      .filter((r) => selected.length === 0 || selected.includes(r.repositoryId))
      .map((r) => ({ milestone, repository: r })),
  );
  return (
    <section className="section" aria-label="Milestones to close">
      <h2>Milestones to close</h2>
      {open.error ? (
        <Failure error={open.error} />
      ) : rows.length === 0 ? (
        <Empty>None.</Empty>
      ) : (
        <ul className="plain-list box">
          {rows.map(({ milestone, repository: r }) => (
            <li key={`${milestone.title}-${r.repositoryId}`} className="spread">
              <span>
                <span className="mono">{milestone.title}</span> in{" "}
                {repositoryName(repository(r.repositoryId), r.repositoryId)}
              </span>
              <a href={r.url}>Close on the forge</a>
            </li>
          ))}
        </ul>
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
      <LoginNeeded project={project} />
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
      {project && (
        <MilestonesToClose
          projectName={project.name}
          selected={splitList(repositoryId)}
          repository={repository}
        />
      )}
    </main>
  );
}
