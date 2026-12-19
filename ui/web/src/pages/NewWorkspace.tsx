import { useNavigate } from "react-router";
import { useCreateWorkspace } from "../api/workspaces";
import { SetupProgress } from "../components/SetupSteps";
import { WorkspaceForm } from "../components/WorkspaceForm";
import { inWorkspace } from "../workspace";

/** The guide's first step, the only one that cannot be skipped: the workspace itself. */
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
      <div className="setup">
        <SetupProgress current="workspace" />
        <WorkspaceForm
          slugHint="Its address: /w/<slug>. Lowercase letters, digits and hyphens."
          submitLabel="Create workspace"
          pending={create.isPending}
          error={create.error}
          onSubmit={(request) =>
            create.mutate(request, {
              onSuccess: (workspace) =>
                void navigate(inWorkspace(workspace.slug, "/setup?step=forge")),
            })
          }
        />
      </div>
    </main>
  );
}
