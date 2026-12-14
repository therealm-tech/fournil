import { useEventPages, useMilestones } from "../api/queries";
import type { EventResponse, EventsQuery } from "../api/types";
import { useNow } from "../clock";
import { LoginNeeded } from "../components/LoginNeeded";
import { RepoPicker } from "../components/RepoPicker";
import { IssueNumber, RunLink, TicketLink } from "../components/refs";
import { Empty, Failure, Loading } from "../components/states";
import { categoryTypes, EVENT_CATEGORIES, type EventCategory, summarize } from "../events";
import { joinList, splitList, useFilters } from "../filters";
import { shortId, when } from "../format";
import { useProject } from "../project";

const ATTENTION = "attention";

function isCategory(value: string | undefined): value is EventCategory {
  return value !== undefined && value in EVENT_CATEGORIES;
}

function Line({
  event,
  pickTicket,
  pickRun,
}: {
  event: EventResponse;
  pickTicket: (id: string) => void;
  pickRun: (id: string) => void;
}) {
  const now = useNow(60_000);
  const summary = summarize(event);
  const quoted = summary.quoted?.filter(Boolean).join(" ");
  return (
    <tr>
      <th scope="row" className="mono meta">
        {when(event.time, now)}
      </th>
      <td className={`event-type ${event.needsAttention ? "attention" : ""}`}>{summary.name}</td>
      <td>
        {event.ticketId && (
          <span className="row">
            <TicketLink ticketId={event.ticketId} title />
            <button
              type="button"
              className="link-button meta"
              aria-label="Only this ticket"
              onClick={() => event.ticketId && pickTicket(event.ticketId)}
            >
              only
            </button>
          </span>
        )}
      </td>
      <td>
        {event.runId && (
          <span className="row">
            <RunLink runId={event.runId} />
            <button
              type="button"
              className="link-button meta"
              aria-label="Only this run"
              onClick={() => event.runId && pickRun(event.runId)}
            >
              only
            </button>
          </span>
        )}
      </td>
      <td>
        <div className="stack">
          <span>
            {summary.label}
            {summary.link && (
              <>
                {" "}
                <a href={summary.link.href}>{summary.link.label}</a>
              </>
            )}
          </span>
          {quoted && (
            <span className="meta text" title={quoted}>
              {quoted.length > 120 ? `${quoted.slice(0, 120)}…` : quoted}
            </span>
          )}
        </div>
      </td>
    </tr>
  );
}

export function History() {
  const { get, set } = useFilters();
  const { project, error } = useProject();
  const repositoryId = get("repositoryId");
  const milestoneTitle = get("milestone");
  const ticketId = get("ticketId");
  const runId = get("runId");
  const category = get("event");
  const milestones = useMilestones(project?.name);
  const query: EventsQuery = {
    ...(project ? { projectName: project.name } : {}),
    ...(repositoryId ? { repositoryId } : {}),
    ...(milestoneTitle ? { milestoneTitle } : {}),
    ...(ticketId ? { ticketId } : {}),
    ...(runId ? { runId } : {}),
    ...(category === ATTENTION ? { needsAttention: true } : {}),
    ...(isCategory(category) ? { type: categoryTypes(category) } : {}),
  };
  const pages = useEventPages(query);
  const events = pages.data?.pages.flatMap((page) => page.items) ?? [];

  if (error) return <Failure error={error} />;

  return (
    <main className="page">
      <LoginNeeded project={project} />
      <h1>History</h1>
      <div className="stack">
        <div className="filters">
          <div className="picker-slot">
            <RepoPicker
              projectName={project?.name}
              selected={splitList(repositoryId)}
              onChange={(ids) => set({ repositoryId: joinList(ids) })}
            />
          </div>
          <div className="field">
            <label htmlFor="history-milestone">Milestone</label>
            <select
              id="history-milestone"
              value={milestoneTitle ?? ""}
              onChange={(event) => set({ milestone: event.target.value })}
            >
              <option value="">All</option>
              {milestones.data?.items.map((milestone) => (
                <option key={milestone.title} value={milestone.title}>
                  {milestone.title}
                </option>
              ))}
            </select>
          </div>
          <div className="field">
            <label htmlFor="history-event">Event</label>
            <select
              id="history-event"
              value={category ?? ""}
              onChange={(event) => set({ event: event.target.value })}
            >
              <option value="">All</option>
              <option value={ATTENTION}>Needs a person</option>
              {Object.entries(EVENT_CATEGORIES).map(([key, value]) => (
                <option key={key} value={key}>
                  {value.label}
                </option>
              ))}
            </select>
          </div>
        </div>
        {(ticketId || runId) && (
          <div className="row">
            {ticketId && (
              <button
                type="button"
                className="filter-chip"
                aria-label="Remove filter Ticket"
                onClick={() => set({ ticketId: undefined })}
              >
                Ticket: <IssueNumber ticketId={ticketId} /> <span aria-hidden="true">×</span>
              </button>
            )}
            {runId && (
              <button
                type="button"
                className="filter-chip"
                aria-label="Remove filter Run"
                onClick={() => set({ runId: undefined })}
              >
                Run: {shortId(runId)} <span aria-hidden="true">×</span>
              </button>
            )}
          </div>
        )}
      </div>
      {pages.error ? (
        <Failure error={pages.error} />
      ) : pages.isPending ? (
        <Loading />
      ) : events.length === 0 ? (
        <Empty>No event matches.</Empty>
      ) : (
        <div className="scroll">
          <table className="table">
            <thead>
              <tr>
                <th scope="col" style={{ width: "11%" }}>
                  Time
                </th>
                <th scope="col" style={{ width: "17%" }}>
                  Event
                </th>
                <th scope="col" style={{ width: "26%" }}>
                  Ticket
                </th>
                <th scope="col" style={{ width: "12%" }}>
                  Run
                </th>
                <th scope="col">Detail</th>
              </tr>
            </thead>
            <tbody>
              {events.map((event) => (
                <Line
                  key={event.id}
                  event={event}
                  pickTicket={(id) => set({ ticketId: id, runId: undefined })}
                  pickRun={(id) => set({ runId: id, ticketId: undefined })}
                />
              ))}
            </tbody>
          </table>
        </div>
      )}
      {pages.hasNextPage && (
        <button
          type="button"
          className="button more"
          disabled={pages.isFetchingNextPage}
          onClick={() => pages.fetchNextPage()}
        >
          Load older
        </button>
      )}
    </main>
  );
}
