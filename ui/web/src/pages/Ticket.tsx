import { useParams } from "react-router";
import { useEventPages, useRepository, useRuns, useTicket } from "../api/queries";
import type { EventResponse, TicketResponse } from "../api/types";
import { useNow } from "../clock";
import { BackLink } from "../components/BackLink";
import { StateChip, StateNameChip } from "../components/chips";
import { Cost } from "../components/cost";
import { Message } from "../components/Message";
import { RunLink, TicketLink } from "../components/refs";
import { RepositoryName } from "../components/repository";
import { Empty, Failure, Loaded, Loading } from "../components/states";
import { summarize } from "../events";
import { href } from "../filters";
import { ROLE_LABELS, usd, when } from "../format";

function HistoryLine({ event }: { event: EventResponse }) {
  const now = useNow(60_000);
  const summary = summarize(event);
  const own = summary.name === "message.posted";
  return (
    <li>
      <span className="mono meta">{when(event.time, now)}</span>
      <div className="stack">
        <div className="row">
          {summary.state && <StateNameChip state={summary.state} />}
          <span>{summary.label}</span>
          {event.runId && <RunLink runId={event.runId} />}
          {summary.link && <a href={summary.link.href}>{summary.link.label}</a>}
        </div>
        {summary.quoted?.filter(Boolean).map((quote) =>
          own ? (
            <Message
              key={quote}
              out
              head={`Sent to the project · ${when(event.time, now)}`}
              text={quote}
            />
          ) : (
            <p key={quote} className="msg-body msg">
              {quote}
            </p>
          ),
        )}
      </div>
    </li>
  );
}

function History({ ticketId }: { ticketId: string }) {
  const pages = useEventPages({ ticketId });
  const events = pages.data?.pages.flatMap((page) => page.items) ?? [];
  return (
    <section className="main box" aria-label="History">
      <h2>History</h2>
      {pages.error ? (
        <Failure error={pages.error} />
      ) : pages.isPending ? (
        <Loading />
      ) : events.length === 0 ? (
        <Empty>No event yet.</Empty>
      ) : (
        <ol className="timeline">
          {events.map((event) => (
            <HistoryLine key={event.id} event={event} />
          ))}
        </ol>
      )}
      {pages.hasNextPage && (
        <button type="button" className="button more" onClick={() => pages.fetchNextPage()}>
          Load older
        </button>
      )}
    </section>
  );
}

function TicketList({ ticketIds }: { ticketIds: string[] }) {
  if (ticketIds.length === 0) return <>None</>;
  return (
    <ul className="plain-list">
      {ticketIds.map((id) => (
        <li key={id}>
          <TicketLink ticketId={id} title />
        </li>
      ))}
    </ul>
  );
}

function Runs({ ticketId }: { ticketId: string }) {
  const runs = useRuns({ ticketId });
  return (
    <section className="box" aria-label="Runs">
      <h2>Runs</h2>
      <Loaded query={runs}>
        {(page) =>
          page.items.length === 0 ? (
            <span className="meta-l">None yet.</span>
          ) : (
            <ul className="plain-list">
              {page.items.map((run) => (
                <li key={run.id} className="spread">
                  <span>
                    <RunLink runId={run.id} /> {ROLE_LABELS[run.role]}
                  </span>
                  <span className="meta-l">
                    {run.end ? (run.outcome ?? run.end.replace(/_/g, " ")) : "running"} ·{" "}
                    <Cost cost={run.cost} />
                  </span>
                </li>
              ))}
            </ul>
          )
        }
      </Loaded>
    </section>
  );
}

function Aside({ ticket }: { ticket: TicketResponse }) {
  return (
    <aside>
      <section className="box" aria-label="Budget">
        <h2>Budget</h2>
        <div className="stack">
          <span className="stat-value num">
            <Cost cost={ticket.cost} /> <span className="meta-l">of {usd(ticket.budgetUsd)}</span>
          </span>
          {ticket.budgetUsd > 0 && (
            <div className="bar run" aria-hidden="true">
              <div
                style={{
                  width: `${Math.min(100, Math.round((ticket.cost.usd / ticket.budgetUsd) * 100))}%`,
                }}
              />
            </div>
          )}
          <span className="meta">Estimated cost</span>
        </div>
        <dl className="kv">
          <dt>Attempts</dt>
          <dd className="num">
            {ticket.attempts.used} of {ticket.attempts.limit}
          </dd>
        </dl>
      </section>
      <section className="box" aria-label="Details">
        <h2>Details</h2>
        <dl className="kv">
          <dt>Milestone</dt>
          <dd>{ticket.milestoneTitle ?? "None"}</dd>
          <dt>Blocks</dt>
          <dd>
            <TicketList ticketIds={ticket.blocks} />
          </dd>
          <dt>Depends on</dt>
          <dd>
            <TicketList ticketIds={ticket.dependsOn} />
          </dd>
          {ticket.baseCommit && (
            <>
              <dt>Base commit</dt>
              <dd className="mono meta">{ticket.baseCommit.slice(0, 7)}</dd>
            </>
          )}
          {ticket.branch && (
            <>
              <dt>Branch</dt>
              <dd className="mono meta">{ticket.branch}</dd>
            </>
          )}
          {ticket.readyBy && (
            <>
              <dt>Set ready by</dt>
              <dd>@{ticket.readyBy}</dd>
            </>
          )}
        </dl>
      </section>
      <Runs ticketId={ticket.id} />
    </aside>
  );
}

function Head({ ticket }: { ticket: TicketResponse }) {
  const { data: repository } = useRepository(ticket.repositoryId);
  return (
    <div className="stack">
      <h1>
        <span className="mono meta-l">#{ticket.issue}</span> {ticket.title ?? ""}
      </h1>
      <div className="row-l">
        <StateChip state={ticket.state} />
        {repository && <RepositoryName id={ticket.repositoryId} repository={repository} full />}
        <a href={ticket.url}>Issue #{ticket.issue}</a>
        {ticket.pullRequest && (
          <a href={ticket.pullRequest.url}>Pull request #{ticket.pullRequest.number}</a>
        )}
      </div>
    </div>
  );
}

export function Ticket() {
  const { ticketId } = useParams();
  const ticket = useTicket(ticketId);
  const { data: repository } = useRepository(ticket.data?.repositoryId);
  return (
    <main className="page">
      <BackLink
        parent={href("/", {
          project: repository?.projectName,
          milestone: ticket.data?.milestoneTitle ?? undefined,
        })}
        parentLabel="Board"
      />
      <Loaded query={ticket}>
        {(current) => (
          <>
            <Head ticket={current} />
            <div className="split">
              <History ticketId={current.id} />
              <Aside ticket={current} />
            </div>
          </>
        )}
      </Loaded>
    </main>
  );
}
