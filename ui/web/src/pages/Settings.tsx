import { type FormEvent, useId, useState } from "react";
import { useNavigate } from "react-router";
import { useDeleteWorkspace, useUpdateWorkspace } from "../api/workspaces";
import { SensitivePaths } from "../components/SensitivePaths";
import { Failure } from "../components/states";
import { Webhooks } from "../components/Webhooks";
import { WorkspaceForm } from "../components/WorkspaceForm";
import { forgetWorkspace, inWorkspace, useWorkspace, WorkspaceLink } from "../workspace";

function Rename() {
  const workspace = useWorkspace();
  const update = useUpdateWorkspace();
  const navigate = useNavigate();
  return (
    <section className="section" aria-label="Workspace">
      <h2>Workspace</h2>
      <WorkspaceForm
        initial={{ name: workspace.name, slug: workspace.slug }}
        slugHint="Its address: /w/<slug>. Links with the old slug keep working."
        submitLabel="Save"
        pending={update.isPending}
        error={update.error}
        onSubmit={(request) =>
          update.mutate(request, {
            onSuccess: (renamed) => {
              if (renamed.slug !== workspace.slug) {
                void navigate(inWorkspace(renamed.slug, "/settings"), { replace: true });
              }
            },
          })
        }
      />
    </section>
  );
}

/** The way to a second project, which the pages leave unsaid until there is one. */
function Projects() {
  return (
    <section className="section" aria-label="Projects">
      <h2>Projects</h2>
      <p>
        Agents read the repositories of their ticket's projects, and no other.{" "}
        <WorkspaceLink to="/projects">Manage projects</WorkspaceLink>
      </p>
    </section>
  );
}

function Delete() {
  const workspace = useWorkspace();
  const remove = useDeleteWorkspace();
  const navigate = useNavigate();
  const typedId = useId();
  const [typed, setTyped] = useState("");

  const submit = (event: FormEvent) => {
    event.preventDefault();
    remove.mutate(undefined, {
      onSuccess: () => {
        forgetWorkspace();
        void navigate("/", { replace: true });
      },
    });
  };

  return (
    <section className="box danger-zone" aria-label="Delete workspace">
      <h2>Delete {workspace.name}</h2>
      <p>
        Its members lose access and its model credentials go at once. Fournil then erases the
        mirrors, clones, artifacts and transcripts of its runs; another workspace can attach its
        repositories.
      </p>
      <form className="filters" onSubmit={submit}>
        <div className="field">
          <label htmlFor={typedId}>
            Type <span className="mono">{workspace.slug}</span> to confirm
          </label>
          <input
            id={typedId}
            className="mono"
            autoComplete="off"
            value={typed}
            onChange={(event) => setTyped(event.target.value)}
          />
        </div>
        <button
          type="submit"
          className="button danger"
          disabled={typed !== workspace.slug || remove.isPending}
        >
          Delete workspace
        </button>
      </form>
      {remove.error ? <Failure error={remove.error} /> : null}
    </section>
  );
}

/** The workspace's name and slug, its sensitive paths, its webhooks and its deletion, for its owners and admins. */
export function Settings() {
  const { role } = useWorkspace();
  return (
    <main className="page">
      <div className="page-head">
        <div className="page-title">
          <h1>Settings</h1>
        </div>
      </div>
      <Rename />
      <Projects />
      <SensitivePaths />
      <Webhooks />
      {role === "owner" ? <Delete /> : null}
    </main>
  );
}
