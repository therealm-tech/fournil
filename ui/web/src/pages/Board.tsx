import {
  useAllTickets,
  useCosts,
  useRepositories,
  useRepositoryIndex,
  useRuns,
  useTicketCount,
} from "../api/queries";
import type { ProjectResponse, RepositoryResponse, TicketSummaryResponse } from "../api/types";
import {
  countByGroup,
  GROUPS,
  type Group,
  groupOf,
  inProgress,
  isGroup,
  OPEN_STATES,
  oldestAttention,
  upNext,
} from "../board";
import { useNow } from "../clock";
import { ConnectionsNotice } from "../components/ConnectionsNotice";
import { Eyebrow } from "../components/Eyebrow";
import { NoDefaults } from "../components/NoDefaults";
import { RepoPicker } from "../components/RepoPicker";
import { slots } from "../components/repository";
import { Empty, Failure, Loading } from "../components/states";
import { TicketTable } from "../components/TicketTable";
import { Tile } from "../components/tile";
import { UpNextTable } from "../components/UpNextTable";
import { href, joinList, splitList, useFilters } from "../filters";
import { between, duration, plural, startOfDaysAgo, startOfToday, tokens, usd } from "../format";
import { useProject } from "../project";
import { NO_COST } from "../spend";
import { WorkspaceLink } from "../workspace";

function Tiles({
  project,
  tickets,
  repositories,
  repositoryId,
}: {
  project: ProjectResponse;
  tickets: TicketSummaryResponse[] | undefined;
  /** Those the page shows. */
  repositories: readonly RepositoryResponse[];
  repositoryId: string | undefined;
}) {
  const now = useNow(60_000);
  const scope = { projectName: project.name, ...(repositoryId ? { repositoryId } : {}) };
  const today = useCosts({ ...scope, groupBy: "day", since: startOfToday(now) });
  const runs = useRuns({ ...scope, since: startOfToday(now) });
  const spentToday = today.data?.items[0]?.cost;
  const runsToday = runs.data?.total;
  const live = runs.data?.items.filter((run) => run.end === null || run.end === undefined).length;
  const waiting = tickets?.filter((ticket) => ticket.attention).length;
  const oldest = tickets ? oldestAttention(tickets) : undefined;

  const merged = useTicketCount({ ...scope, state: "merged", since: startOfDaysAgo(6, now) });
  const waitingTurn = tickets ? upNext(tickets).length : 0;
  const used = tickets?.filter((ticket) => ticket.state === "running").length ?? 0;
  const capacity = repositories.reduce((sum, repository) => sum + slots(repository), 0);
  const cost = spentToday ?? NO_COST;
  const priced = cost.usd !== null && cost.usd !== undefined;

  return (
    <dl className="tiles" aria-label="Key figures">
      <Tile
        label="Open tickets"
        value={tickets?.length ?? "–"}
        note={waitingTurn ? `${waitingTurn} up next` : undefined}
      />
      <Tile
        label="Runs today"
        value={runsToday ?? "–"}
        note={
          <>
            {live ? (
              <>
                <span className="ember-text">{live}&nbsp;live</span> ·{" "}
              </>
            ) : null}
            {used} of {plural(capacity, "slot")}
          </>
        }
      />
      <Tile
        label="Cost today"
        value={priced ? usd(cost.usd ?? 0) : tokens(cost.tokens)}
        note={
          !priced
            ? "no price"
            : cost.unpricedRuns > 0
              ? `+ ${plural(cost.unpricedRuns, "run")} without a price`
              : undefined
        }
      />
      <Tile
        label="Merged, last 7 days"
        value={merged.data ?? "–"}
        note={
          merged.data ? (
            <WorkspaceLink to={href("/tickets", { project: project.name, state: "merged" })}>
              See them
            </WorkspaceLink>
          ) : undefined
        }
      />
      <Tile
        label="Needs a person"
        value={waiting ?? "–"}
        tone={waiting ? "alert" : undefined}
        note={oldest ? `oldest ${duration(between(oldest, now))}` : undefined}
      />
    </dl>
  );
}

function StateFilter({
  tickets,
  selected,
  onSelect,
}: {
  tickets: TicketSummaryResponse[];
  selected: Group | undefined;
  onSelect: (group: Group | undefined) => void;
}) {
  const counts = countByGroup(tickets);
  const shown = GROUPS.filter((group) => counts[group.id] > 0 || group.id === selected);
  return (
    <section className="state-filter" aria-label="Tickets by state">
      <div className="state-bar" aria-hidden="true">
        {shown.map((group) =>
          counts[group.id] > 0 ? (
            <span
              key={group.id}
              className="swatch"
              data-group={group.id}
              style={{ flex: counts[group.id] }}
            />
          ) : null,
        )}
      </div>
      <div className="row">
        <button
          type="button"
          className="toggle"
          aria-pressed={selected === undefined}
          onClick={() => onSelect(undefined)}
        >
          All <span className="count">{tickets.length}</span>
        </button>
        {shown.map((group) => (
          <button
            key={group.id}
            type="button"
            className="toggle"
            aria-pressed={selected === group.id}
            onClick={() => onSelect(group.id)}
          >
            <span aria-hidden="true" className="swatch key" data-group={group.id} />
            {group.label} <span className="count">{counts[group.id]}</span>
          </button>
        ))}
      </div>
    </section>
  );
}

function Tables({
  tickets,
  selected,
  repository,
}: {
  tickets: TicketSummaryResponse[];
  selected: Group | undefined;
  repository: (id: string) => RepositoryResponse | undefined;
}) {
  if (tickets.length === 0) return <Empty>No open ticket.</Empty>;
  const progress = inProgress(tickets).filter(
    (ticket) => !selected || groupOf(ticket)?.id === selected,
  );
  const next = upNext(tickets);
  return (
    <>
      {selected !== "queue" && (
        <section className="section" aria-label="In progress">
          <h2>
            In progress <span className="count">{progress.length}</span>
          </h2>
          <TicketTable tickets={progress} label="In progress" empty="Nothing in progress." />
        </section>
      )}
      {(!selected || selected === "queue") && (
        <section className="section" aria-label="Up next">
          <h2>
            Up next <span className="count">{next.length}</span>
            <span className="meta">Oldest ready first</span>
          </h2>
          <UpNextTable tickets={next} open={tickets} repository={repository} />
        </section>
      )}
    </>
  );
}

/** The open tickets of the project, those that wait on a person first. */
export function Board() {
  const { get, set } = useFilters();
  const { project, error } = useProject();
  const repositoryId = get("repositoryId");
  const state = get("state");
  const selected = isGroup(state) ? state : undefined;
  const tickets = useAllTickets(
    {
      projectName: project?.name,
      state: OPEN_STATES,
      ...(repositoryId ? { repositoryId } : {}),
    },
    project !== undefined,
  );
  const repositories = useRepositories(project?.name);
  const repository = useRepositoryIndex(project?.name);
  const picked = splitList(repositoryId);

  if (error) return <Failure error={error} />;
  if (project === undefined) return <Loading />;
  const all = tickets.data;
  const shownRepositories = (repositories.data ?? []).filter(
    (r) => picked.length === 0 || picked.includes(r.id),
  );

  return (
    <main className="page">
      <ConnectionsNotice />
      {project.defaultModels ? null : <NoDefaults />}
      <div className="page-head">
        <div className="page-title">
          <Eyebrow project={project} />
          <h1>Board</h1>
        </div>
        <div className="page-actions">
          <div className="picker-slot">
            <RepoPicker
              projectName={project.name}
              selected={picked}
              onChange={(ids) => set({ repositoryId: joinList(ids) })}
            />
          </div>
        </div>
      </div>
      <Tiles
        project={project}
        tickets={all}
        repositories={shownRepositories}
        repositoryId={repositoryId}
      />
      {tickets.error ? (
        <Failure error={tickets.error} />
      ) : all === undefined ? (
        <Loading />
      ) : (
        <>
          <StateFilter
            tickets={all}
            selected={selected}
            onSelect={(group) => set({ state: group })}
          />
          <Tables tickets={all} selected={selected} repository={repository} />
          <WorkspaceLink to={href("/tickets", { project: project.name, state: "all" })}>
            All tickets, merged ones included
          </WorkspaceLink>
        </>
      )}
    </main>
  );
}
