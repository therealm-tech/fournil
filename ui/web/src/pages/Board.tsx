import {
  useAllTickets,
  useCosts,
  useRepositories,
  useRepositoryIndex,
  useRuns,
} from "../api/queries";
import type { ProjectResponse, RepositoryResponse, TicketSummaryResponse } from "../api/types";
import {
  boardOrder,
  countByGroup,
  GROUPS,
  type Group,
  groupOf,
  isGroup,
  OPEN_STATES,
  oldestAttention,
  stateDetail,
} from "../board";
import { useNow } from "../clock";
import { ConnectionsNotice } from "../components/ConnectionsNotice";
import { Cost } from "../components/cost";
import { NoDefaults } from "../components/NoDefaults";
import { RepoPicker } from "../components/RepoPicker";
import { Failure, Loading } from "../components/states";
import { TicketTable } from "../components/TicketTable";
import { Meter, Tile } from "../components/tile";
import { href, joinList, splitList, useFilters } from "../filters";
import { between, duration, repositoryName, startOfToday } from "../format";
import { useProject } from "../project";
import { NO_COST } from "../spend";
import { WorkspaceLink } from "../workspace";

function Tiles({
  project,
  tickets,
  repositoryId,
}: {
  project: ProjectResponse;
  tickets: TicketSummaryResponse[] | undefined;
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

  return (
    <dl className="tiles" aria-label="Key figures">
      <Tile label="Cost today" value={<Cost cost={spentToday ?? NO_COST} />} meter={null} />
      <Tile
        label="Runs today"
        value={runsToday ?? "–"}
        meter={runsToday ? <Meter ratio={(live ?? 0) / runsToday} /> : null}
        note={live ? <span className="ember-text">{live}&nbsp;live</span> : undefined}
      />
      <Tile
        label="Needs a person"
        value={waiting ?? "–"}
        meter={null}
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

function WaitingList({
  tickets,
  projectName,
}: {
  tickets: TicketSummaryResponse[];
  projectName: string;
}) {
  const now = useNow(30_000);
  const waiting = tickets
    .filter((ticket) => ticket.attention)
    .sort((a, b) => (a.attention?.since ?? "").localeCompare(b.attention?.since ?? ""));
  return (
    <section className="panel" aria-labelledby="board-waiting">
      <h2 id="board-waiting">
        Needs a person <span className="count alert-text">{waiting.length}</span>
      </h2>
      {waiting.length === 0 ? (
        <span className="meta">Nobody is waited on.</span>
      ) : (
        <ul className="plain-list panel-list">
          {waiting.map((ticket) => (
            <li key={ticket.id}>
              <WorkspaceLink
                to={href("/attention", { project: projectName })}
                className="panel-link"
              >
                <span className="row-title">{ticket.title ?? `Issue #${ticket.issue}`}</span>
                <span className="meta">
                  {stateDetail(ticket)}
                  {ticket.attention && ` · ${duration(between(ticket.attention.since, now))}`}
                </span>
              </WorkspaceLink>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

/** A repository's run slots, the busy ones first. */
function slotsOf(repository: RepositoryResponse): { number: number; busy: boolean }[] {
  return Array.from({ length: repository.concurrency }, (_, index) => ({
    number: index + 1,
    busy: index < repository.activeRuns,
  }));
}

function Slots({ repositories }: { repositories: RepositoryResponse[] }) {
  const busy = (r: RepositoryResponse) => Math.min(r.activeRuns, r.concurrency);
  const used = repositories.reduce((sum, r) => sum + busy(r), 0);
  const capacity = repositories.reduce((sum, r) => sum + r.concurrency, 0);
  const widest = Math.max(1, ...repositories.map((r) => r.concurrency));
  return (
    <section className="panel" aria-labelledby="board-slots">
      <h2 id="board-slots">
        Slots{" "}
        <span className="count">
          {used}&nbsp;/&nbsp;{capacity}
        </span>
      </h2>
      <ul className="slot-rows">
        {repositories.map((r) => (
          <li key={r.id}>
            <span className="mono slot-name" title={r.path}>
              {repositoryName(r, r.id)}
            </span>
            <span
              className="slot-cells"
              aria-hidden="true"
              style={{ width: `${(r.concurrency / widest) * 100}%` }}
            >
              {slotsOf(r).map((slot) => (
                <span key={slot.number} className={slot.busy ? "busy" : ""} />
              ))}
            </span>
            <span className="num meta">
              {busy(r)}/{r.concurrency}
            </span>
          </li>
        ))}
      </ul>
    </section>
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
  const all = tickets.data ? [...tickets.data].sort(boardOrder) : undefined;
  const rows = all?.filter((ticket) => !selected || groupOf(ticket.state)?.id === selected);
  const slotRepositories = (repositories.data ?? []).filter(
    (r) => picked.length === 0 || picked.includes(r.id),
  );

  return (
    <main className="page">
      <ConnectionsNotice />
      {project.defaultModels ? null : <NoDefaults />}
      <div className="page-head">
        <div className="page-title">
          <span className="meta">{project.name}</span>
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
      <Tiles project={project} tickets={all} repositoryId={repositoryId} />
      {tickets.error ? (
        <Failure error={tickets.error} />
      ) : all === undefined || rows === undefined ? (
        <Loading />
      ) : (
        <>
          <StateFilter
            tickets={all}
            selected={selected}
            onSelect={(group) => set({ state: group })}
          />
          <div className="with-side">
            <section className="stack" aria-label="Tickets">
              <TicketTable
                tickets={rows}
                repository={repository}
                empty={all.length === 0 ? "No open ticket." : "No ticket in this state."}
              />
              <WorkspaceLink to={href("/tickets", { project: project.name })} className="more">
                All tickets
              </WorkspaceLink>
            </section>
            <aside className="side-panels">
              <WaitingList tickets={all} projectName={project.name} />
              <Slots repositories={slotRepositories} />
            </aside>
          </div>
        </>
      )}
    </main>
  );
}
