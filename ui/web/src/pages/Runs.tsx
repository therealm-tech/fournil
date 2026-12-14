import { useCosts, useRepositoryIndex, useRunPages, useRuns, useTicket } from "../api/queries";
import type { RunSummaryResponse } from "../api/types";
import { useNow } from "../clock";
import { RoleChip } from "../components/chips";
import { Cost } from "../components/cost";
import { LoginNeeded } from "../components/LoginNeeded";
import { RepoPicker } from "../components/RepoPicker";
import { RunLink, TicketLink } from "../components/refs";
import { RepositoryName } from "../components/repository";
import { Stat } from "../components/stat";
import { Empty, Failure, Loaded } from "../components/states";
import { joinList, splitList, useFilters } from "../filters";
import { bareUsd, between, duration, plural, startOfToday, usd } from "../format";
import { useProject } from "../project";

const FINISHED_PAGE = 10;

/** The ticket a run worked on, or the release it made. */
function RunSubject({ run }: { run: RunSummaryResponse }) {
  if (run.ticketId) return <TicketLink ticketId={run.ticketId} title />;
  return <span>Release {run.releaseVersion ?? ""}</span>;
}

function BudgetLeft({ ticketId }: { ticketId: string | null | undefined }) {
  const { data: ticket } = useTicket(ticketId ?? undefined);
  if (!ticket) return null;
  return <>{bareUsd(Math.max(0, ticket.budgetUsd - ticket.cost.usd))}</>;
}

type RepositoryIndex = ReturnType<typeof useRepositoryIndex>;

function ActiveRuns({
  runs,
  repository,
}: {
  runs: RunSummaryResponse[];
  repository: RepositoryIndex;
}) {
  const now = useNow(30_000);
  if (runs.length === 0) return <Empty>No run is going.</Empty>;
  return (
    <div className="scroll">
      <table className="table">
        <thead>
          <tr>
            <th scope="col">Run</th>
            <th scope="col">Ticket</th>
            <th scope="col">Repository</th>
            <th scope="col" className="right">
              Repository slots
            </th>
            <th scope="col">Role</th>
            <th scope="col" className="right">
              Elapsed
            </th>
            <th scope="col" className="right">
              Estimated cost (USD)
            </th>
            <th scope="col" className="right">
              Ticket budget left (USD)
            </th>
          </tr>
        </thead>
        <tbody>
          {runs.map((run) => {
            const repo = repository(run.repositoryId);
            return (
              <tr key={run.id}>
                <th scope="row">
                  <RunLink runId={run.id} />
                </th>
                <td>
                  <RunSubject run={run} />
                </td>
                <td>
                  <RepositoryName id={run.repositoryId} repository={repo} />
                </td>
                <td className="right num">
                  {repo ? `${repo.activeRuns} of ${repo.concurrency}` : ""}
                </td>
                <td>
                  <RoleChip role={run.role} />
                </td>
                <td className="right num">{duration(between(run.startedAt, now))}</td>
                <td className="right">
                  <Cost cost={run.cost} bare />
                </td>
                <td className="right num">
                  <BudgetLeft ticketId={run.ticketId} />
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}

function FinishedRuns({
  runs,
  repository,
}: {
  runs: RunSummaryResponse[];
  repository: RepositoryIndex;
}) {
  if (runs.length === 0) return <Empty>No run ended today.</Empty>;
  return (
    <div className="scroll">
      <table className="table">
        <thead>
          <tr>
            <th scope="col">Run</th>
            <th scope="col">Ticket</th>
            <th scope="col">Repository</th>
            <th scope="col">Role</th>
            <th scope="col" className="right">
              Duration
            </th>
            <th scope="col" className="right">
              Estimated cost (USD)
            </th>
            <th scope="col">Outcome</th>
          </tr>
        </thead>
        <tbody>
          {runs.map((run) => (
            <tr key={run.id}>
              <th scope="row">
                <RunLink runId={run.id} />
              </th>
              <td>
                <RunSubject run={run} />
              </td>
              <td>
                <RepositoryName id={run.repositoryId} repository={repository(run.repositoryId)} />
              </td>
              <td>
                <RoleChip role={run.role} />
              </td>
              <td className="right num">
                {run.endedAt ? duration(between(run.startedAt, run.endedAt)) : ""}
              </td>
              <td className="right">
                <Cost cost={run.cost} bare />
              </td>
              <td className="mono meta">{run.outcome ?? run.end?.replace(/_/g, " ") ?? ""}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

export function Runs() {
  const { get, set } = useFilters();
  const { project, error } = useProject();
  const repositoryId = get("repositoryId");
  const now = useNow(60_000);
  const scope = {
    ...(project ? { projectName: project.name } : {}),
    ...(repositoryId ? { repositoryId } : {}),
  };
  const active = useRuns({ ...scope, active: true }, undefined, project !== undefined);
  const finished = useRunPages(
    { ...scope, active: false, since: startOfToday(now) },
    FINISHED_PAGE,
  );
  const today = useCosts({ groupBy: "day", since: startOfToday(now) });
  const repository = useRepositoryIndex(project?.name);
  const spentToday = today.data?.items[0];
  const daily = project?.budgets.dailyUsd ?? undefined;
  const finishedRuns = finished.data?.pages.flatMap((page) => page.items) ?? [];
  const finishedTotal = finished.data?.pages[0]?.total ?? 0;
  const activeRepositories = new Set(active.data?.items.map((run) => run.repositoryId)).size;

  if (error) return <Failure error={error} />;

  return (
    <main className="page">
      <LoginNeeded project={project} />
      <div className="page-head">
        <h1>Runs</h1>
        <div className="picker-slot">
          <RepoPicker
            projectName={project?.name}
            selected={splitList(repositoryId)}
            onChange={(ids) => set({ repositoryId: joinList(ids) })}
          />
        </div>
      </div>
      <dl className="stats">
        <Stat
          label="Active runs"
          value={active.data?.total ?? "–"}
          of={
            active.data
              ? `in ${plural(activeRepositories, "repository", "repositories")}`
              : undefined
          }
        />
        <Stat
          label="Estimated cost today"
          value={spentToday ? <Cost cost={spentToday.cost} /> : usd(0)}
          of={daily !== undefined ? `of ${usd(daily)}` : undefined}
          ratio={daily ? (spentToday?.cost.usd ?? 0) / daily : undefined}
        />
      </dl>
      <section className="section" aria-label="Active">
        <h2>
          Active <span className="meta-l">{active.data?.total ?? ""}</span>
        </h2>
        <Loaded query={active}>
          {(page) => <ActiveRuns runs={page.items} repository={repository} />}
        </Loaded>
      </section>
      <section className="section" aria-label="Finished today">
        <h2>
          Finished today <span className="meta-l">{finished.data ? finishedTotal : ""}</span>
        </h2>
        <Loaded query={finished}>
          {() => <FinishedRuns runs={finishedRuns} repository={repository} />}
        </Loaded>
        {finished.hasNextPage && (
          <button
            type="button"
            className="button more"
            disabled={finished.isFetchingNextPage}
            onClick={() => finished.fetchNextPage()}
          >
            Show {Math.min(FINISHED_PAGE, finishedTotal - finishedRuns.length)} more
          </button>
        )}
      </section>
    </main>
  );
}
