import { useQueryClient } from "@tanstack/react-query";
import { type ReactNode, useEffect } from "react";
import { Link, Outlet, useLocation, useNavigate, useParams } from "react-router";
import { useLoggedOut } from "../api/auth";
import { ApiError } from "../api/client";
import { UpdatesProvider } from "../api/updates";
import { useWorkspaceBySlug } from "../api/workspaces";
import { managesWorkspace } from "../roles";
import { rememberWorkspace, useWorkspace, WorkspaceContext, workspaceHome } from "../workspace";
import { Login } from "./Login";
import { Nav } from "./Nav";
import { Empty, Failure, Loading } from "./states";

function Shell({ children }: { children: ReactNode }) {
  return (
    <div className="shell">
      <Nav />
      {children}
    </div>
  );
}

/** The pages of a signed-in person: a 401 anywhere turns them into the login page. */
export function SignedIn() {
  const loggedOut = useLoggedOut();
  return loggedOut ? <Login /> : <Outlet />;
}

/** The pages outside any workspace: the account's, and creating a workspace. */
export function AccountLayout() {
  return (
    <Shell>
      <Outlet />
    </Shell>
  );
}

function WorkspaceNotFound() {
  return (
    <main className="page">
      <h1>Workspace not found</h1>
      <Empty>No workspace of yours at this address.</Empty>
      <Link to="/" className="more">
        Open your workspaces
      </Link>
    </main>
  );
}

/**
 * The pages of the workspace `/w/<slug>`. An earlier slug of a renamed workspace leads to the
 * same address under the current one, which replaces it in the history.
 */
export function WorkspaceLayout() {
  const { slug = "" } = useParams();
  const location = useLocation();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const query = useWorkspaceBySlug(slug);
  const workspace = query.data;
  const moved = workspace !== undefined && workspace.slug !== slug;

  useEffect(() => {
    if (workspace === undefined) return;
    rememberWorkspace(workspace.slug);
    if (workspace.slug === slug) return;
    queryClient.setQueryData(["workspace", workspace.slug], workspace);
    const rest = location.pathname.slice(workspaceHome(slug).length);
    void navigate(
      { pathname: `${workspaceHome(workspace.slug)}${rest}`, search: location.search },
      { replace: true },
    );
  }, [workspace, slug, location.pathname, location.search, navigate, queryClient]);

  if (workspace === undefined || moved) {
    return (
      <Shell>
        {query.error instanceof ApiError && query.error.status === 404 ? (
          <WorkspaceNotFound />
        ) : (
          <main className="page">
            {query.error ? <Failure error={query.error} /> : <Loading />}
          </main>
        )}
      </Shell>
    );
  }
  return (
    <WorkspaceContext value={workspace}>
      <UpdatesProvider>
        <Shell>
          <Outlet />
        </Shell>
      </UpdatesProvider>
    </WorkspaceContext>
  );
}

/** The settings pages, which only owners and admins open. */
export function ManagersOnly() {
  const { role } = useWorkspace();
  if (managesWorkspace(role)) return <Outlet />;
  return (
    <main className="page">
      <Empty>Only owners and admins of this workspace open this page.</Empty>
    </main>
  );
}
