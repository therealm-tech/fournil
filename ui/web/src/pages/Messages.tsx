import { type ReactNode, useState } from "react";
import { Link } from "react-router";
import { useMessagePages, useRepositoryIndex, useTicket } from "../api/queries";
import type { MessageDirection, MessageReadResponse, MessageResponse } from "../api/types";
import { useNow } from "../clock";
import { LoginNeeded } from "../components/LoginNeeded";
import { RepoPicker } from "../components/RepoPicker";
import { IssueNumber, runPath, ticketPath } from "../components/refs";
import { RepositoryName } from "../components/repository";
import { Empty, Failure, Loading } from "../components/states";
import { joinList, splitList, useFilters } from "../filters";
import { plural, ROLE_LABELS, repositoryText, shortId, when } from "../format";
import { useProject } from "../project";

const DIRECTIONS: { value: MessageDirection; label: string }[] = [
  { value: "all", label: "All" },
  { value: "sent", label: "Sent" },
  { value: "received", label: "Received" },
];

function isDirection(value: string | undefined): value is MessageDirection {
  return DIRECTIONS.some((direction) => direction.value === value);
}

interface Subject {
  repositoryIds: string[];
  ticketId: string | undefined;
  runId: string | undefined;
}

/** Whether a side of a message is the ticket, run or repository the filters name. */
function matches(
  side: { ticketId: string; runId: string; repositoryId: string },
  subject: Subject,
): boolean {
  return (
    (subject.repositoryIds.length === 0 || subject.repositoryIds.includes(side.repositoryId)) &&
    (!subject.ticketId || side.ticketId === subject.ticketId) &&
    (!subject.runId || side.runId === subject.runId)
  );
}

function TicketTitle({ ticketId }: { ticketId: string }) {
  const { data } = useTicket(ticketId);
  return <Link to={ticketPath(ticketId)}>{data?.title ?? "Ticket"}</Link>;
}

interface FilterChip {
  /** What the chip's remove button is called. */
  name: string;
  label: ReactNode;
  clear: Record<string, undefined>;
}

interface Pickers {
  pickTicket: (ticketId: string) => void;
  pickRun: (runId: string) => void;
}

function Read({
  read,
  highlighted,
  pick,
}: {
  read: MessageReadResponse;
  highlighted: boolean;
  pick: Pickers;
}) {
  const now = useNow(60_000);
  return (
    <li className={`row ${highlighted ? "highlight" : ""}`}>
      <button
        type="button"
        className="link-button mono"
        onClick={() => pick.pickTicket(read.ticketId)}
      >
        <IssueNumber ticketId={read.ticketId} />
      </button>
      <button
        type="button"
        className="link-button mono"
        onClick={() => pick.pickRun(read.runId)}
        title={read.runId}
      >
        {shortId(read.runId)}
      </button>
      <span className="meta">
        {when(read.readAt, now)} · {ROLE_LABELS[read.role]}
      </span>
    </li>
  );
}

function Row({
  message,
  subject,
  repository,
  pick,
}: {
  message: MessageResponse;
  subject: Subject;
  repository: ReturnType<typeof useRepositoryIndex>;
  pick: Pickers;
}) {
  const now = useNow(60_000);
  const filtered =
    subject.repositoryIds.length > 0 ||
    subject.ticketId !== undefined ||
    subject.runId !== undefined;
  const sent = filtered && matches(message, subject);
  const received = filtered && !sent && message.reads.some((read) => matches(read, subject));
  return (
    <tr>
      <th scope="row">
        <div className="stack">
          <span className="mono meta">{when(message.postedAt, now)}</span>
          {sent && <span className="direction sent">sent</span>}
          {received && <span className="direction">received</span>}
        </div>
      </th>
      <td>
        <div className="stack">
          <span>
            <button
              type="button"
              className="link-button mono"
              onClick={() => pick.pickTicket(message.ticketId)}
            >
              <IssueNumber ticketId={message.ticketId} />
            </button>{" "}
            <TicketTitle ticketId={message.ticketId} />
          </span>
          <span className="meta">
            <RepositoryName
              id={message.repositoryId}
              repository={repository(message.repositoryId)}
            />{" "}
            · {ROLE_LABELS[message.role]} ·{" "}
            <Link className="mono" to={runPath(message.runId)} title={message.runId}>
              {shortId(message.runId)}
            </Link>
          </span>
        </div>
      </td>
      <td>
        <p className="code">{message.text}</p>
      </td>
      <td>
        {message.reads.length === 0 ? (
          <span className="meta-l">Not delivered yet</span>
        ) : (
          <ul className="plain-list">
            {message.reads.map((read) => (
              <Read
                key={`${read.runId}-${read.readAt}`}
                read={read}
                highlighted={filtered && matches(read, subject)}
                pick={pick}
              />
            ))}
          </ul>
        )}
      </td>
    </tr>
  );
}

export function Messages() {
  const { get, set } = useFilters();
  const { project, error } = useProject();
  const repositoryId = get("repositoryId");
  const ticketId = get("ticketId");
  const runId = get("runId");
  const milestoneTitle = get("milestone");
  const q = get("q");
  const direction = isDirection(get("direction")) ? (get("direction") as MessageDirection) : "all";
  const [text, setText] = useState(q ?? "");
  const pages = useMessagePages({
    ...(project ? { projectName: project.name } : {}),
    ...(repositoryId ? { repositoryId } : {}),
    ...(ticketId ? { ticketId } : {}),
    ...(runId ? { runId } : {}),
    ...(milestoneTitle ? { milestoneTitle } : {}),
    ...(q ? { q } : {}),
    direction,
  });
  const repository = useRepositoryIndex(project?.name);
  const messages = pages.data?.pages.flatMap((page) => page.items) ?? [];
  const total = pages.data?.pages[0]?.total ?? 0;
  const subject: Subject = { repositoryIds: splitList(repositoryId), ticketId, runId };
  const pick: Pickers = {
    pickTicket: (id) => set({ ticketId: id, runId: undefined }),
    pickRun: (id) => set({ runId: id, ticketId: undefined }),
  };

  const chips: FilterChip[] = [];
  if (repositoryId) {
    const names = subject.repositoryIds.map((id) => repositoryText(repository(id), id)).join(", ");
    chips.push({
      name: `Repositories: ${names}`,
      label: (
        <>
          Repositories:{" "}
          {subject.repositoryIds.map((id) => (
            <RepositoryName key={id} id={id} repository={repository(id)} />
          ))}
        </>
      ),
      clear: { repositoryId: undefined },
    });
  }
  if (ticketId) {
    chips.push({
      name: "Ticket",
      label: (
        <>
          Ticket: <IssueNumber ticketId={ticketId} />
        </>
      ),
      clear: { ticketId: undefined },
    });
  }
  if (runId)
    chips.push({
      name: `Run: ${shortId(runId)}`,
      label: `Run: ${shortId(runId)}`,
      clear: { runId: undefined },
    });
  if (milestoneTitle) {
    chips.push({
      name: `Milestone: ${milestoneTitle}`,
      label: `Milestone: ${milestoneTitle}`,
      clear: { milestone: undefined },
    });
  }
  if (direction !== "all") {
    chips.push({
      name: `Direction: ${direction}`,
      label: `Direction: ${direction}`,
      clear: { direction: undefined },
    });
  }
  if (q) chips.push({ name: `Text: ${q}`, label: `Text: ${q}`, clear: { q: undefined } });
  const clearAll = () => {
    setText("");
    set({
      repositoryId: undefined,
      ticketId: undefined,
      runId: undefined,
      milestone: undefined,
      direction: undefined,
      q: undefined,
    });
  };

  if (error) return <Failure error={error} />;

  return (
    <main className="page">
      <LoginNeeded project={project} />
      <div className="page-title">
        <h1>Messages</h1>
        <span className="meta-l">
          Broadcast by author and spec check runs. Reviewers never read them.
        </span>
      </div>
      <div className="stack">
        <div className="filters">
          <div className="picker-slot">
            <RepoPicker
              projectName={project?.name}
              selected={subject.repositoryIds}
              onChange={(ids) => set({ repositoryId: joinList(ids) })}
            />
          </div>
          <form
            className="field"
            onSubmit={(event) => {
              event.preventDefault();
              set({ q: text.trim() || undefined });
            }}
          >
            <label htmlFor="messages-text">Text</label>
            <input
              id="messages-text"
              type="search"
              value={text}
              onChange={(event) => setText(event.target.value)}
              onBlur={() => set({ q: text.trim() || undefined })}
            />
          </form>
          <fieldset className="field fit">
            <legend className="label">Direction</legend>
            <div className="segmented">
              {DIRECTIONS.map((option) => (
                <button
                  key={option.value}
                  type="button"
                  aria-pressed={direction === option.value}
                  onClick={() =>
                    set({ direction: option.value === "all" ? undefined : option.value })
                  }
                >
                  {option.label}
                </button>
              ))}
            </div>
          </fieldset>
        </div>
        <div className="row">
          <span style={{ fontWeight: 600 }}>{pages.data ? plural(total, "message") : ""}</span>
          {chips.map((chip) => (
            <button
              key={chip.name}
              type="button"
              className="filter-chip"
              aria-label={`Remove filter ${chip.name}`}
              onClick={() => set(chip.clear)}
            >
              {chip.label}
              <span aria-hidden="true">×</span>
            </button>
          ))}
          {chips.length > 0 && (
            <button type="button" className="link-button" onClick={clearAll}>
              Clear filters
            </button>
          )}
        </div>
      </div>
      {pages.error ? (
        <Failure error={pages.error} />
      ) : pages.isPending ? (
        <Loading />
      ) : messages.length === 0 ? (
        <Empty>
          No message matches.{" "}
          {chips.length > 0 && (
            <button type="button" className="link-button" onClick={clearAll}>
              Clear filters
            </button>
          )}
        </Empty>
      ) : (
        <div className="scroll">
          <table className="table">
            <thead>
              <tr>
                <th scope="col" style={{ width: "10%" }}>
                  Time
                </th>
                <th scope="col" style={{ width: "22%" }}>
                  From
                </th>
                <th scope="col">Message</th>
                <th scope="col" style={{ width: "28%" }}>
                  Delivered to
                </th>
              </tr>
            </thead>
            <tbody>
              {messages.map((message) => (
                <Row
                  key={message.id}
                  message={message}
                  subject={subject}
                  repository={repository}
                  pick={pick}
                />
              ))}
            </tbody>
          </table>
        </div>
      )}
      {pages.hasNextPage && (
        <button type="button" className="button more" onClick={() => pages.fetchNextPage()}>
          Show more
        </button>
      )}
    </main>
  );
}
