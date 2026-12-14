import { Link } from "react-router";
import { useMilestones } from "../api/queries";
import type { MilestoneResponse } from "../api/types";
import { href } from "../filters";
import { date } from "../format";
import { Chip } from "./chips";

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

/** The milestone's title, opening the list of the project's other milestones. */
export function MilestoneSwitcher({
  projectName,
  milestone,
}: {
  projectName: string;
  milestone: MilestoneResponse;
}) {
  const { data } = useMilestones(projectName);
  return (
    <div className="page-title">
      <span className="meta">Milestone</span>
      <details className="switcher">
        <summary>
          <h1>{milestone.title}</h1>
          <Chip tone={milestone.state === "open" ? "run" : "ship"}>{milestone.state}</Chip>
          <svg
            width="14"
            height="14"
            viewBox="0 0 12 12"
            aria-hidden="true"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.6"
            strokeLinecap="round"
            strokeLinejoin="round"
          >
            <path d="M2.5 4.5L6 8l3.5-3.5" />
          </svg>
          <span className="visually-hidden">Other milestones</span>
        </summary>
        <ul>
          {data?.items.map((other) => (
            <li key={other.title}>
              <Link
                to={milestonePath(projectName, other)}
                aria-current={other.title === milestone.title ? "page" : undefined}
              >
                <span className="mono">{other.title}</span>
                <span className="meta">{stateLabel(other)}</span>
              </Link>
            </li>
          ))}
        </ul>
      </details>
    </div>
  );
}
