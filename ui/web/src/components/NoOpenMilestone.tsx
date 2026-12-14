import { useReleases, useRepositoryIndex } from "../api/queries";
import type { ProjectResponse } from "../api/types";
import { ReleaseInProgress } from "./release";
import { Empty, Loading } from "./states";

/**
 * What a milestone's page shows once its project has none open: the releases still on their way,
 * whose milestone the forge already closed, or else that there is nothing to show.
 */
export function NoOpenMilestone({ project }: { project: ProjectResponse }) {
  const releases = useReleases({ projectName: project.name });
  const repository = useRepositoryIndex(project.name);
  if (releases.isPending) return <Loading />;
  const going = releases.data?.filter((release) => release.state !== "published") ?? [];
  if (going.length === 0) return <Empty>No open milestone in {project.name}.</Empty>;
  return (
    <section className="section" aria-label="Release in progress">
      <p className="meta-l">No open milestone in {project.name}.</p>
      <h2>Release in progress</h2>
      {going.map((release) => (
        <ReleaseInProgress
          key={`${release.repositoryId}@${release.version}`}
          release={release}
          repository={repository}
        />
      ))}
    </section>
  );
}
