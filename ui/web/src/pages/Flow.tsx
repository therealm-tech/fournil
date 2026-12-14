import type { ReactNode } from "react";
import { Link } from "react-router";
import { useAllTickets, useMilestone, useMilestones, useRepositories } from "../api/queries";
import type {
  MilestoneResponse,
  ProjectResponse,
  RepositoryResponse,
  TicketSummaryResponse,
} from "../api/types";
import { useNow } from "../clock";
import { Cost } from "../components/cost";
import { LoginNeeded } from "../components/LoginNeeded";
import { LogoArt } from "../components/logo";
import { NoOpenMilestone } from "../components/NoOpenMilestone";
import { RepoPicker } from "../components/RepoPicker";
import { IssueNumber, runPath, ticketPath } from "../components/refs";
import { RepositoryName } from "../components/repository";
import { Failure, Loading } from "../components/states";
import { href, joinList, splitList, useFilters } from "../filters";
import { type Flow as FlowModel, type Lane, liveFlow } from "../flow";
import { plural } from "../format";
import { useProject } from "../project";

const QUEUE_SHOWN = 8;
const LIST_SHOWN = 4;

const CI_LABELS = { none: "", pending: "running", green: "green", red: "red" } as const;

/** Names a ticket: its repository too, when the flow spans several. */
interface Naming {
  manyRepositories: boolean;
  repositoryOf: (ticket: TicketSummaryResponse) => RepositoryResponse | undefined;
  issueOf: (ticketId: string) => number | undefined;
}

function Oven({ lit }: { lit: boolean }) {
  return (
    <svg className={`oven ${lit ? "lit" : ""}`} viewBox="0 0 56 56" aria-hidden="true">
      <circle className="ring" cx="28" cy="28" r="26" fill="none" strokeWidth="2" />
      <g className="logo" transform={`translate(12 14) scale(${32 / 1400}) translate(-300 -420)`}>
        <LogoArt emberClassName="ember" />
      </g>
    </svg>
  );
}

/** A line of the main flow, its meaning read out. */
function Arrow({ label, area, children }: { label: string; area: string; children?: ReactNode }) {
  return (
    <div className={`arrow ${area}`}>
      <div className="arrow-line" role="img" aria-label={label} />
      {children && <span className="arrow-label">{children}</span>}
    </div>
  );
}

/** The part of a loop inside a stage's cell, joining the loop's row to the stage's box. */
function Leg({ direction, head = false }: { direction: "up" | "down"; head?: boolean }) {
  return <div className={`leg march-${direction} ${head ? "head" : ""}`} aria-hidden="true" />;
}

function Loop({
  area,
  label,
  to,
  children,
}: {
  area: "loop-review" | "loop-person";
  label: string;
  to: string;
  children: string;
}) {
  return (
    <div className={`loop ${area}`}>
      <div className="loop-start" aria-hidden="true" />
      <div className="loop-mid" aria-hidden="true" />
      <div className="loop-end" role="img" aria-label={label} />
      <p className="loop-caption">
        <span className="loop-to">Back to {to}: </span>
        {children}
      </p>
    </div>
  );
}

function TicketItem({
  ticket,
  naming,
  children,
}: {
  ticket: TicketSummaryResponse;
  naming: Naming;
  children: ReactNode;
}) {
  return (
    <li>
      <Link
        to={ticketPath(ticket.id)}
        className={`flow-ticket ${ticket.state === "blocked" ? "blocked" : ""}`}
        title={ticket.title ?? undefined}
      >
        <b>#{ticket.issue}</b> {children}
        {naming.manyRepositories && (
          <span className="meta">
            <RepositoryName id={ticket.repositoryId} repository={naming.repositoryOf(ticket)} />
          </span>
        )}
      </Link>
    </li>
  );
}

function BlockedBy({ ticketIds, naming }: { ticketIds: string[]; naming: Naming }) {
  return (
    <>
      blocked by{" "}
      {ticketIds.map((id, index) => {
        const issue = naming.issueOf(id);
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

function stateOf(ticket: TicketSummaryResponse, naming: Naming): ReactNode {
  if (ticket.state === "blocked" && ticket.dependsOn.length > 0) {
    return <BlockedBy ticketIds={ticket.dependsOn} naming={naming} />;
  }
  if (ticket.state === "ci" && ticket.pullRequest) return CI_LABELS[ticket.pullRequest.ci];
  return ticket.state;
}

function TicketList({
  tickets,
  shown,
  naming,
  more,
  describe,
}: {
  tickets: TicketSummaryResponse[];
  shown: number;
  naming: Naming;
  more: string;
  describe: (ticket: TicketSummaryResponse) => ReactNode;
}) {
  const left = tickets.length - shown;
  return (
    <>
      <ul className="flow-tickets">
        {tickets.slice(0, shown).map((ticket) => (
          <TicketItem key={ticket.id} ticket={ticket} naming={naming}>
            {describe(ticket)}
          </TicketItem>
        ))}
      </ul>
      {left > 0 && (
        <Link className="meta" to={more}>
          {left} more on the board
        </Link>
      )}
    </>
  );
}

function Slot({ ticket }: { ticket: TicketSummaryResponse }) {
  const to = ticket.activeRunId ? runPath(ticket.activeRunId) : ticketPath(ticket.id);
  return (
    <li>
      <Link to={to} className="slot">
        <Oven lit />
        <span className="stack">
          <span className="slot-title">
            #{ticket.issue} {ticket.title ?? ""}
          </span>
          <span className="mono meta">
            attempt {ticket.attempts.used}/{ticket.attempts.limit} · <Cost cost={ticket.cost} />
          </span>
        </span>
      </Link>
    </li>
  );
}

function FreeSlot() {
  return (
    <li className="slot free">
      <Oven lit={false} />
      <b>Free slot</b>
    </li>
  );
}

function LaneSlots({ lane }: { lane: Lane }) {
  const headingId = `lane-${lane.repository.id.replace(/\W+/g, "-")}`;
  return (
    <section className="lane" aria-labelledby={headingId}>
      <h3 id={headingId}>
        <RepositoryName id={lane.repository.id} repository={lane.repository} />{" "}
        <span className="meta">
          {lane.running.length} of {lane.repository.concurrency} in use
        </span>
      </h3>
      <ul className="slots">
        {lane.running.map((ticket) => (
          <Slot key={ticket.id} ticket={ticket} />
        ))}
        {Array.from({ length: lane.free }, (_, index) => (
          // biome-ignore lint/suspicious/noArrayIndexKey: free slots are alike, only their count matters
          <FreeSlot key={index} />
        ))}
      </ul>
    </section>
  );
}

function MergedPerDay({ counts }: { counts: number[] }) {
  const highest = Math.max(1, ...counts);
  const width = 20;
  const gap = 6;
  return (
    <svg
      className="per-day"
      role="img"
      aria-label={`Merged per day this milestone: ${counts.join(", ")}`}
      width={counts.length * (width + gap) - gap}
      height="48"
    >
      {counts.map((count, index) => {
        const height = count === 0 ? 2 : (count / highest) * 48;
        return (
          <rect
            // biome-ignore lint/suspicious/noArrayIndexKey: a bar is the day at its position
            key={index}
            className={count === 0 ? "none" : ""}
            x={index * (width + gap)}
            y={48 - height}
            width={width}
            height={height}
          />
        );
      })}
    </svg>
  );
}

function FlowChart({
  flow,
  milestone,
  naming,
  board,
}: {
  flow: FlowModel;
  milestone: MilestoneResponse;
  naming: Naming;
  board: string;
}) {
  return (
    <div className="flow">
      <h2 className="stage-label queue-label">
        <span aria-hidden="true">1</span> Queue
      </h2>
      <div className="cell queue">
        <div />
        <div className="flow-box">
          <p className="meta">{plural(flow.queue.length, "ticket")}</p>
          <TicketList
            tickets={flow.queue}
            shown={QUEUE_SHOWN}
            naming={naming}
            more={board}
            describe={(ticket) => stateOf(ticket, naming)}
          />
        </div>
        <Leg direction="up" head />
      </div>
      <Arrow area="a1" label="From Queue to a free slot" />

      <h2 className="stage-label build-label">
        <span aria-hidden="true">2</span> Build
      </h2>
      <div className="cell build">
        <Leg direction="down" head />
        <div className="lanes">
          {flow.lanes.map((lane) => (
            <LaneSlots key={lane.repository.id} lane={lane} />
          ))}
        </div>
        <div />
      </div>
      <Arrow area="a2" label="From the slots to CI, once a pull request is opened" />

      <h2 className="stage-label check-label">
        <span aria-hidden="true">3</span> Check
      </h2>
      <div className="cell ci">
        <div />
        <section className="flow-box step" aria-labelledby="step-ci">
          <h3 id="step-ci">CI</h3>
          <TicketList
            tickets={flow.ci}
            shown={LIST_SHOWN}
            naming={naming}
            more={board}
            describe={(ticket) => stateOf(ticket, naming)}
          />
        </section>
        <div />
      </div>
      <Arrow area="a3" label="From CI to Review, when CI is green" />
      <div className="cell review">
        <Leg direction="up" />
        <section className="flow-box step" aria-labelledby="step-review">
          <h3 id="step-review">Review</h3>
          <TicketList
            tickets={flow.review}
            shown={LIST_SHOWN}
            naming={naming}
            more={board}
            describe={() => null}
          />
        </section>
        <div />
      </div>
      <Loop
        area="loop-review"
        to="Build"
        label="From Review back to the author's slot, when CI is red or changes are requested"
      >
        red CI or changes requested: same session
      </Loop>
      <Arrow area="a4" label="From Review to Auto-merge, on approve" />
      <div className="cell decision">
        <div />
        <div className="diamond">Auto-merge?</div>
        <div className="decision-no">
          <Arrow area="no" label="From Auto-merge to A person decides, if a gate fails">
            no
          </Arrow>
          <section className="flow-box person" aria-labelledby="step-person">
            <h3 id="step-person">A person decides</h3>
            <TicketList
              tickets={flow.person}
              shown={LIST_SHOWN}
              naming={naming}
              more={board}
              describe={(ticket) => ticket.state}
            />
          </section>
          <Leg direction="down" />
        </div>
      </div>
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

      <h2 className="stage-label ship-label">
        <span aria-hidden="true">4</span> Ship
      </h2>
      <div className="cell ship">
        <div />
        <section className="flow-box" aria-labelledby="step-merged">
          <h3 id="step-merged" className="meta">
            Merged
          </h3>
          <p className="merged">
            {flow.merged} <span className="meta-l">of {flow.total}</span>
          </p>
          <MergedPerDay counts={flow.mergedPerDay} />
          {flow.merging.length > 0 && (
            <TicketList
              tickets={flow.merging}
              shown={LIST_SHOWN}
              naming={naming}
              more={board}
              describe={() => "merging"}
            />
          )}
          <p className="meta-l">
            {milestone.title} ships at {flow.total}
          </p>
        </section>
        <div />
      </div>
    </div>
  );
}

function LiveFlow({
  project,
  milestone,
  repositoryId,
}: {
  project: ProjectResponse;
  milestone: MilestoneResponse;
  repositoryId: string | undefined;
}) {
  const now = useNow(60_000);
  const scope = { projectName: project.name, ...(repositoryId ? { repositoryId } : {}) };
  const tickets = useAllTickets({ ...scope, milestoneTitle: milestone.title });
  const running = useAllTickets({ ...scope, state: "running" });
  const repositories = useRepositories(project.name);
  const queries = [tickets, running, repositories];
  const failed = queries.find((query) => query.error)?.error;
  if (failed) return <Failure error={failed} />;
  if (tickets.data === undefined || running.data === undefined || repositories.data === undefined) {
    return <Loading />;
  }

  const picked = splitList(repositoryId);
  const shown = repositories.data.filter(
    (repository) => picked.length === 0 || picked.includes(repository.id),
  );
  const flow = liveFlow({
    milestone,
    tickets: tickets.data,
    running: running.data,
    repositories: shown,
    now,
  });
  const byId = new Map(
    [...tickets.data, ...running.data].map((ticket) => [ticket.id, ticket.issue]),
  );
  const naming: Naming = {
    manyRepositories: shown.length > 1,
    repositoryOf: (ticket) =>
      repositories.data.find((repository) => repository.id === ticket.repositoryId),
    issueOf: (id) => byId.get(id),
  };
  const board = href("/", { project: project.name, milestone: milestone.title, repositoryId });
  return <FlowChart flow={flow} milestone={milestone} naming={naming} board={board} />;
}

/** The milestone the URL names, or the project's first open one, as a production line. */
export function Flow() {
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
        <h1>Live flow</h1>
        <NoOpenMilestone project={project} />
      </main>
    );
  }

  return (
    <main className="page">
      <LoginNeeded project={project} />
      <div className="page-head">
        <div className="page-title">
          <h1>Live flow</h1>
          {title && <span className="meta-l">Milestone {title}</span>}
        </div>
        <div className="picker-slot">
          <RepoPicker
            projectName={project.name}
            selected={splitList(repositoryId)}
            onChange={(ids) => set({ repositoryId: joinList(ids) })}
          />
        </div>
      </div>
      {milestone.error ? (
        <Failure error={milestone.error} />
      ) : milestone.data === undefined ? (
        <Loading />
      ) : (
        <LiveFlow project={project} milestone={milestone.data} repositoryId={repositoryId} />
      )}
    </main>
  );
}
