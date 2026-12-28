import { type FormEvent, useId, useState } from "react";
import type { SensitivePathsResponse } from "../api/types";
import { useSensitivePaths, useUpdateSensitivePaths } from "../api/workspaces";
import { lines } from "../lines";
import { ModelFailure } from "./models";
import { Loaded } from "./states";

function Difference({ label, paths }: { label: string; paths: string[] }) {
  if (paths.length === 0) return null;
  return (
    <p className="meta">
      {label}: <span className="mono">{paths.join(", ")}</span>
    </p>
  );
}

function SensitivePathsForm({ saved }: { saved: SensitivePathsResponse }) {
  const update = useUpdateSensitivePaths();
  const id = useId();
  const [text, setText] = useState(saved.paths.join("\n"));
  const paths = lines(text);
  const missing = saved.instancePaths.filter((path) => !paths.includes(path));
  const unchanged = paths.join("\n") === saved.paths.join("\n");
  const added = paths.filter((path) => !saved.instancePaths.includes(path));

  const submit = (event: FormEvent) => {
    event.preventDefault();
    update.mutate({ paths });
  };

  return (
    <form className="stack-l form" onSubmit={submit}>
      <div className="field">
        <label htmlFor={id}>Globs, one per line</label>
        <textarea
          id={id}
          className="mono"
          rows={10}
          spellCheck={false}
          aria-describedby={`${id}-hint`}
          value={text}
          onChange={(event) => setText(event.target.value)}
        />
        <span id={`${id}-hint`} className="meta">
          A person merges what touches them. With none, Fournil may merge changes to CI and agent
          instructions.
        </span>
      </div>
      <Difference label="In the instance's list only" paths={missing} />
      <Difference label="In this workspace only" paths={added} />
      <span className="row">
        <button type="submit" className="button primary" disabled={unchanged || update.isPending}>
          Save
        </button>
        {missing.length + added.length > 0 ? (
          <button
            type="button"
            className="button"
            onClick={() => setText(saved.instancePaths.join("\n"))}
          >
            Use the instance's list
          </button>
        ) : null}
      </span>
      {update.error ? <ModelFailure error={update.error} /> : null}
    </form>
  );
}

/** The workspace's sensitive paths, and how they differ from what a new workspace starts with. */
export function SensitivePaths() {
  const saved = useSensitivePaths();
  return (
    <section className="section" aria-label="Sensitive paths">
      <h2>Sensitive paths</h2>
      <Loaded query={saved}>{(data) => <SensitivePathsForm saved={data} />}</Loaded>
    </section>
  );
}
