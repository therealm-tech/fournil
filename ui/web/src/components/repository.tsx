import { useSession } from "../api/queries";
import type { ForgeResponse, RepositoryResponse } from "../api/types";
import { repositoryName } from "../format";

export const FORGE_KIND_LABELS: Record<ForgeResponse["kind"], string> = {
  github: "GitHub",
  gitlab: "GitLab",
};

/** The forge a repository lives on, named by its id in the operator's configuration. */
export function ForgeLabel({ forgeId }: { forgeId: string }) {
  const { data: session } = useSession();
  const forge = session?.forges.find((candidate) => candidate.id === forgeId);
  return (
    <span
      className={`forge ${forge?.kind ?? ""}`}
      title={forge ? `${FORGE_KIND_LABELS[forge.kind]} · ${forge.url}` : undefined}
    >
      {forgeId}
    </span>
  );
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
      <ForgeLabel forgeId={repository.forgeId} />
    </span>
  );
}
