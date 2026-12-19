import { useState } from "react";
import { Link } from "react-router";
import {
  useAllRuns,
  useCosts,
  useRepositories,
  useRepositoryIndex,
  useRuns,
  useTicketIndex,
} from "../api/queries";
import type {
  AmountResponse,
  CostResponse,
  ProjectResponse,
  RepositoryResponse,
  RoleResponse,
  RunSummaryResponse,
  TicketResponse,
  UnitResponse,
} from "../api/types";
import { useNow } from "../clock";
import { RoleChip } from "../components/chips";
import { Cost } from "../components/cost";
import { LoginNeeded } from "../components/LoginNeeded";
import { RepoPicker } from "../components/RepoPicker";
import { RunLink, ticketPath } from "../components/refs";
import { Empty, Failure, Loading } from "../components/states";
import { Meter, Tile } from "../components/tile";
import { joinList, splitList, useFilters } from "../filters";
import { between, budget, duration, inUnit, repositoryName, startOfToday } from "../format";
import { useProject } from "../project";
import { isRole, ROLES, roleSummary, runMatches, runOutcome } from "../runs";
import { isNothing, NO_COST, share, spentIn, sumCosts } from "../spend";

const FINISHED_PAGE = 10;

const ROLE_NAMES: Record<RoleResponse, string> = {
  author: "Author",
  reviewer: "Reviewer",
  releaser: "Releaser",
  spec_check: "Spec check",
};

type RepositoryIndex = ReturnType<typeof useRepositoryIndex>;
type TicketIndex = (id: string | null | undefined) => TicketResponse | undefined;

/** The ticket a run worked on, or the release it made, over where it ran and what else. */
function RunSubject({
  run,
  ticket,
  repository,
  more,
}: {
  run: RunSummaryResponse;
  ticket: TicketResponse | undefined;
  repository: RepositoryIndex;
  more: string[];
}) {
  const where = repositoryName(repository(run.repositoryId), run.repositoryId);
  return (
    <div className="stack">
      {run.ticketId ? (
        <Link className="row-title" to={ticketPath(run.ticketId)}>
          {ticket?.title ?? run.ticketId}
        </Link>
      ) : (
        <span className="row-title">Release {run.releaseVersion ?? ""}</span>
      )}
      <span className="mono meta">
        {[ticket ? `${where} #${ticket.issue}` : where, ...more].join(" · ")}
      </span>
    </div>
  );
}

function LiveRuns({
  runs,
  ticket,
  repository,
  empty,
}: {
  runs: RunSummaryResponse[];
  ticket: TicketIndex;
  repository: RepositoryIndex;
  empty: string;
}) {
  const now = useNow(30_000);
  if (runs.length === 0) return <Empty>{empty}</Empty>;
  return (
    <div className="scroll">
      <table className="table dense">
        <thead>
          <tr>
            <th scope="col">Run</th>
            <th scope="col">Ticket</th>
            <th scope="col">Role</th>
            <th scope="col" className="right">
              Running for
            </th>
            <th scope="col" className="right">
              Cost so far
            </th>
          </tr>
        </thead>
        <tbody>
          {runs.map((run) => {
            const worked = ticket(run.ticketId);
            const more = [
              ...(worked ? [`try ${worked.attempts.used}/${worked.attempts.limit}`] : []),
              ...(run.resumed ? ["resumed"] : []),
            ];
            return (
              <tr key={run.id}>
                <th scope="row">
                  <RunLink runId={run.id} />
                </th>
                <td>
                  <RunSubject run={run} ticket={worked} repository={repository} more={more} />
                </td>
                <td>
                  <RoleChip role={run.role} />
                </td>
                <td className="right num ember-text">
                  <span className="dot ember" aria-hidden="true" />{" "}
                  {duration(between(run.startedAt, now))}
                </td>
                <td className="right">
                  <Cost cost={run.cost} />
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
  ticket,
  repository,
  empty,
}: {
  runs: RunSummaryResponse[];
  ticket: TicketIndex;
  repository: RepositoryIndex;
  empty: string;
}) {
  const now = useNow(30_000);
  if (runs.length === 0) return <Empty>{empty}</Empty>;
  return (
    <div className="scroll">
      <table className="table dense">
        <thead>
          <tr>
            <th scope="col">Run</th>
            <th scope="col">Ticket</th>
            <th scope="col">Role</th>
            <th scope="col">Outcome</th>
            <th scope="col" className="right">
              Took
            </th>
            <th scope="col" className="right">
              Cost
            </th>
          </tr>
        </thead>
        <tbody>
          {runs.map((run) => {
            const outcome = runOutcome(run);
            const ended = run.endedAt ? [`${duration(between(run.endedAt, now))} ago`] : [];
            return (
              <tr key={run.id}>
                <th scope="row">
                  <RunLink runId={run.id} />
                </th>
                <td>
                  <RunSubject
                    run={run}
                    ticket={ticket(run.ticketId)}
                    repository={repository}
                    more={ended}
                  />
                </td>
                <td>
                  <RoleChip role={run.role} />
                </td>
                <td>
                  {outcome && (
                    <span className="pill" data-tone={outcome.tone}>
                      {outcome.label}
                    </span>
                  )}
                </td>
                <td className="right num">
                  {run.endedAt ? duration(between(run.startedAt, run.endedAt)) : ""}
                </td>
                <td className="right">
                  <Cost cost={run.cost} />
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}

function RoleFilter({
  selected,
  onSelect,
}: {
  selected: RoleResponse | undefined;
  onSelect: (role: RoleResponse | undefined) => void;
}) {
  return (
    <fieldset className="row choices">
      <legend className="visually-hidden">Role</legend>
      <button
        type="button"
        className="toggle"
        aria-pressed={selected === undefined}
        onClick={() => onSelect(undefined)}
      >
        All roles
      </button>
      {ROLES.map((role) => (
        <button
          key={role}
          type="button"
          className="toggle"
          aria-pressed={selected === role}
          onClick={() => onSelect(role)}
        >
          {ROLE_NAMES[role]}
        </button>
      ))}
    </fieldset>
  );
}

function CostByRepository({
  repositories,
  spent,
  total,
  unit,
  daily,
}: {
  repositories: RepositoryResponse[];
  spent: Map<string, RunSummaryResponse["cost"]>;
  total: CostResponse;
  unit: UnitResponse;
  daily: AmountResponse | undefined;
}) {
  const counted = (cost: CostResponse | undefined) => (cost ? (spentIn(cost, unit) ?? 0) : 0);
  const all = counted(total);
  const rows = repositories
    .map((repository) => ({ repository, cost: spent.get(repository.id) }))
    .sort((a, b) => counted(b.cost) - counted(a.cost));
  return (
    <section className="panel" aria-labelledby="runs-cost">
      <h2 id="runs-cost">Cost today by repository</h2>
      <ul className="cost-rows">
        {rows.map(({ repository, cost }) => (
          <li key={repository.id}>
            <span className="mono">{repositoryName(repository, repository.id)}</span>
            <span className={cost && !isNothing(cost) ? undefined : "meta"}>
              <Cost cost={cost ?? NO_COST} />
            </span>
            <Meter ratio={all ? counted(cost) / all : 0} />
          </li>
        ))}
      </ul>
      {daily !== undefined && (
        <p className="cost-budget meta">
          Daily budget
          <span className="num">
            {inUnit(all, unit)} / {budget(daily)}
          </span>
        </p>
      )}
    </section>
  );
}

function RunsBody({
  project,
  repositoryId,
  role,
  find,
}: {
  project: ProjectResponse;
  repositoryId: string | undefined;
  role: RoleResponse | undefined;
  find: string;
}) {
  const { set } = useFilters();
  const now = useNow(60_000);
  const [shown, setShown] = useState(FINISHED_PAGE);
  const since = startOfToday(now);
  const scope = { projectName: project.name, ...(repositoryId ? { repositoryId } : {}) };
  const live = useRuns({ ...scope, active: true });
  const today = useAllRuns({ ...scope, since });
  const costs = useCosts({ ...scope, groupBy: "repository", since });
  const repositories = useRepositories(project.name);
  const repository = useRepositoryIndex(project.name);
  const ticket = useTicketIndex([
    ...new Set(
      [...(live.data?.items ?? []), ...(today.data ?? [])].flatMap((run) =>
        run.ticketId ? [run.ticketId] : [],
      ),
    ),
  ]);

  const failed = [live, today, costs, repositories].find((query) => query.error)?.error;
  if (failed) return <Failure error={failed} />;
  if (!live.data || !today.data || !costs.data || !repositories.data) return <Loading />;

  const picked = splitList(repositoryId);
  const inScope = repositories.data.filter(
    (repo) => picked.length === 0 || picked.includes(repo.id),
  );
  const capacity = inScope.reduce((sum, repo) => sum + repo.concurrency, 0);
  const spent = new Map(costs.data.items.map((group) => [group.key, group.cost]));
  const total = sumCosts(costs.data.items.map((group) => group.cost));
  const unit = project.budgets.unit;
  const daily = project.budgets.daily ?? undefined;
  const kept = (run: RunSummaryResponse) =>
    (role === undefined || run.role === role) && runMatches(run, ticket(run.ticketId), find);
  const liveRuns = live.data.items.filter(kept);
  const finished = today.data
    .filter((run) => run.endedAt)
    .sort((a, b) => (b.endedAt ?? "").localeCompare(a.endedAt ?? ""))
    .filter(kept);
  const going = live.data.total;
  const filtered = role !== undefined || find.trim() !== "";

  return (
    <>
      <dl className="tiles">
        <Tile
          label="Live now"
          value={going}
          meter={null}
          note={`${going} of ${capacity} slots`}
          tone={going > 0 ? "live" : undefined}
        />
        <Tile
          label="Runs today"
          value={today.data.length}
          meter={null}
          note={roleSummary(today.data) || "None yet"}
        />
        <Tile
          label="Cost today"
          value={<Cost cost={total} />}
          meter={daily ? <Meter ratio={share(total, daily) ?? 1} /> : null}
          note={daily !== undefined ? `of ${budget(daily)} daily` : undefined}
        />
        <Tile
          label="Per run"
          value={
            today.data.length ? inUnit((spentIn(total, unit) ?? 0) / today.data.length, unit) : "–"
          }
          meter={null}
          note="average today"
        />
      </dl>
      <RoleFilter selected={role} onSelect={(picked) => set({ role: picked })} />
      <div className="with-side">
        <div className="stack-l">
          <section className="panel table-panel" aria-labelledby="runs-live">
            <h2>
              <span id="runs-live">Live</span>{" "}
              <span className="num ember-text">{liveRuns.length}</span>
            </h2>
            <LiveRuns
              runs={liveRuns}
              ticket={ticket}
              repository={repository}
              empty={filtered ? "No run matches." : "No run is going."}
            />
          </section>
          <section className="panel table-panel" aria-labelledby="runs-finished">
            <h2>
              <span id="runs-finished">Finished today</span>{" "}
              <span className="num meta-l">{finished.length}</span>
            </h2>
            <FinishedRuns
              runs={finished.slice(0, shown)}
              ticket={ticket}
              repository={repository}
              empty={filtered ? "No run matches." : "No run ended today."}
            />
            {finished.length > shown && (
              <button
                type="button"
                className="button more"
                onClick={() => setShown(shown + FINISHED_PAGE)}
              >
                Show {Math.min(FINISHED_PAGE, finished.length - shown)} more
              </button>
            )}
          </section>
        </div>
        <aside className="side-panels">
          <CostByRepository
            repositories={inScope}
            spent={spent}
            total={total}
            unit={unit}
            daily={daily}
          />
        </aside>
      </div>
    </>
  );
}

export function Runs() {
  const { get, set } = useFilters();
  const { project, error } = useProject();
  const [find, setFind] = useState("");
  const repositoryId = get("repositoryId");
  const role = get("role");

  if (error) return <Failure error={error} />;

  return (
    <main className="page">
      <LoginNeeded project={project} />
      <div className="page-head">
        <div className="page-title">
          {project && <span className="meta">{project.name}</span>}
          <h1>Runs</h1>
        </div>
        <div className="page-actions">
          <div className="field find">
            <label htmlFor="runs-find">Find</label>
            <input
              id="runs-find"
              type="search"
              placeholder="Ticket or run"
              value={find}
              onChange={(event) => setFind(event.target.value)}
            />
          </div>
          <div className="picker-slot">
            <RepoPicker
              projectName={project?.name}
              selected={splitList(repositoryId)}
              onChange={(ids) => set({ repositoryId: joinList(ids) })}
            />
          </div>
        </div>
      </div>
      {project === undefined ? (
        <Loading />
      ) : (
        <RunsBody
          project={project}
          repositoryId={repositoryId}
          role={isRole(role) ? role : undefined}
          find={find}
        />
      )}
    </main>
  );
}
