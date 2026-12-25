import type { ProjectResponse } from "../api/types";
import { useWorkspace } from "../workspace";

/** The workspace and project a page shows, above its title. */
export function Eyebrow({ project }: { project: ProjectResponse | undefined }) {
  const { name } = useWorkspace();
  return (
    <span className="meta">
      {name}
      {project ? ` / ${project.name}` : ""}
    </span>
  );
}
