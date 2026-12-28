import { useParams } from "react-router";
import { useEventPages, useRepository, useRuns, useTicket } from "../api/queries";
import type { CostResponse, EventResponse, RunSummaryResponse, TicketResponse } from "../api/types";
import { isStuck, stateDetail } from "../board";
import { useNow } from "../clock";
import { BackLink } from "../components/BackLink";
import { BudgetBar, Partial } from "../components/cost";
import { RunLink } from "../components/refs";
import { Empty, Failure, Loaded, Loading } from "../components/states";
import { StatePill, StuckFor, TicketRef } from "../components/ticket-state";
import { summarize } from "../events";
import { href } from "../filters";
import { limit, outOf, plural, ROLE_LABELS, repositoryName, tokens, usd, when } from "../format";

const TONES: Record<string, string> = {
  "run.started": "build",
  "verdict.posted": "review",
  "branch.pushed": "ci",
  "pull_request.opened": "ci",
  "auto_merge.enabled": "ci",
  "auto_merge.disabled": "ci",
  "ci.restarted": "ci",
};

function HistoryLine({ event }: { event: EventResponse }) {
  const now = useNow(60_000);
  const summary = summarize(event);
  return (
    <li>
      <span className="mono meta">{when(event.time, now)}</span>
      <span
        aria-hidden="true"
        className="timeline-dot"
        data-group={event.needsAttention ? "person" : TONES[summary.name]}
      />
      <div className="stack">
        <span>
          {summary.link ? <a href={summary.link.href}>{summary.label}</a> : summary.label}{" "}
          {event.runId && <RunLink runId={event.runId} />}
        </span>
        {summary.quoted?.filter(Boolean).map((quote) => (
          <p key={quote} className="msg-body msg">
            {quote}
          </p>
        ))}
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
          <TicketRef ticketId={id} link />
        </li>
      ))}
    </ul>
  );
}

function spent(cost: CostResponse): string {
  return typeof cost.usd === "number" ? usd(cost.usd) : tokens(cost.tokens);
}

function RunFact({ run }: { run: RunSummaryResponse }) {
  const role = ROLE_LABELS[run.role];
  return (
    <li className="spread">
      <span>
        <RunLink runId={run.id} /> {role.charAt(0).toUpperCase() + role.slice(1)}
      </span>
      <span className="meta-l">
        {run.end ? (
          run.end !== "finished" && `${run.end.replace(/_/g, " ")} · `
        ) : (
          <span className="ember-text">live</span>
        )}
        {run.end && spent(run.cost)}
      </span>
    </li>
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
            <span className="meta-l">None</span>
          ) : (
            <ul className="plain-list">
              {page.items.map((run) => (
                <RunFact key={run.id} run={run} />
              ))}
            </ul>
          )
        }
      </Loaded>
    </section>
  );
}

function SpentBox({ ticket }: { ticket: TicketResponse }) {
  const { cost, budgetUsd } = ticket;
  const priced = cost.usd !== null && cost.usd !== undefined;
  return (
    <section className="box" aria-label="Spent">
      <h2>Spent</h2>
      <div className="stack">
        <span>
          <span className="tile-value">{priced ? usd(cost.usd ?? 0) : tokens(cost.tokens)}</span>{" "}
          <span className="meta">{priced ? tokens(cost.tokens) : "no price"}</span>
          {!cost.complete && <Partial />}
        </span>
        {priced && cost.unpricedRuns > 0 && (
          <span className="meta">+ {plural(cost.unpricedRuns, "run")} without a price</span>
        )}
        <BudgetBar cost={cost} limitUsd={budgetUsd} />
      </div>
      <dl className="kv">
        <dt>Budget</dt>
        <dd>{budgetUsd === null || budgetUsd === undefined ? "Unlimited" : limit(budgetUsd)}</dd>
        <dt>Attempts</dt>
        <dd className="num">
          {ticket.attempts.used}
          {outOf(ticket.attempts.limit)}
        </dd>
        <dt>Profile</dt>
        <dd>{ticket.profileName ?? "defaults"}</dd>
      </dl>
    </section>
  );
}

function Details({ ticket }: { ticket: TicketResponse }) {
  const now = useNow(60_000);
  return (
    <section className="box" aria-label="Details">
      <h2>Details</h2>
      <dl className="kv">
        {ticket.readyAt && (
          <>
            <dt>Ready</dt>
            <dd>
              {when(ticket.readyAt, now)}
              {ticket.readyBy ? ` by @${ticket.readyBy}` : ""}
            </dd>
          </>
        )}
        <dt>Depends on</dt>
        <dd>
          <TicketList ticketIds={ticket.dependsOn} />
        </dd>
        <dt>Blocks</dt>
        <dd>
          <TicketList ticketIds={ticket.blocks} />
        </dd>
        {ticket.branch && (
          <>
            <dt>Branch</dt>
            <dd className="mono meta">{ticket.branch}</dd>
          </>
        )}
      </dl>
    </section>
  );
}

function Head({ ticket }: { ticket: TicketResponse }) {
  const detail = stateDetail(ticket);
  return (
    <div className="stack">
      <h1>{ticket.title ?? `Issue #${ticket.issue}`}</h1>
      <div className="row-l">
        <span className="row">
          <StatePill ticket={ticket} />
          {isStuck(ticket) ? (
            <span className="meta">
              <StuckFor ticket={ticket} />
            </span>
          ) : (
            detail && <span className="meta">{detail}</span>
          )}
        </span>
        <span className="mono" title={ticket.repositoryId}>
          {repositoryName(undefined, ticket.repositoryId)}
        </span>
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
      <BackLink parent={href("/", { project: repository?.projectIds[0] })} parentLabel="Board" />
      <Loaded query={ticket}>
        {(current) => (
          <>
            <Head ticket={current} />
            <div className="split">
              <History ticketId={current.id} />
              <aside aria-label="About this ticket">
                <SpentBox ticket={current} />
                <Details ticket={current} />
                <Runs ticketId={current.id} />
              </aside>
            </div>
          </>
        )}
      </Loaded>
    </main>
  );
}
