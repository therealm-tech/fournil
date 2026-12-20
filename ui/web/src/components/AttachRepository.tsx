import { type FormEvent, useId, useState } from "react";
import { useAttachRepository, useInstanceRepositories } from "../api/accounts";
import { ApiError } from "../api/client";
import { Empty, Failure, Loaded } from "./states";

function attachFailure(error: unknown) {
  const known =
    error instanceof ApiError && error.kind === "held-elsewhere"
      ? "Another workspace holds this repository. Its owners or admins detach it first."
      : error instanceof ApiError && error.status === 404
        ? "No workspace has this slug."
        : undefined;
  return known ? (
    <p className="error" role="alert">
      {known}
    </p>
  ) : (
    <Failure error={error} />
  );
}

/**
 * An instance admin's form to attach one of the instance's repositories: to `workspaceSlug`, or
 * to the workspace whose slug they type.
 */
export function AttachRepository({ workspaceSlug }: { workspaceSlug?: string }) {
  const repositories = useInstanceRepositories();
  const attach = useAttachRepository();
  const repositoryId = useId();
  const workspaceId = useId();
  const [repository, setRepository] = useState("");
  const [typedSlug, setTypedSlug] = useState("");

  const submit = (event: FormEvent) => {
    event.preventDefault();
    attach.mutate({ repositoryId: repository, workspaceSlug: workspaceSlug ?? typedSlug });
  };

  return (
    <>
      <Loaded query={repositories}>
        {(items) =>
          items.length === 0 ? (
            <Empty>No repository in the configuration.</Empty>
          ) : (
            <form className="filters" onSubmit={submit}>
              <div className="field">
                <label htmlFor={repositoryId}>Repository</label>
                <select
                  id={repositoryId}
                  required
                  value={repository}
                  onChange={(event) => setRepository(event.target.value)}
                >
                  <option value="" disabled>
                    Choose one
                  </option>
                  {items.map((candidate) => (
                    <option key={candidate.id} value={candidate.id}>
                      {candidate.workspace
                        ? `${candidate.path} (in ${candidate.workspace.slug})`
                        : candidate.path}
                    </option>
                  ))}
                </select>
              </div>
              {workspaceSlug === undefined ? (
                <div className="field">
                  <label htmlFor={workspaceId}>Workspace slug</label>
                  <input
                    id={workspaceId}
                    required
                    placeholder="acme"
                    value={typedSlug}
                    onChange={(event) => setTypedSlug(event.target.value)}
                  />
                </div>
              ) : null}
              <button type="submit" className="button primary" disabled={attach.isPending}>
                Attach
              </button>
            </form>
          )
        }
      </Loaded>
      {attach.error ? attachFailure(attach.error) : null}
      {attach.isSuccess ? (
        <p className="meta" role="status">
          Attached.
        </p>
      ) : null}
    </>
  );
}
