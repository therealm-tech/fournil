import { useMilestones } from "../api/queries";
import type { MilestoneResponse } from "../api/types";
import { href } from "../filters";
import { date } from "../format";
import { WorkspaceLink } from "../workspace";
import { Chip } from "./chips";
import { Chevron } from "./icons";

export function milestonePath(
  projectName: string,
  milestone: Pick<MilestoneResponse, "title" | "state">,
): string {
  return milestone.state === "open"
    ? href("/", { project: projectName, milestone: milestone.title })
    : `/projects/${encodeURIComponent(projectName)}/milestones/${encodeURIComponent(milestone.title)}`;
}

function stateLabel(milestone: MilestoneResponse): string {
  if (milestone.state === "open") return "open";
  return milestone.closedAt ? `closed ${date(milestone.closedAt)}` : "closed";
}

function Others({
  projectName,
  current,
  alignEnd = false,
}: {
  projectName: string;
  current: string;
  alignEnd?: boolean;
}) {
  const { data } = useMilestones(projectName);
  return (
    <ul className={alignEnd ? "align-end" : undefined}>
      {data?.items.map((other) => (
        <li key={other.title}>
          <WorkspaceLink
            to={milestonePath(projectName, other)}
            aria-current={other.title === current ? "page" : undefined}
          >
            <span className="mono">{other.title}</span>
            <span className="meta">{stateLabel(other)}</span>
          </WorkspaceLink>
        </li>
      ))}
    </ul>
  );
}

/**
 * The milestone's title, opening the list of the project's other milestones: as the page's
 * title, or as a `compact` button beside it.
 */
export function MilestoneSwitcher({
  projectName,
  milestone,
  compact = false,
}: {
  projectName: string;
  milestone: MilestoneResponse;
  compact?: boolean;
}) {
  if (compact) {
    return (
      <details className="switcher">
        <summary className="button medium">
          <span className="mono">{milestone.title}</span>
          <Chevron />
          <span className="visually-hidden">Other milestones</span>
        </summary>
        <Others projectName={projectName} current={milestone.title} alignEnd />
      </details>
    );
  }
  return (
    <div className="page-title">
      <span className="meta">Milestone</span>
      <details className="switcher">
        <summary>
          <h1>{milestone.title}</h1>
          <Chip tone={milestone.state === "open" ? "run" : "ship"}>{milestone.state}</Chip>
          <Chevron />
          <span className="visually-hidden">Other milestones</span>
        </summary>
        <Others projectName={projectName} current={milestone.title} />
      </details>
    </div>
  );
}
