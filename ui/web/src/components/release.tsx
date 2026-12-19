import type { ReleaseResponse, ReleaseStateResponse, RepositoryResponse } from "../api/types";
import { useNow } from "../clock";
import { repositoryText, when } from "../format";
import { WorkspaceLink } from "../workspace";
import { Chip } from "./chips";
import { Cost } from "./cost";
import { Markdown } from "./Markdown";
import { runPath } from "./refs";
import { RepositoryName } from "./repository";

const STATES: Record<ReleaseStateResponse, { label: string; tone: "run" | "person" | "done" }> = {
  preparing: { label: "preparing", tone: "run" },
  awaiting_merge: { label: "to merge", tone: "person" },
  stuck: { label: "stuck", tone: "person" },
  published: { label: "published", tone: "done" },
};

export function ReleaseStateChip({ state }: { state: ReleaseStateResponse }) {
  return <Chip tone={STATES[state].tone}>{STATES[state].label}</Chip>;
}

/** Who wrote the note the release pull request opened with. */
export function NoteSource({ release }: { release: ReleaseResponse }) {
  switch (release.noteSource) {
    case "releaser":
      return <span className="meta">Note by the releaser, checked against its pull requests</span>;
    case "titles":
      return (
        <span className="meta text">
          Pull requests by title: the releaser's note was set aside
          {release.noteReason ? ` (${release.noteReason})` : ""}
        </span>
      );
    default:
      return null;
  }
}

/** The note as it stands: in the release pull request until it merges, then the published one. */
export function ReleaseNote({ release }: { release: ReleaseResponse }) {
  if (release.notes) return <Markdown text={release.notes} />;
  if (release.state === "awaiting_merge") {
    return <span className="meta">No note read from the pull request.</span>;
  }
  return null;
}

/** The cost of the releaser runs that made the release commit, with the latest one. */
function ReleaserCost({ release }: { release: ReleaseResponse }) {
  const [latest] = release.releaserRunIds;
  if (latest === undefined) return null;
  return (
    <span className="meta-l">
      Releaser: <Cost cost={release.releaserCost} /> ·{" "}
      <WorkspaceLink to={runPath(latest)}>run</WorkspaceLink>
    </span>
  );
}

/** A release on its way: its pull request, its note so far, and what its releaser spent. */
export function ReleaseInProgress({
  release,
  repository,
}: {
  release: ReleaseResponse;
  repository: (id: string) => RepositoryResponse | undefined;
}) {
  const now = useNow(30_000);
  const target = repository(release.repositoryId);
  return (
    <section
      className="box"
      aria-label={`${release.version} in ${repositoryText(target, release.repositoryId)}`}
    >
      <div className="spread">
        <h3 className="row">
          <span className="mono">{release.version}</span>
          <RepositoryName id={release.repositoryId} repository={target} />
          <ReleaseStateChip state={release.state} />
        </h3>
        {release.pullRequest && (
          <span className="meta-l">opened {when(release.pullRequest.openedAt, now)}</span>
        )}
      </div>
      {release.reason && <p className="text">{release.reason}</p>}
      {release.pullRequest && (
        <div className="stack">
          <a href={release.pullRequest.url}>Release pull request #{release.pullRequest.number}</a>
          <NoteSource release={release} />
        </div>
      )}
      <ReleaseNote release={release} />
      <ReleaserCost release={release} />
    </section>
  );
}
