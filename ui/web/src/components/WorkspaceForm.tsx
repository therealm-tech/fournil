import { type FormEvent, type ReactNode, useId, useState } from "react";
import { ApiError } from "../api/client";
import type { CreateWorkspaceRequest } from "../api/types";
import { MAX_SLUG, SLUG_PATTERN, suggestSlug } from "../slug";
import { Failure } from "./states";

const MAX_NAME = 80;

function failure(error: unknown): ReactNode {
  if (error instanceof ApiError && error.kind === "slug-taken") {
    return <p className="error">This slug is taken. Choose another.</p>;
  }
  return <Failure error={error} />;
}

interface WorkspaceFormProps {
  /** The values to edit; without them, the slug follows the name until edited. */
  initial?: CreateWorkspaceRequest;
  slugHint: string;
  submitLabel: string;
  pending: boolean;
  error: unknown;
  onSubmit: (request: CreateWorkspaceRequest) => void;
}

/** A workspace's name and slug, to create it or to rename it. */
export function WorkspaceForm({
  initial,
  slugHint,
  submitLabel,
  pending,
  error,
  onSubmit,
}: WorkspaceFormProps) {
  const nameId = useId();
  const slugId = useId();
  const slugHintId = useId();
  const [name, setName] = useState(initial?.name ?? "");
  const [slug, setSlug] = useState(initial?.slug);
  const shownSlug = slug ?? suggestSlug(name);

  const submit = (event: FormEvent) => {
    event.preventDefault();
    onSubmit({ name: name.trim(), slug: shownSlug });
  };

  return (
    <form className="stack-l form" onSubmit={submit}>
      <div className="field">
        <label htmlFor={nameId}>Name</label>
        <input
          id={nameId}
          required
          maxLength={MAX_NAME}
          value={name}
          onChange={(event) => setName(event.target.value)}
        />
      </div>
      <div className="field">
        <label htmlFor={slugId}>Slug</label>
        <input
          id={slugId}
          className="mono"
          required
          maxLength={MAX_SLUG}
          pattern={SLUG_PATTERN}
          aria-describedby={slugHintId}
          value={shownSlug}
          onChange={(event) => setSlug(event.target.value)}
        />
        <span id={slugHintId} className="meta">
          {slugHint}
        </span>
      </div>
      {error ? failure(error) : null}
      <button type="submit" className="button primary more" disabled={pending}>
        {submitLabel}
      </button>
    </form>
  );
}
