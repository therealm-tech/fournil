import { useNavigate } from "react-router";
import { useCreateWorkspace } from "../api/workspaces";
import { WorkspaceForm } from "../components/WorkspaceForm";
import { workspaceHome } from "../workspace";

export function NewWorkspace() {
  const create = useCreateWorkspace();
  const navigate = useNavigate();
  return (
    <main className="page">
      <div className="page-head">
        <div className="page-title">
          <h1>New workspace</h1>
        </div>
      </div>
      <WorkspaceForm
        slugHint="Its address: /w/<slug>. Lowercase letters, digits and hyphens."
        submitLabel="Create workspace"
        pending={create.isPending}
        error={create.error}
        onSubmit={(request) =>
          create.mutate(request, {
            onSuccess: (workspace) => void navigate(workspaceHome(workspace.slug)),
          })
        }
      />
    </main>
  );
}
