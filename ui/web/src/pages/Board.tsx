import { Link } from "react-router";
import {
  useCosts,
  useMilestone,
  useMilestones,
  useRepositoryIndex,
  useRuns,
  useTicketPages,
} from "../api/queries";
import type {
  MilestoneResponse,
  ProjectResponse,
  TicketSummaryResponse,
  TicketsQuery,
} from "../api/types";
import { useNow } from "../clock";
import { StateChip } from "../components/chips";
import { Cost } from "../components/cost";
import { LoginNeeded } from "../components/LoginNeeded";
import { MilestoneSwitcher } from "../components/MilestoneSwitcher";
import { NoOpenMilestone } from "../components/NoOpenMilestone";
import { RepoPicker } from "../components/RepoPicker";
import { IssueNumber, ticketPath } from "../components/refs";
import { RepositoryName } from "../components/repository";
import { Stat } from "../components/stat";
import { Failure, Loaded, Loading } from "../components/states";
import { href, joinList, splitList, useFilters } from "../filters";
import { ago, between, duration, plural, startOfToday, usd } from "../format";
import { useProject } from "../project";

const COLUMNS = [
  { title: "To do", states: "ready,spec-check,blocked,queued" },
  { title: "Running", states: "running" },
  { title: "Shipping", states: "publishing,ci,review,merging" },
  { title: "Waiting on a person", states: "waiting-user,needs-human,awaiting-merge" },
  { title: "Merged", states: "merged" },
] as const;

const PER_COLUMN = 20;

const CI_LABELS = { none: "", pending: "CI running", green: "CI green", red: "CI red" } as const;

function cardMeta(ticket: TicketSummaryResponse, now: Date): string {
  const pr = ticket.pullRequest ? `PR #${ticket.pullRequest.number}` : undefined;
  switch (ticket.state) {
    case "running": {
      const parts = [
        `attempt ${ticket.attempts.used}/${ticket.attempts.limit}`,
        usd(ticket.cost.usd),
      ];
      if (ticket.since) parts.push(duration(between(ticket.since, now)));
      return parts.join(" · ");
    }
    case "ci":
      return [pr, ticket.pullRequest ? CI_LABELS[ticket.pullRequest.ci] : ""]
        .filter(Boolean)
        .join(" · ");
    case "waiting-user":
      return ticket.since ? `since ${duration(between(ticket.since, now))}` : "";
    case "needs-human":
      return ticket.attention?.detail ?? "";
    case "merged":
      return [pr, ticket.since ? ago(ticket.since, now) : undefined].filter(Boolean).join(" · ");
    default:
      return pr ?? "";
  }
}

/** The tickets a blocked one waits on, by issue number. */
function Needs({ ticketIds }: { ticketIds: string[] }) {
  if (ticketIds.length === 0) return null;
  return (
    <>
      needs{" "}
      {ticketIds.map((id, index) => (
        <span key={id}>
          {index > 0 && ", "}
          <IssueNumber ticketId={id} />
        </span>
      ))}
    </>
  );
}

function Column({
  title,
  query,
  projectName,
}: {
  title: string;
  query: TicketsQuery;
  projectName: string;
}) {
  const pages = useTicketPages(query, PER_COLUMN);
  const repository = useRepositoryIndex(projectName);
  const now = useNow(30_000);
  const tickets = pages.data?.pages.flatMap((page) => page.items) ?? [];
  const total = pages.data?.pages[0]?.total ?? 0;
  const left = total - tickets.length;
  const headingId = `column-${title.replace(/\W+/g, "-").toLowerCase()}`;

  return (
    <section className="column" aria-labelledby={headingId}>
      <h2 id={headingId}>
        {title} <span className="meta-l">{pages.data ? total : ""}</span>
      </h2>
      {pages.error ? <Failure error={pages.error} /> : pages.isPending ? <Loading /> : null}
      {tickets.map((ticket) => {
        const attention = ticket.attention !== undefined && ticket.attention !== null;
        return (
          <Link
            key={ticket.id}
            className="card"
            to={attention ? href("/attention", { project: projectName }) : ticketPath(ticket.id)}
          >
            <div className="row">
              <span className="mono meta">#{ticket.issue}</span>
              <span className="meta">
                <RepositoryName
                  id={ticket.repositoryId}
                  repository={repository(ticket.repositoryId)}
                />
              </span>
            </div>
            <div className="card-title">{ticket.title ?? `Issue #${ticket.issue}`}</div>
            <div className="row">
              <StateChip state={ticket.state} />
              <span className="meta">
                {ticket.state === "blocked" ? (
                  <Needs ticketIds={ticket.dependsOn} />
                ) : (
                  cardMeta(ticket, now)
                )}
              </span>
            </div>
          </Link>
        );
      })}
      {pages.hasNextPage && (
        <button
          type="button"
          className="dashed"
          disabled={pages.isFetchingNextPage}
          onClick={() => pages.fetchNextPage()}
        >
          Show {Math.min(left, PER_COLUMN)} more
        </button>
      )}
    </section>
  );
}

function Stats({
  project,
  milestone,
  repositoryId,
}: {
  project: ProjectResponse;
  milestone: MilestoneResponse;
  repositoryId: string | undefined;
}) {
  const now = useNow(60_000);
  const active = useRuns({
    projectName: project.name,
    milestoneTitle: milestone.title,
    active: true,
    ...(repositoryId ? { repositoryId } : {}),
  });
  const today = useCosts({ groupBy: "day", since: startOfToday(now) });
  const activeRepositories = new Set(active.data?.items.map((run) => run.repositoryId)).size;
  const spentToday = today.data?.items[0];
  const daily = project.budgets.dailyUsd ?? undefined;
  const limit = milestone.limitUsd ?? undefined;
  const { merged, total } = milestone.tickets;

  return (
    <dl className="stats">
      <Stat
        label="Merged"
        value={merged}
        of={`of ${total}`}
        ratio={total ? merged / total : 0}
        tone="ship"
      />
      <Stat
        label="Runs"
        value={active.data?.total ?? "–"}
        of={
          active.data ? `in ${plural(activeRepositories, "repository", "repositories")}` : undefined
        }
      />
      <Stat
        label="Estimated cost today"
        value={spentToday ? <Cost cost={spentToday.cost} /> : usd(0)}
        of={daily !== undefined ? `of ${usd(daily)}` : undefined}
        ratio={daily ? (spentToday?.cost.usd ?? 0) / daily : undefined}
      />
      <Stat
        label={`Estimated cost of ${milestone.title}`}
        value={<Cost cost={milestone.cost} />}
        of={limit !== undefined ? `of ${usd(limit)}` : undefined}
        ratio={limit ? milestone.cost.usd / limit : undefined}
      />
    </dl>
  );
}

/** The board of the open milestone the URL names, or of the project's first open one. */
export function Board() {
  const { get, set } = useFilters();
  const { project, error } = useProject();
  const open = useMilestones(project?.name, "open");
  const title = get("milestone") ?? open.data?.items[0]?.title;
  const milestone = useMilestone(project?.name, title);
  const repositoryId = get("repositoryId");

  if (error) return <Failure error={error} />;
  if (project === undefined) return <Loading />;
  if (open.data && title === undefined) {
    return (
      <main className="page">
        <LoginNeeded project={project} />
        <h1>Board</h1>
        <NoOpenMilestone project={project} />
      </main>
    );
  }

  return (
    <main className="page">
      <LoginNeeded project={project} />
      <Loaded query={milestone}>
        {(current) => (
          <>
            <div className="page-head">
              <MilestoneSwitcher projectName={project.name} milestone={current} />
              <div className="picker-slot">
                <RepoPicker
                  projectName={project.name}
                  selected={splitList(repositoryId)}
                  onChange={(ids) => set({ repositoryId: joinList(ids) })}
                />
              </div>
            </div>
            <Stats project={project} milestone={current} repositoryId={repositoryId} />
            <div className="columns">
              {COLUMNS.map((column) => (
                <Column
                  key={column.title}
                  title={column.title}
                  projectName={project.name}
                  query={{
                    projectName: project.name,
                    milestoneTitle: current.title,
                    state: column.states,
                    ...(repositoryId ? { repositoryId } : {}),
                  }}
                />
              ))}
            </div>
          </>
        )}
      </Loaded>
    </main>
  );
}
