import { useProjects } from "./api/queries";
import type { ProjectResponse } from "./api/types";
import { useFilters } from "./filters";

export interface ProjectContext {
  /** The project the page shows: the one in the URL, or the first one. */
  project: ProjectResponse | undefined;
  projects: ProjectResponse[] | undefined;
  error: unknown;
}

export function useProject(): ProjectContext {
  const { get } = useFilters();
  const query = useProjects();
  const name = get("project");
  const projects = query.data;
  const project = projects?.find((p) => p.name === name) ?? projects?.[0];
  return { project, projects, error: query.error };
}
