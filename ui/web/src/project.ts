import { useProjects } from "./api/queries";
import type { ProjectResponse } from "./api/types";
import { useFilters } from "./filters";

export interface ProjectContext {
  /** The project the page shows: the one in the URL, or the default one. */
  project: ProjectResponse | undefined;
  projects: ProjectResponse[] | undefined;
  /** The project's name; absent while the workspace has one, which the pages leave unsaid. */
  shownName: string | undefined;
  error: unknown;
}

export function useProject(): ProjectContext {
  const { get } = useFilters();
  const query = useProjects();
  const id = get("project");
  const projects = query.data;
  const project = projects?.find((p) => p.id === id) ?? projects?.[0];
  const shownName = projects && projects.length > 1 ? project?.name : undefined;
  return { project, projects, shownName, error: query.error };
}
