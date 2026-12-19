import { ApiError } from "../api/client";
import type { ReachableRepositoryResponse } from "../api/types";
import { useAttachRepository, useReachableRepositories } from "../api/workspaces";
import { Confirm } from "../components/Confirm";
import { ForgeLabel } from "../components/repository";
import { Empty, Failure, Loaded } from "../components/states";

const STATES: Record<ReachableRepositoryResponse["holder"], string> = {
  this: "Attached",
  none: "Not attached",
  other: "In another workspace",
};

function attachFailure(error: unknown) {
  if (error instanceof ApiError && error.kind === "held-elsewhere") {
    return (
      <p className="error" role="alert">
        Another workspace holds this repository now.
      </p>
    );
  }
  return <Failure error={error} />;
}

function RepositoryRow({ repository }: { repository: ReachableRepositoryResponse }) {
  const attach = useAttachRepository();
  const change = (attached: boolean) =>
    attach.mutate({ repositoryId: repository.id, attach: attached });
  return (
    <tr className={repository.holder === "other" ? "unavailable" : undefined}>
      <th scope="row">
        <span className="repository">
          {repository.holder === "other" ? (
            <span>{repository.path}</span>
          ) : (
            <a href={repository.url}>{repository.path}</a>
          )}{" "}
          <ForgeLabel forgeId={repository.forgeId} />
        </span>
        {attach.error ? attachFailure(attach.error) : null}
      </th>
      <td>{STATES[repository.holder]}</td>
      <td className="right">
        {repository.holder === "this" ? (
          <Confirm
            label="Detach"
            question={`Detach ${repository.path}?`}
            pending={attach.isPending}
            onConfirm={() => change(false)}
          >
            <p className="meta">No ticket of it starts any more. Its history stays readable.</p>
          </Confirm>
        ) : (
          <button
            type="button"
            className="button small"
            disabled={repository.holder === "other" || attach.isPending}
            onClick={() => change(true)}
          >
            Attach
          </button>
        )}
      </td>
    </tr>
  );
}

/** The repositories the instance reaches, which the workspace attaches or detaches. */
export function Repositories() {
  const reachable = useReachableRepositories();
  return (
    <main className="page">
      <div className="page-head">
        <div className="page-title">
          <h1>Repositories</h1>
        </div>
      </div>
      <Loaded query={reachable}>
        {(items) =>
          items.length === 0 ? (
            <Empty>No repository reachable.</Empty>
          ) : (
            <div className="scroll">
              <table className="table">
                <thead>
                  <tr>
                    <th scope="col">Repository</th>
                    <th scope="col">State</th>
                    <th scope="col" className="right">
                      <span className="visually-hidden">Actions</span>
                    </th>
                  </tr>
                </thead>
                <tbody>
                  {items.map((repository) => (
                    <RepositoryRow key={repository.id} repository={repository} />
                  ))}
                </tbody>
              </table>
            </div>
          )
        }
      </Loaded>
    </main>
  );
}
