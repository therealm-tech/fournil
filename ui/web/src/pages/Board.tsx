import {
  useAllTickets,
  useCosts,
  useMilestone,
  useMilestones,
  useRepositories,
  useRepositoryIndex,
  useRuns,
} from "../api/queries";
import type {
  MilestoneResponse,
  ProjectResponse,
  RepositoryResponse,
  TicketSummaryResponse,
} from "../api/types";
import {
  BOARD_STATES,
  boardOrder,
  countByGroup,
  GROUPS,
  type Group,
  groupOf,
  isGroup,
  oldestAttention,
  stateDetail,
} from "../board";
import { useNow } from "../clock";
import { Cost } from "../components/cost";
import { MilestoneSwitcher } from "../components/MilestoneSwitcher";
import { NoDefaults } from "../components/NoDefaults";
import { NoOpenMilestone } from "../components/NoOpenMilestone";
import { RepoPicker } from "../components/RepoPicker";
import { IssueNumber, ticketPath } from "../components/refs";
import { RepositoryName } from "../components/repository";
import { Empty, Failure, Loaded, Loading } from "../components/states";
import { Meter, Tile } from "../components/tile";
import { href, joinList, splitList, useFilters } from "../filters";
import { between, budget, duration, repositoryName, startOfToday } from "../format";
import { useProject } from "../project";
import { isNothing, NO_COST, share } from "../spend";
import { WorkspaceLink } from "../workspace";

const CI_LABELS = { none: "", pending: "CI pending", green: "CI green", red: "CI red" } as const;

const DAY_MS = 86_400_000;

type RepositoryIndex = ReturnType<typeof useRepositoryIndex>;

function Tiles({
  project,
  milestone,
  tickets,
  repositoryId,
}: {
  project: ProjectResponse;
  milestone: MilestoneResponse;
  tickets: TicketSummaryResponse[] | undefined;
  repositoryId: string | undefined;
}) {
  const now = useNow(60_000);
  const scope = { projectName: project.name, ...(repositoryId ? { repositoryId } : {}) };
  const today = useCosts({ ...scope, groupBy: "day", since: startOfToday(now) });
  const runs = useRuns({ ...scope, since: startOfToday(now) });
  const spentToday = today.data?.items[0]?.cost;
  const daily = project.budgets?.daily ?? undefined;
  const limit = milestone.limit ?? undefined;
  const runsToday = runs.data?.total;
  const live = runs.data?.items.filter((run) => run.end === null || run.end === undefined).length;
  const { merged, total } = milestone.tickets;
  const waiting = tickets?.filter((ticket) => ticket.attention).length;
  const oldest = tickets ? oldestAttention(tickets) : undefined;

  return (
    <dl className="tiles" aria-label="Key figures">
      <Tile
        label="Cost today"
        value={<Cost cost={spentToday ?? NO_COST} />}
        meter={daily ? <Meter ratio={share(spentToday ?? NO_COST, daily) ?? 1} /> : null}
        note={daily !== undefined ? `of ${budget(daily)} daily` : undefined}
      />
      <Tile
        label="Milestone spend"
        value={<Cost cost={milestone.cost} />}
        meter={limit ? <Meter ratio={share(milestone.cost, limit) ?? 1} /> : null}
        note={limit !== undefined ? `of ${budget(limit)}` : undefined}
      />
      <Tile
        label="Runs today"
        value={runsToday ?? "–"}
        meter={runsToday ? <Meter ratio={(live ?? 0) / runsToday} /> : null}
        note={live ? <span className="ember-text">{live}&nbsp;live</span> : undefined}
      />
      <Tile
        label="Merged"
        value={merged}
        of={`/ ${total}`}
        meter={<Meter ratio={total ? merged / total : 0} tone="ok" />}
        note={`tickets in ${milestone.title}`}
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

/** The tickets a blocked one waits on, by issue number. */
function BlockedBy({ ticketIds }: { ticketIds: string[] }) {
  if (ticketIds.length === 0) return null;
  return (
    <span className="meta">
      by{" "}
      {ticketIds.map((id, index) => (
        <span key={id}>
          {index > 0 && ", "}
          <IssueNumber ticketId={id} />
        </span>
      ))}
    </span>
  );
}

function StateCell({ ticket }: { ticket: TicketSummaryResponse }) {
  const group = groupOf(ticket.state);
  const detail = stateDetail(ticket);
  const blocked = ticket.state === "blocked";
  return (
    <div className="stack state-cell">
      <span className="pill" data-group={blocked ? "blocked" : group?.id}>
        {blocked ? "Blocked" : (group?.chip ?? ticket.state)}
      </span>
      {blocked ? (
        <BlockedBy ticketIds={ticket.dependsOn} />
      ) : detail ? (
        <span className="meta">{detail}</span>
      ) : null}
    </div>
  );
}

function CostCell({ ticket }: { ticket: TicketSummaryResponse }) {
  if (isNothing(ticket.cost)) return <span className="faint">—</span>;
  if (ticket.state === "merged" || !ticket.budget) return <Cost cost={ticket.cost} />;
  const ratio = share(ticket.cost, ticket.budget) ?? 1;
  return (
    <div className="stack">
      <span className="num">
        <Cost cost={ticket.cost} /> <span className="meta">/ {budget(ticket.budget)}</span>
      </span>
      <Meter ratio={ratio} tone={ratio >= 1 ? "alert" : "ember"} size="s" />
    </div>
  );
}

function PullRequestCell({ ticket }: { ticket: TicketSummaryResponse }) {
  const pr = ticket.pullRequest;
  if (!pr) return <span className="faint">—</span>;
  const ci = ticket.state === "merged" ? "none" : pr.ci;
  return (
    <a href={pr.url} className="pr">
      <span className="mono">#{pr.number}</span>
      {ci !== "none" && <span className={`ci-status ${ci}`}>{CI_LABELS[ci]}</span>}
    </a>
  );
}

function TicketTable({
  tickets,
  repository,
}: {
  tickets: TicketSummaryResponse[];
  repository: RepositoryIndex;
}) {
  const now = useNow(30_000);
  if (tickets.length === 0) return <Empty>No ticket in this state.</Empty>;
  return (
    <div className="scroll">
      <table className="table dense">
        <thead>
          <tr>
            <th scope="col">Ticket</th>
            <th scope="col">State</th>
            <th scope="col" className="right">
              Tries
            </th>
            <th scope="col">Estimated cost</th>
            <th scope="col">Pull request</th>
            <th scope="col" className="right">
              Since
            </th>
          </tr>
        </thead>
        <tbody>
          {tickets.map((ticket) => (
            <tr key={ticket.id}>
              <th scope="row">
                <div className="stack">
                  <WorkspaceLink to={ticketPath(ticket.id)} className="row-title">
                    {ticket.title ?? `Issue #${ticket.issue}`}
                  </WorkspaceLink>
                  <span className="meta row">
                    <RepositoryName
                      id={ticket.repositoryId}
                      repository={repository(ticket.repositoryId)}
                    />
                    <span className="mono">#{ticket.issue}</span>
                  </span>
                </div>
              </th>
              <td>
                <StateCell ticket={ticket} />
              </td>
              <td className="right num">
                {ticket.attempts.used}/{ticket.attempts.limit}
              </td>
              <td>
                <CostCell ticket={ticket} />
              </td>
              <td>
                <PullRequestCell ticket={ticket} />
              </td>
              <td className="right num meta">
                {ticket.since ? duration(between(ticket.since, now)) : ""}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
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

function day(milestone: MilestoneResponse, now: Date): string | undefined {
  if (!milestone.startedAt) return undefined;
  return `day ${Math.floor(between(milestone.startedAt, now) / DAY_MS) + 1}`;
}

/** The board of the open milestone the URL names, or of the project's first open one. */
export function Board() {
  const { get, set } = useFilters();
  const { project, error } = useProject();
  const now = useNow(60_000);
  const open = useMilestones(project?.name, "open");
  const title = get("milestone") ?? open.data?.items[0]?.title;
  const milestone = useMilestone(project?.name, title);
  const repositoryId = get("repositoryId");
  const state = get("state");
  const selected = isGroup(state) ? state : undefined;
  const tickets = useAllTickets(
    {
      projectName: project?.name,
      milestoneTitle: title,
      state: BOARD_STATES,
      ...(repositoryId ? { repositoryId } : {}),
    },
    project !== undefined && title !== undefined,
  );
  const repositories = useRepositories(project?.name);
  const repository = useRepositoryIndex(project?.name);
  const picked = splitList(repositoryId);

  if (error) return <Failure error={error} />;
  if (project === undefined) return <Loading />;
  const idle = project.defaultModels ? null : <NoDefaults />;
  if (open.data && title === undefined) {
    return (
      <main className="page">
        <h1>Board</h1>
        {idle}
        <NoOpenMilestone project={project} />
      </main>
    );
  }

  const all = tickets.data ? [...tickets.data].sort(boardOrder) : undefined;
  const rows = all?.filter((ticket) => !selected || groupOf(ticket.state)?.id === selected);
  const slotRepositories = (repositories.data ?? []).filter(
    (r) => picked.length === 0 || picked.includes(r.id),
  );

  return (
    <main className="page">
      {idle}
      <Loaded query={milestone}>
        {(current) => {
          const days = day(current, now);
          return (
            <>
              <div className="page-head">
                <div className="page-title">
                  <span className="meta">
                    {project.name} / milestone {current.title}
                    {days ? ` · ${days}` : ""}
                  </span>
                  <h1>Board</h1>
                </div>
                <div className="page-actions">
                  <MilestoneSwitcher projectName={project.name} milestone={current} compact />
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
                milestone={current}
                tickets={all}
                repositoryId={repositoryId}
              />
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
                    <section aria-label="Tickets">
                      <TicketTable tickets={rows} repository={repository} />
                    </section>
                    <aside className="side-panels">
                      <WaitingList tickets={all} projectName={project.name} />
                      <Slots repositories={slotRepositories} />
                    </aside>
                  </div>
                </>
              )}
            </>
          );
        }}
      </Loaded>
    </main>
  );
}
