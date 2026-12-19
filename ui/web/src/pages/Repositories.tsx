import { Link } from "react-router";
import { useSession } from "../api/queries";
import type { RepositoryResponse } from "../api/types";
import { useDetachRepository, useHeldRepositories } from "../api/workspaces";
import { Confirm } from "../components/Confirm";
import { ForgeLabel } from "../components/repository";
import { Empty, Failure, Loaded } from "../components/states";
import { managesWorkspace } from "../roles";
import { useWorkspace } from "../workspace";

function RepositoryRow({
  repository,
  manages,
}: {
  repository: RepositoryResponse;
  manages: boolean;
}) {
  const detach = useDetachRepository();
  return (
    <tr>
      <th scope="row">
        <span className="repository">
          <a href={repository.url}>{repository.path}</a> <ForgeLabel forgeId={repository.forgeId} />
        </span>
        {detach.error ? <Failure error={detach.error} /> : null}
      </th>
      <td className="right">
        {manages ? (
          <Confirm
            label="Detach"
            question={`Detach ${repository.path}?`}
            pending={detach.isPending}
            onConfirm={() => detach.mutate(repository.id)}
          >
            <p className="meta">No ticket of it starts any more. Its history stays readable.</p>
          </Confirm>
        ) : null}
      </td>
    </tr>
  );
}

/** The repositories the workspace holds, which its owners and admins detach. */
export function Repositories() {
  const held = useHeldRepositories();
  const { role } = useWorkspace();
  const instanceAdmin = useSession().data?.user?.instanceRole;
  const manages = managesWorkspace(role);
  return (
    <main className="page">
      <div className="page-head">
        <div className="page-title">
          <h1>Repositories</h1>
        </div>
      </div>
      <p className="meta">
        An instance admin attaches repositories.
        {instanceAdmin ? (
          <>
            {" "}
            <Link to="/admin">Attach one</Link>
          </>
        ) : null}
      </p>
      <Loaded query={held}>
        {(items) =>
          items.length === 0 ? (
            <Empty>No repository attached.</Empty>
          ) : (
            <div className="scroll">
              <table className="table">
                <thead>
                  <tr>
                    <th scope="col">Repository</th>
                    <th scope="col" className="right">
                      <span className="visually-hidden">Actions</span>
                    </th>
                  </tr>
                </thead>
                <tbody>
                  {items.map((repository) => (
                    <RepositoryRow key={repository.id} repository={repository} manages={manages} />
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
