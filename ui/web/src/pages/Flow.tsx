import type { ReactNode } from "react";
import {
  MAX_PAGE,
  useAllTickets,
  useEventPages,
  useRepositories,
  useRepositoryIndex,
  useTicketPages,
} from "../api/queries";
import type { ProjectResponse, TicketSummaryResponse } from "../api/types";
import { useUpdates } from "../api/updates";
import { attentionLabel, countByGroup, OPEN_STATES } from "../board";
import { useNow } from "../clock";
import { Cost } from "../components/cost";
import { LOGO_VIEW_BOX, LogoArt } from "../components/logo";
import { RepoPicker } from "../components/RepoPicker";
import { IssueNumber, runPath, ticketPath } from "../components/refs";
import { RepositoryName } from "../components/repository";
import { Empty, Failure, Loading } from "../components/states";
import { Tile } from "../components/tile";
import { summarize } from "../events";
import { href, joinList, splitList, useFilters } from "../filters";
import { type Flow as FlowModel, type Lane, liveFlow } from "../flow";
import { between, duration, repositoryName } from "../format";
import { useProject } from "../project";
import { WorkspaceLink } from "../workspace";

const QUEUE_SHOWN = 8;
const LIST_SHOWN = 4;
const LATEST = 6;

const CI_LABELS = { none: "", pending: "CI running", green: "CI green", red: "CI red" } as const;

const QUEUE_LABELS: Partial<Record<TicketSummaryResponse["state"], string>> = {
  "spec-check": "spec check",
};

/** The issue number of a ticket the page holds, to name the ticket a blocked one waits on. */
type IssueOf = (ticketId: string) => number | undefined;

interface ShownState {
  label: string;
  tone?: "green" | "red" | "pending" | "ok" | "person";
}

function Oven({ lit }: { lit: boolean }) {
  return (
    <svg className={`oven ${lit ? "lit" : "off"}`} viewBox={LOGO_VIEW_BOX} aria-hidden="true">
      <LogoArt />
    </svg>
  );
}

/** A step of the main line, its meaning read out. */
function Arrow({ area, label, children }: { area: string; label: string; children?: string }) {
  return (
    <div className={`arrow ${area}`} role="img" aria-label={label}>
      {children && <span className="arrow-label">{children}</span>}
    </div>
  );
}

function Stage({
  area,
  number,
  title,
  count,
  children,
}: {
  area: string;
  number?: number;
  title: string;
  count?: ReactNode;
  children: ReactNode;
}) {
  const id = `stage-${area}`;
  return (
    <section className={`stage ${area}`} aria-labelledby={id}>
      <h2 className="stage-head">
        {number !== undefined && (
          <span className="stage-number" aria-hidden="true">
            {number}
          </span>
        )}
        <span id={id}>{title}</span>
        {count !== undefined && <span className="stage-count"> {count}</span>}
      </h2>
      <div className="stage-body">{children}</div>
    </section>
  );
}

function FlowTicket({
  ticket,
  to,
  tone,
  children,
}: {
  ticket: TicketSummaryResponse;
  to?: string | undefined;
  tone?: "lit" | "blocked" | "person" | undefined;
  children?: ReactNode;
}) {
  return (
    <li>
      <WorkspaceLink
        to={to ?? ticketPath(ticket.id)}
        className={`flow-ticket ${tone ?? ""}`}
        title={ticket.title ?? undefined}
      >
        <span className="flow-ticket-title">
          <b>#{ticket.issue}</b> <span className="clamp">{ticket.title ?? ""}</span>
        </span>{" "}
        {children}
      </WorkspaceLink>
    </li>
  );
}

function StateChip({ state }: { state: ShownState }) {
  return <span className={`flow-state ${state.tone ?? ""}`}>{state.label}</span>;
}

function BlockedBy({ ticketIds, issueOf }: { ticketIds: string[]; issueOf: IssueOf }) {
  return (
    <>
      blocked by{" "}
      {ticketIds.map((id, index) => {
        const issue = issueOf(id);
        return (
          <span key={id}>
            {index > 0 && ", "}
            {issue === undefined ? <IssueNumber ticketId={id} /> : `#${issue}`}
          </span>
        );
      })}
    </>
  );
}

/** What a stage holds beyond the tickets it shows, and what it shows when it holds none. */
function Rest({ left, board, empty }: { left: number; board: string; empty: boolean }) {
  if (empty) return <span className="meta">None</span>;
  if (left <= 0) return null;
  return (
    <WorkspaceLink className="meta" to={board}>
      {left} more on the board
    </WorkspaceLink>
  );
}

function QueueStage({
  flow,
  issueOf,
  board,
}: {
  flow: FlowModel;
  issueOf: IssueOf;
  board: string;
}) {
  return (
    <Stage area="queue" number={1} title="Queue" count={flow.queue.length}>
      <ul className="flow-tickets">
        {flow.queue.slice(0, QUEUE_SHOWN).map((ticket) => {
          const blocked = ticket.state === "blocked";
          return (
            <FlowTicket key={ticket.id} ticket={ticket} tone={blocked ? "blocked" : undefined}>
              <span className="flow-state">
                {blocked && ticket.dependsOn.length > 0 ? (
                  <BlockedBy ticketIds={ticket.dependsOn} issueOf={issueOf} />
                ) : (
                  (QUEUE_LABELS[ticket.state] ?? ticket.state)
                )}
              </span>
            </FlowTicket>
          );
        })}
      </ul>
      <Rest left={flow.queue.length - QUEUE_SHOWN} board={board} empty={flow.queue.length === 0} />
      <span className="belt" aria-hidden="true" />
    </Stage>
  );
}

function Running({ ticket }: { ticket: TicketSummaryResponse }) {
  const now = useNow(30_000);
  const ci = ticket.pullRequest?.ci ?? "none";
  return (
    <FlowTicket
      ticket={ticket}
      tone="lit"
      to={ticket.activeRunId ? runPath(ticket.activeRunId) : undefined}
    >
      <span className="mono flow-run">
        try {ticket.attempts.used}/{ticket.attempts.limit} · <Cost cost={ticket.cost} />
        {ticket.since && ` · ${duration(between(ticket.since, now))}`}
        {ci !== "none" && <span className={`ci-status ${ci}`}> · {CI_LABELS[ci]}</span>}
      </span>
    </FlowTicket>
  );
}

function LaneSlots({ lane }: { lane: Lane }) {
  const headingId = `lane-${lane.repository.id.replace(/\W+/g, "-")}`;
  const used = lane.running.length;
  const ovens = [
    ...lane.running.map((ticket) => ({ key: ticket.id, lit: true })),
    ...Array.from({ length: lane.free }, (_, index) => ({ key: `free-${index}`, lit: false })),
  ];
  return (
    <section className="lane" aria-labelledby={headingId}>
      <h3 id={headingId} className="lane-head">
        <RepositoryName id={lane.repository.id} repository={lane.repository} />{" "}
        <span
          className="ovens"
          role="img"
          aria-label={`${used} of ${lane.repository.concurrency} slots in use`}
        >
          {ovens.map((oven) => (
            <Oven key={oven.key} lit={oven.lit} />
          ))}
        </span>
        <span className="num" aria-hidden="true">
          {used}/{lane.repository.concurrency}
        </span>
      </h3>
      {used > 0 && (
        <ul className="flow-tickets">
          {lane.running.map((ticket) => (
            <Running key={ticket.id} ticket={ticket} />
          ))}
        </ul>
      )}
    </section>
  );
}

function BuildStage({ flow }: { flow: FlowModel }) {
  const used = flow.lanes.reduce((sum, lane) => sum + lane.running.length, 0);
  const capacity = flow.lanes.reduce((sum, lane) => sum + lane.repository.concurrency, 0);
  return (
    <Stage area="build" number={2} title="Build" count={`${used} / ${capacity} slots`}>
      {flow.lanes.map((lane) => (
        <LaneSlots key={lane.repository.id} lane={lane} />
      ))}
    </Stage>
  );
}

function ListStage({
  area,
  number,
  title,
  tickets,
  board,
  state,
}: {
  area: string;
  number: number;
  title: string;
  tickets: TicketSummaryResponse[];
  board: string;
  state: (ticket: TicketSummaryResponse) => ShownState | undefined;
}) {
  return (
    <Stage area={area} number={number} title={title} count={tickets.length}>
      <ul className="flow-tickets">
        {tickets.slice(0, LIST_SHOWN).map((ticket) => {
          const shown = state(ticket);
          return (
            <FlowTicket key={ticket.id} ticket={ticket}>
              {shown && <StateChip state={shown} />}
            </FlowTicket>
          );
        })}
      </ul>
      <Rest left={tickets.length - LIST_SHOWN} board={board} empty={tickets.length === 0} />
      <span className="belt" aria-hidden="true" />
    </Stage>
  );
}

function ciState(ticket: TicketSummaryResponse): ShownState | undefined {
  if (ticket.state === "publishing") return { label: "opening the pull request" };
  const ci = ticket.pullRequest?.ci ?? "none";
  return ci === "none" ? undefined : { label: CI_LABELS[ci], tone: ci };
}

function MergedPerDay({ counts }: { counts: number[] }) {
  const highest = Math.max(1, ...counts);
  return (
    <span className="per-day" role="img" aria-label={`Merged per day: ${counts.join(", ")}`}>
      {counts.map((count, index) => (
        <span
          // biome-ignore lint/suspicious/noArrayIndexKey: a bar is the day at its position
          key={index}
          className={count === 0 ? "none" : ""}
          style={count === 0 ? undefined : { height: `${(count / highest) * 100}%` }}
        />
      ))}
    </span>
  );
}

function MergedStage({ flow, merged }: { flow: FlowModel; merged: string }) {
  const latest = [...flow.merging, ...flow.recentlyMerged];
  const shown = latest.slice(0, LIST_SHOWN - 1);
  const left = flow.merging.length + flow.merged - shown.length;
  return (
    <Stage area="merged" number={5} title="Merged">
      <p className="merged-count">
        <span className="num">{flow.merged}</span>
      </p>
      <div className="stack">
        <span className="meta">Per day</span>
        <MergedPerDay counts={flow.mergedPerDay} />
      </div>
      {shown.length > 0 && (
        <ul className="flow-tickets">
          {shown.map((ticket) => (
            <FlowTicket key={ticket.id} ticket={ticket}>
              <StateChip state={{ label: ticket.state, tone: "ok" }} />
            </FlowTicket>
          ))}
        </ul>
      )}
      {left > 0 && (
        <WorkspaceLink className="meta" to={merged}>
          {left} more
        </WorkspaceLink>
      )}
    </Stage>
  );
}

function PersonStage({
  flow,
  board,
  attention,
}: {
  flow: FlowModel;
  board: string;
  attention: string;
}) {
  return (
    <Stage area="person" title="A person decides" count={flow.person.length}>
      <ul className="flow-tickets person-tickets">
        {flow.person.slice(0, LIST_SHOWN).map((ticket) => (
          <FlowTicket key={ticket.id} ticket={ticket} tone="person" to={attention}>
            <StateChip state={{ label: attentionLabel(ticket) ?? ticket.state, tone: "person" }} />
          </FlowTicket>
        ))}
      </ul>
      <Rest left={flow.person.length - LIST_SHOWN} board={board} empty={flow.person.length === 0} />
    </Stage>
  );
}

/**
 * A dashed way back from a later stage. Stacked, it is a note under the stage it leaves; side
 * by side, three parts laid on the grid around the stages, its caption beside its line.
 */
function Loop({
  area,
  to,
  label,
  children,
}: {
  area: "loop-review" | "loop-person";
  to: string;
  label: string;
  children: string;
}) {
  return (
    <>
      <p className={`loop-note ${area}`}>
        <span className="loop-note-line" role="img" aria-label={label} />
        <span>
          Back to {to}: {children}
        </span>
      </p>
      <div className={`loop-part ${area} from`} aria-hidden="true">
        <span className="dash v" />
        <span className="dash h" />
      </div>
      <div className={`loop-part ${area} along`} role="img" aria-label={label}>
        <span className="dash h" />
        <span className="loop-caption">{children}</span>
      </div>
      <div className={`loop-part ${area} to`} aria-hidden="true">
        <span className="dash v" />
        <span className="dash h" />
      </div>
    </>
  );
}

function FlowChart({
  flow,
  issueOf,
  board,
  merged,
  attention,
}: {
  flow: FlowModel;
  issueOf: IssueOf;
  board: string;
  merged: string;
  attention: string;
}) {
  return (
    <div className="flow">
      <QueueStage flow={flow} issueOf={issueOf} board={board} />
      <Arrow area="a1" label="From Queue to a free slot" />
      <BuildStage flow={flow} />
      <Arrow area="a2" label="From the slots to CI, once a pull request is opened" />
      <ListStage area="ci" number={3} title="CI" tickets={flow.ci} board={board} state={ciState} />
      <Arrow area="a3" label="From CI to Review, when CI is green" />
      <ListStage
        area="review"
        number={4}
        title="Review"
        tickets={flow.review}
        board={board}
        state={ciState}
      />
      <Loop
        area="loop-review"
        to="Build"
        label="From Review back to the author's slot, when CI is red or changes are requested"
      >
        red CI or changes requested: same session
      </Loop>
      <Arrow area="a4" label="From Review to Auto-merge, on approve" />
      <div className="gate">
        <span className="gate-label">Auto-merge?</span>
        <span
          className="gate-mark"
          role="img"
          aria-label="Auto-merge decision: yes to Merged, no to A person decides"
        />
        <Arrow area="no" label="From Auto-merge to A person decides, if a gate fails">
          no
        </Arrow>
      </div>
      <PersonStage flow={flow} board={board} attention={attention} />
      <Loop
        area="loop-person"
        to="Queue"
        label="From A person decides back to Queue, when a person answers or sets ready"
      >
        a person answers, or sets ready again
      </Loop>
      <Arrow area="a5" label="From Auto-merge to Merged, if every gate passes">
        yes
      </Arrow>
      <MergedStage flow={flow} merged={merged} />
    </div>
  );
}

function NowTiles({ flow, tickets }: { flow: FlowModel; tickets: TicketSummaryResponse[] }) {
  const counts = countByGroup(tickets);
  const used = flow.lanes.reduce((sum, lane) => sum + lane.running.length, 0);
  const capacity = flow.lanes.reduce((sum, lane) => sum + lane.repository.concurrency, 0);
  return (
    <dl className="tiles inline" aria-label="Now">
      <Tile label="In flight" value={counts.build + counts.ci + counts.review + counts.person} />
      <Tile
        label="Slots busy"
        value={<span className="ember-text">{used}</span>}
        of={`/ ${capacity}`}
      />
      <Tile label="Needs a person" value={<span className="alert-text">{counts.person}</span>} />
      <Tile label="Merged" value={<span className="ok-text">{flow.merged}</span>} />
    </dl>
  );
}

function Latest({
  project,
  repositoryId,
}: {
  project: ProjectResponse;
  repositoryId: string | undefined;
}) {
  const now = useNow(30_000);
  const repository = useRepositoryIndex(project.name);
  const pages = useEventPages(
    {
      projectName: project.name,
      ...(repositoryId ? { repositoryId } : {}),
    },
    LATEST,
  );
  const events = pages.data?.pages[0]?.items ?? [];
  return (
    <section className="panel" aria-labelledby="flow-latest">
      <h2 id="flow-latest">
        Latest
        <WorkspaceLink className="meta" to={href("/history", { project: project.name })}>
          History
        </WorkspaceLink>
      </h2>
      {pages.error ? (
        <Failure error={pages.error} />
      ) : pages.isPending ? (
        <Loading />
      ) : events.length === 0 ? (
        <Empty>Nothing happened yet.</Empty>
      ) : (
        <ul className="latest">
          {events.map((event) => (
            <li key={event.id}>
              <span className="num meta">{duration(between(event.time, now))}</span>
              <span>
                {event.repositoryId && (
                  <span className="mono meta">
                    {repositoryName(repository(event.repositoryId), event.repositoryId)}
                    {event.ticketId && (
                      <>
                        {" "}
                        <IssueNumber ticketId={event.ticketId} />
                      </>
                    )}{" "}
                  </span>
                )}
                <span className={event.needsAttention ? "alert-text" : undefined}>
                  {summarize(event).label}
                </span>
              </span>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

function LiveFlow({
  project,
  repositoryId,
}: {
  project: ProjectResponse;
  repositoryId: string | undefined;
}) {
  const now = useNow(60_000);
  const scope = { projectName: project.name, ...(repositoryId ? { repositoryId } : {}) };
  const tickets = useAllTickets({ ...scope, state: OPEN_STATES });
  const latest = useTicketPages({ ...scope, state: "merged" }, MAX_PAGE);
  const repositories = useRepositories(project.name);
  const merged = latest.data?.pages[0];
  const queries = [tickets, latest, repositories];
  const failed = queries.find((query) => query.error)?.error;
  if (failed) return <Failure error={failed} />;
  if (tickets.data === undefined || merged === undefined || repositories.data === undefined) {
    return <Loading />;
  }

  const picked = splitList(repositoryId);
  const shown = repositories.data.filter(
    (repository) => picked.length === 0 || picked.includes(repository.id),
  );
  const flow = liveFlow({
    tickets: tickets.data,
    recentlyMerged: merged.items,
    merged: merged.total,
    repositories: shown,
    now,
  });
  const byId = new Map(tickets.data.map((ticket) => [ticket.id, ticket.issue]));
  const board = href("/", { project: project.name, repositoryId });
  const attention = href("/attention", { project: project.name, repositoryId });
  return (
    <>
      <NowTiles flow={flow} tickets={tickets.data} />
      <FlowChart
        flow={flow}
        issueOf={(id) => byId.get(id)}
        board={board}
        merged={href("/tickets", { project: project.name, repositoryId, state: "merged" })}
        attention={attention}
      />
      <Latest project={project} repositoryId={repositoryId} />
    </>
  );
}

function LiveMark() {
  const { connected } = useUpdates();
  return (
    <span className="live-mark">
      <span aria-hidden="true" className={`dot ${connected ? "live" : ""}`} />
      {connected ? "Live" : "Offline"}
    </span>
  );
}

/** The project's tickets, from the queue to their merge, as a production line. */
export function Flow() {
  const { get, set } = useFilters();
  const { project, error } = useProject();
  const repositoryId = get("repositoryId");

  if (error) return <Failure error={error} />;
  if (project === undefined) return <Loading />;
  return (
    <main className="page">
      <div className="page-head">
        <div className="page-title">
          <span className="meta">{project.name}</span>
          <h1>Live flow</h1>
        </div>
        <div className="page-actions">
          <LiveMark />
          <div className="picker-slot">
            <RepoPicker
              projectName={project.name}
              selected={splitList(repositoryId)}
              onChange={(ids) => set({ repositoryId: joinList(ids) })}
            />
          </div>
        </div>
      </div>
      <LiveFlow project={project} repositoryId={repositoryId} />
    </main>
  );
}
