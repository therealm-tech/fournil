import type { RepositoryResponse } from "../api/types";
import { repositoryName } from "../format";

const FORGE_KIND_LABELS: Record<RepositoryResponse["forgeKind"], string> = {
  github: "GitHub",
  gitlab: "GitLab",
};

/** The forge a repository lives on, named by its address. */
export function ForgeLabel({ repository }: { repository: RepositoryResponse }) {
  const { forgeId, forgeKind } = repository;
  return (
    <span
      className={`forge ${forgeKind}`}
      title={`${FORGE_KIND_LABELS[forgeKind]} · https://${forgeId}`}
    >
      {forgeId}
    </span>
  );
}

/** How many runs it may have at once: none for a repository nobody works on. */
export function slots(repository: RepositoryResponse): number {
  return repository.settings?.concurrency ?? 0;
}

interface RepositoryNameProps {
  id: string;
  repository: RepositoryResponse | undefined;
  /** Shows the whole path rather than the last segment. */
  full?: boolean;
  /** Links the name to the repository on its forge. */
  link?: boolean;
}

/** A repository and the forge it lives on, since two forges may hold the same path. */
export function RepositoryName({
  id,
  repository,
  full = false,
  link = false,
}: RepositoryNameProps) {
  if (repository === undefined) return <span>{full ? id : repositoryName(undefined, id)}</span>;
  const text = full ? repository.path : repositoryName(repository, id);
  const title = full ? undefined : repository.path;
  return (
    <span className="repository">
      {link ? (
        <a href={repository.url} title={title}>
          {text}
        </a>
      ) : (
        <span title={title}>{text}</span>
      )}{" "}
      <ForgeLabel repository={repository} />
    </span>
  );
}
