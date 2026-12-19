import { Navigate } from "react-router";
import { useWorkspaces } from "../api/workspaces";
import { Loaded } from "../components/states";
import { lastWorkspace, NEW_WORKSPACE, workspaceHome } from "../workspace";

/** Opens the workspace used last, or the first one, or the page that creates one. */
export function Home() {
  const workspaces = useWorkspaces();
  return (
    <main className="page">
      <Loaded query={workspaces}>
        {(items) => {
          const last = lastWorkspace();
          const target = items.find((workspace) => workspace.slug === last) ?? items[0];
          return <Navigate replace to={target ? workspaceHome(target.slug) : NEW_WORKSPACE} />;
        }}
      </Loaded>
    </main>
  );
}
