import { Link } from "react-router";
import { useMilestones, useReleases, useRepositoryIndex } from "../api/queries";
import type {
  MilestoneRepositoryResponse,
  MilestoneResponse,
  ReleaseCheckResponse,
  ReleaseResponse,
} from "../api/types";
import { useNow } from "../clock";
import { Cost } from "../components/cost";
import { LoginNeeded } from "../components/LoginNeeded";
import { milestonePath } from "../components/MilestoneSwitcher";
import { RepoPicker } from "../components/RepoPicker";
import { runPath } from "../components/refs";
import { NoteSource, ReleaseNote, ReleaseStateChip } from "../components/release";
import { Empty, Failure, Loading } from "../components/states";
import { joinList, splitList, useFilters } from "../filters";
import { date, repositoryName, when } from "../format";
import { useProject } from "../project";

type RepositoryIndex = ReturnType<typeof useRepositoryIndex>;

const CHECK_LABELS: Record<ReleaseCheckResponse["check"], string> = {
  closed_ticket: "At least one closed ticket",
  no_open_ticket: "No open ticket",
  default_branch_green: "CI green on the default branch",
  grace_elapsed: "Grace delay",
};

function CheckMark({ passed }: { passed: boolean }) {
  return passed ? (
    <svg width="20" height="20" viewBox="0 0 20 20" role="img" aria-label="Met">
      <circle cx="10" cy="10" r="9" className="check-met" />
      <path
        d="M6 10.5l2.5 2.5L14 7.5"
        fill="none"
        className="check-tick"
        strokeWidth="2"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  ) : (
    <svg width="20" height="20" viewBox="0 0 20 20" role="img" aria-label="Not met">
      <circle cx="10" cy="10" r="9" fill="none" className="check-unmet" strokeWidth="2" />
    </svg>
  );
}

function Checks({ repository }: { repository: MilestoneRepositoryResponse }) {
  const next = repository.nextRelease;
  if (!next) return null;
  return (
    <ul className="checks">
      {next.checks.map((check) => (
        <li key={check.check}>
          <CheckMark passed={check.passed} />
          <span>{CHECK_LABELS[check.check]}</span>
          <span className="meta-l">{check.detail ?? ""}</span>
        </li>
      ))}
    </ul>
  );
}

/** What the open milestone waits on before it is released, in each repository. */
function NextRelease({
  milestone,
  selected,
  repository,
}: {
  milestone: MilestoneResponse;
  selected: string[];
  repository: RepositoryIndex;
}) {
  const repositories = milestone.repositories.filter(
    (r) => r.nextRelease && (selected.length === 0 || selected.includes(r.repositoryId)),
  );
  if (repositories.length === 0) return null;
  return (
    <section className="box grow" aria-label={`Next: ${milestone.title}`}>
      <h2>Next: {milestone.title}</h2>
      {repositories.map((r) => (
        <div key={r.repositoryId} className="stack">
          <div className="spread">
            <h3>{repositoryName(repository(r.repositoryId), r.repositoryId)}</h3>
            <span className="meta-l">Auto-release {r.nextRelease?.autoRelease ? "on" : "off"}</span>
          </div>
          <Checks repository={r} />
        </div>
      ))}
    </section>
  );
}

/** The cost of the releaser runs that made the release commit, with the latest one. */
function ReleaserCost({ release }: { release: ReleaseResponse }) {
  const [latest] = release.releaserRunIds;
  if (latest === undefined) return null;
  return (
    <span className="meta-l">
      Releaser: <Cost cost={release.releaserCost} /> · <Link to={runPath(latest)}>run</Link>
    </span>
  );
}

function InProgress({
  release,
  repository,
}: {
  release: ReleaseResponse;
  repository: RepositoryIndex;
}) {
  const now = useNow(30_000);
  const name = repositoryName(repository(release.repositoryId), release.repositoryId);
  return (
    <section className="box" aria-label={`${release.version} in ${name}`}>
      <div className="spread">
        <h3 className="row">
          <span className="mono">{release.version}</span> {name}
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

/** The notes of the latest published version, in each repository that released it. */
function LatestNotes({
  releases,
  repository,
}: {
  releases: ReleaseResponse[];
  repository: RepositoryIndex;
}) {
  const [first] = releases;
  if (first === undefined) return null;
  const several = releases.length > 1;
  return (
    <section className="box grow" aria-label={`${first.version} notes`}>
      <div className="spread">
        <h2>{first.version} notes</h2>
        <span className="meta-l">
          {first.publishedAt ? `${date(first.publishedAt)} · ` : ""}tag{" "}
          <span className="mono">v{first.version}</span>
        </span>
      </div>
      {releases.map((release) => (
        <div key={release.repositoryId} className="stack">
          {several && (
            <h3>{repositoryName(repository(release.repositoryId), release.repositoryId)}</h3>
          )}
          <ReleaseNote release={release} />
          {release.url && <a href={release.url}>Release on the forge</a>}
        </div>
      ))}
    </section>
  );
}

interface Version {
  version: string;
  releases: ReleaseResponse[];
}

/** The published releases by version, in the order the API gives them. */
function byVersion(releases: ReleaseResponse[]): Version[] {
  const versions: Version[] = [];
  for (const release of releases) {
    const found = versions.find((v) => v.version === release.version);
    if (found) found.releases.push(release);
    else versions.push({ version: release.version, releases: [release] });
  }
  return versions;
}

function sum(releases: ReleaseResponse[], cost: (r: ReleaseResponse) => ReleaseResponse["cost"]) {
  return {
    usd: releases.reduce((total, r) => total + cost(r).usd, 0),
    complete: releases.every((r) => cost(r).complete),
  };
}

function Published({
  projectName,
  versions,
  repository,
}: {
  projectName: string;
  versions: Version[];
  repository: RepositoryIndex;
}) {
  const now = useNow(60_000);
  return (
    <section className="section" aria-label="Published">
      <h2>Published</h2>
      {versions.length === 0 ? (
        <Empty>No release published yet.</Empty>
      ) : (
        <div className="scroll">
          <table className="table">
            <thead>
              <tr>
                <th scope="col">Version</th>
                <th scope="col">Published</th>
                <th scope="col">Repositories</th>
                <th scope="col" className="right">
                  Tickets (USD)
                </th>
                <th scope="col" className="right">
                  Releaser (USD)
                </th>
              </tr>
            </thead>
            <tbody>
              {versions.map(({ version, releases }) => {
                const published = releases
                  .map((r) => r.publishedAt)
                  .filter((at): at is string => typeof at === "string")
                  .sort()
                  .at(-1);
                return (
                  <tr key={version}>
                    <th scope="row" className="mono">
                      <Link to={milestonePath(projectName, { title: version, state: "closed" })}>
                        {version}
                      </Link>
                    </th>
                    <td className="num">{published ? when(published, now) : ""}</td>
                    <td>
                      {releases
                        .map((r) => repositoryName(repository(r.repositoryId), r.repositoryId))
                        .join(", ")}
                    </td>
                    <td className="right">
                      <Cost cost={sum(releases, (r) => r.cost)} bare />
                    </td>
                    <td className="right">
                      <Cost cost={sum(releases, (r) => r.releaserCost)} bare />
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}
    </section>
  );
}

export function Releases() {
  const { get, set } = useFilters();
  const { project, error } = useProject();
  const repositoryId = get("repositoryId");
  const selected = splitList(repositoryId);
  const releases = useReleases(
    { projectName: project?.name, ...(repositoryId ? { repositoryId } : {}) },
    project !== undefined,
  );
  const open = useMilestones(project?.name, "open");
  const repository = useRepositoryIndex(project?.name);

  if (error) return <Failure error={error} />;

  const all = releases.data ?? [];
  const going = all.filter((r) => r.state !== "published");
  const versions = byVersion(all.filter((r) => r.state === "published"));
  const next = (open.data?.items ?? []).filter((m) => m.repositories.some((r) => r.nextRelease));

  return (
    <main className="page">
      <LoginNeeded project={project} />
      <div className="page-head">
        <div className="page-title">
          <h1>Releases</h1>
        </div>
        <div className="picker-slot">
          <RepoPicker
            projectName={project?.name}
            selected={selected}
            onChange={(ids) => set({ repositoryId: joinList(ids) })}
          />
        </div>
      </div>
      {releases.error ? (
        <Failure error={releases.error} />
      ) : releases.isPending ? (
        <Loading />
      ) : (
        <>
          <div className="boxes">
            {next.map((milestone) => (
              <NextRelease
                key={milestone.title}
                milestone={milestone}
                selected={selected}
                repository={repository}
              />
            ))}
            <LatestNotes releases={versions[0]?.releases ?? []} repository={repository} />
          </div>
          {going.length > 0 && (
            <section className="section" aria-label="In progress">
              <h2>
                In progress <span className="meta-l">{going.length}</span>
              </h2>
              {going.map((release) => (
                <InProgress
                  key={`${release.repositoryId}@${release.version}`}
                  release={release}
                  repository={repository}
                />
              ))}
            </section>
          )}
          {project && (
            <Published projectName={project.name} versions={versions} repository={repository} />
          )}
        </>
      )}
    </main>
  );
}
