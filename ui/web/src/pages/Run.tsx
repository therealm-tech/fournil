import { useEffect } from "react";
import { useParams } from "react-router";
import {
  useMessageCount,
  useRepository,
  useRun,
  useRuns,
  useTicket,
  useTranscript,
} from "../api/queries";
import type { RunResponse, TranscriptEntryResponse } from "../api/types";
import { useLiveTranscript, useUpdates } from "../api/updates";
import { useNow } from "../clock";
import { BackLink } from "../components/BackLink";
import { RoleChip } from "../components/chips";
import { BudgetBar, Cost } from "../components/cost";
import { ticketPath } from "../components/refs";
import { RepositoryName } from "../components/repository";
import { Empty, Failure, Loaded, Loading } from "../components/states";
import { href } from "../filters";
import { between, duration, outOf, shortId, when } from "../format";
import { readsTranscripts } from "../roles";
import { useWorkspace, WorkspaceLink } from "../workspace";

const KIND_TAGS = {
  input: "input",
  agent: "agent",
  tool_call: "tool",
  tool_result: "result",
} as const;

function Entry({ entry }: { entry: TranscriptEntryResponse }) {
  const tag = entry.kind === "tool_call" && entry.tool ? entry.tool : KIND_TAGS[entry.kind];
  const tool = entry.kind === "tool_call" || entry.kind === "tool_result";
  return (
    <li>
      <span className="tag">{tag}</span>
      <div className="stack">
        <p className={`text ${tool ? "mono meta" : ""}`}>{entry.text}</p>
        {entry.detail && (
          <details className="detail">
            <summary>{entry.kind === "tool_call" ? "Input" : "Output"}</summary>
            <pre className="code">{entry.detail}</pre>
          </details>
        )}
      </div>
    </li>
  );
}

/** The transcript as fetched, then the entries a running session adds as they come. */
function Transcript({ run }: { run: RunResponse }) {
  const running = run.end === undefined || run.end === null;
  const fetched = useTranscript(run.id);
  const live = useLiveTranscript(run.id, running);
  const { connected } = useUpdates();
  const { refetch } = fetched;

  useEffect(() => {
    if (!running) refetch();
  }, [running, refetch]);

  const entries = new Map<number, TranscriptEntryResponse>();
  for (const entry of [...(fetched.data ?? []), ...live]) entries.set(entry.index, entry);
  const ordered = [...entries.values()].sort((a, b) => a.index - b.index);

  return (
    <section className="main section" aria-label="Transcript">
      <div className="row">
        <h2>Transcript</h2>
        {running && connected && (
          <span className="live-label">
            <span aria-hidden="true" className="dot live" />
            Live
          </span>
        )}
      </div>
      {fetched.error ? (
        <Failure error={fetched.error} />
      ) : fetched.isPending ? (
        <Loading />
      ) : ordered.length === 0 ? (
        <Empty>Nothing recorded yet.</Empty>
      ) : (
        <ol className="transcript">
          {ordered.map((entry) => (
            <Entry key={entry.index} entry={entry} />
          ))}
        </ol>
      )}
    </section>
  );
}

function Aside({ run }: { run: RunResponse }) {
  const now = useNow(30_000);
  const { role } = useWorkspace();
  const { data: ticket } = useTicket(run.ticketId ?? undefined);
  const messages = readsTranscripts(role);
  const sent = useMessageCount({ runId: run.id, direction: "sent" }, messages);
  const received = useMessageCount({ runId: run.id, direction: "received" }, messages);
  const { data: repository } = useRepository(run.repositoryId);
  const ended = run.endedAt ?? undefined;

  return (
    <aside>
      <section className="box" aria-label="Estimated cost">
        <h2>Estimated cost</h2>
        <dl className="kv">
          <dt>This run</dt>
          <dd>
            <Cost cost={run.cost} />
          </dd>
          {ticket && (
            <>
              <dt>Ticket</dt>
              <dd>
                <Cost cost={ticket.cost} />
                {outOf(ticket.budget)}
              </dd>
            </>
          )}
        </dl>
        {ticket && <BudgetBar cost={ticket.cost} limit={ticket.budget} />}
      </section>
      {messages ? (
        <section className="box" aria-label="Messages">
          <h2>Messages</h2>
          <dl className="kv">
            <dt>Sent</dt>
            <dd className="num">{sent.data ?? "–"}</dd>
            <dt>Read</dt>
            <dd className="num">{received.data ?? "–"}</dd>
          </dl>
          <WorkspaceLink to={href("/messages", { runId: run.id })}>All messages</WorkspaceLink>
        </section>
      ) : null}
      <section className="box" aria-label="Details">
        <h2>Details</h2>
        <dl className="kv">
          <dt>Started</dt>
          <dd className="num">{when(run.startedAt, now)}</dd>
          <dt>{ended ? "Duration" : "Elapsed"}</dt>
          <dd className="num">{duration(between(run.startedAt, ended ?? now))}</dd>
          {run.end && (
            <>
              <dt>Ended</dt>
              <dd className="mono">{run.outcome ?? run.end.replace(/_/g, " ")}</dd>
            </>
          )}
          <dt>Repository</dt>
          <dd>
            <RepositoryName id={run.repositoryId} repository={repository} full link />
          </dd>
          <dt>Model</dt>
          <dd className="mono">{run.model}</dd>
          <dt>Base commit</dt>
          <dd className="mono meta">{run.baseCommit.slice(0, 7)}</dd>
          {run.session && (
            <>
              <dt>Session</dt>
              <dd className="mono meta">{run.session}</dd>
            </>
          )}
        </dl>
      </section>
    </aside>
  );
}

/** "Attempt 2 of 4": the run's place among its ticket's runs of the same role. */
function Attempt({ run }: { run: RunResponse }) {
  const { data: ticket } = useTicket(run.ticketId ?? undefined);
  const runs = useRuns(
    { ticketId: run.ticketId ?? "" },
    undefined,
    run.ticketId !== null && run.ticketId !== undefined,
  );
  if (run.role !== "author" || !ticket || !runs.data) return null;
  const attempt = runs.data.items.filter(
    (other) => other.role === "author" && other.startedAt <= run.startedAt,
  ).length;
  return (
    <span>
      Attempt {attempt}
      {outOf(ticket.attempts.limit)}
    </span>
  );
}

function Head({ run }: { run: RunResponse }) {
  const { data: ticket } = useTicket(run.ticketId ?? undefined);
  return (
    <div className="stack">
      {run.ticketId ? (
        <WorkspaceLink to={ticketPath(run.ticketId)}>
          {ticket ? `#${ticket.issue} ${ticket.title ?? ""}` : "Ticket"}
        </WorkspaceLink>
      ) : (
        <span className="meta-l">Release {run.releaseVersion ?? ""}</span>
      )}
      <h1>
        Run{" "}
        <span className="mono" title={run.id}>
          {shortId(run.id)}
        </span>
      </h1>
      <div className="row-l">
        <RoleChip role={run.role} />
        <Attempt run={run} />
        {run.resumed && <span className="meta-l">Resumed an earlier session</span>}
      </div>
    </div>
  );
}

export function Run() {
  const { runId } = useParams();
  const { role } = useWorkspace();
  const run = useRun(runId);
  const { data: repository } = useRepository(run.data?.repositoryId);
  return (
    <main className="page">
      <BackLink parent={href("/runs", { project: repository?.projectName })} parentLabel="Runs" />
      <Loaded query={run}>
        {(current) => (
          <>
            <Head run={current} />
            <div className="split">
              {readsTranscripts(role) ? (
                <Transcript run={current} />
              ) : (
                <section className="main section" aria-label="Transcript">
                  <Empty>The transcript is reserved for members.</Empty>
                </section>
              )}
              <Aside run={current} />
            </div>
          </>
        )}
      </Loaded>
    </main>
  );
}
