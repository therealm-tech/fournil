import { type FormEvent, useId, useState } from "react";
import { useProjects } from "../api/queries";
import type { ProjectResponse } from "../api/types";
import {
  useAttachedRepositories,
  useCreateProject,
  useDeleteProject,
  useMakeDefaultProject,
  useRenameProject,
} from "../api/workspaces";
import { Confirm } from "../components/Confirm";
import { Eyebrow } from "../components/Eyebrow";
import { ModelFailure } from "../components/models";
import { Loaded } from "../components/states";

function NameForm({
  initial,
  submitLabel,
  pending,
  error,
  onSubmit,
  onCancel,
}: {
  initial: string;
  submitLabel: string;
  pending: boolean;
  error: unknown;
  onSubmit: (name: string) => void;
  onCancel: () => void;
}) {
  const id = useId();
  const [name, setName] = useState(initial);
  const submit = (event: FormEvent) => {
    event.preventDefault();
    onSubmit(name.trim());
  };
  return (
    <form className="stack-l" onSubmit={submit}>
      <div className="field">
        <label htmlFor={id}>Name</label>
        <input
          id={id}
          autoComplete="off"
          maxLength={80}
          required
          value={name}
          onChange={(event) => setName(event.target.value)}
        />
      </div>
      <span className="row">
        <button type="submit" className="button primary" disabled={pending || !name.trim()}>
          {submitLabel}
        </button>
        <button type="button" className="button" onClick={onCancel}>
          Cancel
        </button>
      </span>
      {error ? <ModelFailure error={error} /> : null}
    </form>
  );
}

function CreateProject({ onDone }: { onDone: () => void }) {
  const create = useCreateProject();
  return (
    <NameForm
      initial=""
      submitLabel="Create project"
      pending={create.isPending}
      error={create.error}
      onSubmit={(name) => create.mutate({ name }, { onSuccess: onDone })}
      onCancel={onDone}
    />
  );
}

function RenameProject({ project, onDone }: { project: ProjectResponse; onDone: () => void }) {
  const rename = useRenameProject(project.id);
  return (
    <NameForm
      initial={project.name}
      submitLabel="Save"
      pending={rename.isPending}
      error={rename.error}
      onSubmit={(name) => rename.mutate({ name }, { onSuccess: onDone })}
      onCancel={onDone}
    />
  );
}

function ProjectRow({ project, onRename }: { project: ProjectResponse; onRename: () => void }) {
  const makeDefault = useMakeDefaultProject();
  const remove = useDeleteProject();
  const attached = useAttachedRepositories().data;
  const error = makeDefault.error ?? remove.error;
  return (
    <tr>
      <th scope="row">
        {project.name} {project.isDefault ? <span className="badge">Default</span> : null}
        {error ? <ModelFailure error={error} /> : null}
      </th>
      <td className="num">
        {attached?.filter(({ projectIds }) => projectIds.includes(project.id)).length}
      </td>
      <td className="right">
        <span className="row">
          <button
            type="button"
            className="button small"
            aria-label={`Rename ${project.name}`}
            onClick={onRename}
          >
            Rename
          </button>
          {project.isDefault ? null : (
            <>
              <button
                type="button"
                className="button small"
                aria-label={`Make ${project.name} the default`}
                disabled={makeDefault.isPending}
                onClick={() => makeDefault.mutate(project.id)}
              >
                Make default
              </button>
              <Confirm
                label="Delete"
                question={`Delete ${project.name}?`}
                pending={remove.isPending}
                onConfirm={() => remove.mutate(project.id)}
              >
                <p className="meta">
                  Its repositories in no other project join the default one. Tickets not started
                  that depend on one they no longer share a project with go to a person.
                </p>
              </Confirm>
            </>
          )}
        </span>
      </td>
    </tr>
  );
}

type Editing = { project?: ProjectResponse } | undefined;

/** The workspace's projects, which its owners and admins create, rename and delete. */
export function Projects() {
  const projects = useProjects();
  const [editing, setEditing] = useState<Editing>(undefined);
  const done = () => setEditing(undefined);
  return (
    <main className="page">
      <div className="page-head">
        <div className="page-title">
          <Eyebrow />
          <h1>Projects</h1>
        </div>
        <button type="button" className="button primary" onClick={() => setEditing({})}>
          New project
        </button>
      </div>
      <Loaded query={projects}>
        {(list) => (
          <section className="section" aria-label="Projects">
            <div className="scroll">
              <table className="table">
                <thead>
                  <tr>
                    <th scope="col">Project</th>
                    <th scope="col" className="num">
                      Repositories
                    </th>
                    <th scope="col" className="right">
                      <span className="visually-hidden">Actions</span>
                    </th>
                  </tr>
                </thead>
                <tbody>
                  {list.map((project) => (
                    <ProjectRow
                      key={project.id}
                      project={project}
                      onRename={() => setEditing({ project })}
                    />
                  ))}
                </tbody>
              </table>
            </div>
          </section>
        )}
      </Loaded>
      {editing ? (
        <section className="box" aria-label={editing.project ? "Rename project" : "New project"}>
          <h2>{editing.project ? `Rename ${editing.project.name}` : "New project"}</h2>
          {editing.project ? (
            <RenameProject key={editing.project.id} project={editing.project} onDone={done} />
          ) : (
            <CreateProject onDone={done} />
          )}
        </section>
      ) : null}
    </main>
  );
}
