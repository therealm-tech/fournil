import { useParams } from "react-router";
import {
  MAX_PAGE,
  useMessageCount,
  useMilestone,
  useRepositoryIndex,
  useTicketPages,
} from "../api/queries";
import type { MilestoneResponse, TicketSummaryResponse } from "../api/types";
import { BackLink } from "../components/BackLink";
import { Cost } from "../components/cost";
import { MilestoneSwitcher } from "../components/MilestoneSwitcher";
import { RepoPicker } from "../components/RepoPicker";
import { ticketPath } from "../components/refs";
import { RepositoryName } from "../components/repository";
import { Stat } from "../components/stat";
import { Empty, Failure, Loaded, Loading } from "../components/states";
import { href, joinList, splitList, useFilters } from "../filters";
import { between, budget, date, duration, plural } from "../format";
import { readsTranscripts } from "../roles";
import { share, sumCosts } from "../spend";
import { useWorkspace, WorkspaceLink } from "../workspace";

function Stats({ projectName, milestone }: { projectName: string; milestone: MilestoneResponse }) {
  const { role } = useWorkspace();
  const messages = useMessageCount(
    { projectName, milestoneTitle: milestone.title },
    readsTranscripts(role),
  );
  const limit = milestone.limit ?? undefined;
  const { startedAt, closedAt } = milestone;
  return (
    <dl className="stats">
      <Stat label="Closed" value={closedAt ? date(closedAt) : "–"} />
      <Stat
        label="Duration"
        value={startedAt && closedAt ? duration(between(startedAt, closedAt)) : "–"}
        of={startedAt ? `from ${date(startedAt)}` : undefined}
      />
      <Stat
        label="Estimated cost"
        value={<Cost cost={milestone.cost} />}
        of={limit !== undefined ? `of ${budget(limit)}` : undefined}
        ratio={limit ? share(milestone.cost, limit) : undefined}
      />
      <Stat
        label="Runs"
        value={milestone.runs}
        of={`for ${plural(milestone.tickets.total, "ticket")}`}
      />
      <Stat label="Needed a person" value={milestone.ticketsNeedingAPerson} of="tickets" />
      {readsTranscripts(role) ? (
        <Stat
          label="Messages"
          value={messages.data ?? "–"}
          of={
            <WorkspaceLink
              to={href("/messages", { project: projectName, milestone: milestone.title })}
            >
              broadcast
            </WorkspaceLink>
          }
        />
      ) : null}
    </dl>
  );
}

function Tickets({
  tickets,
  total,
  repository,
}: {
  tickets: TicketSummaryResponse[];
  total: number;
  repository: ReturnType<typeof useRepositoryIndex>;
}) {
  if (tickets.length === 0) return <Empty>No ticket.</Empty>;
  const attempts = tickets.reduce((sum, ticket) => sum + ticket.attempts.used, 0);
  const cost = sumCosts(tickets.map((ticket) => ticket.cost));
  return (
    <div className="scroll">
      <table className="table">
        <thead>
          <tr>
            <th scope="col" style={{ width: "34%" }}>
              Ticket
            </th>
            <th scope="col">Repository</th>
            <th scope="col" className="right">
              Attempts
            </th>
            <th scope="col" className="right">
              Estimated cost (USD)
            </th>
            <th scope="col">State</th>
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
                <WorkspaceLink to={ticketPath(ticket.id)}>
                  <span className="mono">#{ticket.issue}</span> {ticket.title ?? ""}
                </WorkspaceLink>
              </th>
              <td>
                <RepositoryName
                  id={ticket.repositoryId}
                  repository={repository(ticket.repositoryId)}
                />
              </td>
              <td className="right num">{ticket.attempts.used}</td>
              <td className="right">
                <Cost cost={ticket.cost} bare />
              </td>
              <td className="mono meta">{ticket.state}</td>
              <td>
                {ticket.pullRequest && (
                  <a className="mono" href={ticket.pullRequest.url}>
                    #{ticket.pullRequest.number}
                  </a>
                )}
              </td>
              <td className="right num">{ticket.since ? date(ticket.since) : ""}</td>
            </tr>
          ))}
        </tbody>
        {tickets.length === total && (
          <tfoot>
            <tr>
              <th scope="row">Total</th>
              <td />
              <td className="right num">{attempts}</td>
              <td className="right">
                <Cost cost={cost} bare />
              </td>
              <td />
              <td />
              <td />
            </tr>
          </tfoot>
        )}
      </table>
    </div>
  );
}

/** A milestone's summary and its tickets, the past ones first among them. */
export function Milestone() {
  const { projectName, milestoneTitle } = useParams();
  const { get, set } = useFilters();
  const repositoryId = get("repositoryId");
  const milestone = useMilestone(projectName, milestoneTitle);
  const pages = useTicketPages(
    {
      ...(projectName ? { projectName } : {}),
      ...(milestoneTitle ? { milestoneTitle } : {}),
      ...(repositoryId ? { repositoryId } : {}),
    },
    MAX_PAGE,
  );
  const repository = useRepositoryIndex(projectName);
  const tickets = pages.data?.pages.flatMap((page) => page.items) ?? [];
  const total = pages.data?.pages[0]?.total ?? 0;

  return (
    <main className="page">
      <BackLink parent={href("/", { project: projectName })} parentLabel="Board" />
      <Loaded query={milestone}>
        {(current) => (
          <>
            <div className="page-head">
              <MilestoneSwitcher projectName={current.projectName} milestone={current} />
              <div className="picker-slot">
                <RepoPicker
                  projectName={current.projectName}
                  selected={splitList(repositoryId)}
                  onChange={(ids) => set({ repositoryId: joinList(ids) })}
                />
              </div>
            </div>
            <Stats projectName={current.projectName} milestone={current} />
            <section className="section" aria-label="Tickets">
              <div className="spread">
                <h2>
                  Tickets <span className="meta-l">{pages.data ? total : ""}</span>
                </h2>
                <WorkspaceLink to={href("/releases", { project: current.projectName })}>
                  Releases
                </WorkspaceLink>
              </div>
              {pages.error ? (
                <Failure error={pages.error} />
              ) : pages.isPending ? (
                <Loading />
              ) : (
                <Tickets tickets={tickets} total={total} repository={repository} />
              )}
              {pages.hasNextPage && (
                <button type="button" className="button more" onClick={() => pages.fetchNextPage()}>
                  Show more
                </button>
              )}
            </section>
          </>
        )}
      </Loaded>
    </main>
  );
}
