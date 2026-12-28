import { useEventPages } from "../api/queries";
import type { EventResponse, EventsQuery } from "../api/types";
import { useNow } from "../clock";
import { Eyebrow } from "../components/Eyebrow";
import { RepoPicker } from "../components/RepoPicker";
import { RunLink } from "../components/refs";
import { Empty, Failure, Loading } from "../components/states";
import { TicketRef } from "../components/ticket-state";
import { categoryTypes, EVENT_CATEGORIES, type EventCategory, summarize } from "../events";
import { joinList, splitList, useFilters } from "../filters";
import { when } from "../format";
import { useProject } from "../project";
import { readsTranscripts } from "../roles";
import { useWorkspace } from "../workspace";

const ATTENTION = "attention";

function isCategory(value: string | undefined): value is EventCategory {
  return value !== undefined && Object.hasOwn(EVENT_CATEGORIES, value);
}

function KindFilter({
  selected,
  onSelect,
}: {
  selected: string | undefined;
  onSelect: (kind: string | undefined) => void;
}) {
  const { role } = useWorkspace();
  const kinds: { id: string | undefined; label: string }[] = [
    { id: undefined, label: "All" },
    { id: ATTENTION, label: "Needs a person" },
    ...Object.entries(EVENT_CATEGORIES)
      .filter(([id]) => id !== "messages" || readsTranscripts(role))
      .map(([id, { label }]) => ({ id, label })),
  ];
  return (
    <fieldset className="row choices">
      <legend className="visually-hidden">Event</legend>
      {kinds.map(({ id, label }) => (
        <button
          key={label}
          type="button"
          className="toggle"
          aria-pressed={selected === id}
          onClick={() => onSelect(id)}
        >
          {label}
        </button>
      ))}
    </fieldset>
  );
}

function Line({ event }: { event: EventResponse }) {
  const now = useNow(60_000);
  const summary = summarize(event);
  const quoted = summary.quoted?.filter(Boolean).join(" ");
  return (
    <tr>
      <th scope="row" className="mono meta">
        {when(event.time, now)}
      </th>
      <td>
        <div className="stack">
          <span className={event.needsAttention ? "alert-text" : undefined}>
            {summary.link ? <a href={summary.link.href}>{summary.label}</a> : summary.label}
          </span>
          {quoted && (
            <span className="meta text" title={quoted}>
              {quoted.length > 120 ? `${quoted.slice(0, 120)}…` : quoted}
            </span>
          )}
        </div>
      </td>
      <td>{event.ticketId && <TicketRef ticketId={event.ticketId} link />}</td>
      <td>{event.runId && <RunLink runId={event.runId} />}</td>
    </tr>
  );
}

export function History() {
  const { get, set } = useFilters();
  const { project, shownName, error } = useProject();
  const repositoryId = get("repositoryId");
  const kind = get("event");
  const query: EventsQuery = {
    ...(project ? { projectId: project.id } : {}),
    ...(repositoryId ? { repositoryId } : {}),
    ...(kind === ATTENTION ? { needsAttention: true } : {}),
    ...(isCategory(kind) ? { type: categoryTypes(kind) } : {}),
  };
  const pages = useEventPages(query);
  const events = pages.data?.pages.flatMap((page) => page.items) ?? [];

  if (error) return <Failure error={error} />;

  return (
    <main className="page">
      <div className="page-head">
        <div className="page-title">
          <Eyebrow project={shownName} />
          <h1>History</h1>
        </div>
        <div className="picker-slot">
          <RepoPicker
            projectId={project?.id}
            selected={splitList(repositoryId)}
            onChange={(ids) => set({ repositoryId: joinList(ids) })}
          />
        </div>
      </div>
      <KindFilter selected={kind} onSelect={(event) => set({ event })} />
      {pages.error ? (
        <Failure error={pages.error} />
      ) : pages.isPending ? (
        <Loading />
      ) : events.length === 0 ? (
        <Empty>No event matches.</Empty>
      ) : (
        <div className="scroll">
          <table className="table" aria-label="Events">
            <thead>
              <tr>
                <th scope="col" style={{ width: "14%" }}>
                  Time
                </th>
                <th scope="col">Event</th>
                <th scope="col" style={{ width: "18%" }}>
                  Ticket
                </th>
                <th scope="col" style={{ width: "14%" }}>
                  Run
                </th>
              </tr>
            </thead>
            <tbody>
              {events.map((event) => (
                <Line key={event.id} event={event} />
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
