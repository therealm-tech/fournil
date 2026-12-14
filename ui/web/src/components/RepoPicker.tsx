import { useEffect, useId, useRef, useState } from "react";
import { useRepositories } from "../api/queries";
import { plural, repositoryText } from "../format";
import { RepositoryName } from "./repository";

const SHOWN = 8;

interface RepoPickerProps {
  projectName: string | undefined;
  selected: string[];
  onChange: (ids: string[]) => void;
}

function Chevron() {
  return (
    <svg
      width="12"
      height="12"
      viewBox="0 0 12 12"
      aria-hidden="true"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.6"
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      <path d="M2.5 4.5L6 8l3.5-3.5" />
    </svg>
  );
}

function Cross() {
  return (
    <svg
      width="10"
      height="10"
      viewBox="0 0 10 10"
      aria-hidden="true"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.6"
      strokeLinecap="round"
    >
      <path d="M2 2l6 6M8 2l-6 6" />
    </svg>
  );
}

/** Narrows a page to some of the project's repositories; none picked means all of them. */
export function RepoPicker({ projectName, selected, onChange }: RepoPickerProps) {
  const id = useId();
  const listId = `${id}-list`;
  const root = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const { data: repositories = [] } = useRepositories(projectName);

  useEffect(() => {
    if (!open) return;
    const close = (event: MouseEvent) => {
      if (!root.current?.contains(event.target as Node)) setOpen(false);
    };
    document.addEventListener("mousedown", close);
    return () => document.removeEventListener("mousedown", close);
  }, [open]);

  const needle = query.trim().toLowerCase();
  const matches = repositories.filter(
    (r) => !needle || `${r.forgeId} ${r.path}`.toLowerCase().includes(needle),
  );
  const toggle = (repositoryId: string) =>
    onChange(
      selected.includes(repositoryId)
        ? selected.filter((s) => s !== repositoryId)
        : [...selected, repositoryId],
    );

  let footer = `Type to search ${plural(repositories.length, "repository", "repositories")}`;
  if (needle) footer = plural(matches.length, "match", "matches");
  if (matches.length > SHOWN) footer += ` · showing ${SHOWN}`;

  const close = () => {
    setOpen(false);
    setQuery("");
  };

  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: Escape anywhere in the picker closes it
    <div
      className="picker"
      ref={root}
      onKeyDown={(event) => {
        if (event.key === "Escape") close();
      }}
    >
      <label className="picker-label" htmlFor={id}>
        Repositories
      </label>
      <div className="picker-box">
        {selected.map((repositoryId) => {
          const repository = repositories.find((r) => r.id === repositoryId);
          return (
            <button
              key={repositoryId}
              type="button"
              className="picker-chip"
              aria-label={`Remove ${repositoryText(repository, repositoryId)}`}
              onClick={() => toggle(repositoryId)}
            >
              <RepositoryName id={repositoryId} repository={repository} />
              <Cross />
            </button>
          );
        })}
        <input
          id={id}
          type="search"
          role="combobox"
          autoComplete="off"
          aria-controls={listId}
          aria-expanded={open}
          placeholder={selected.length > 0 ? "Add a repository" : "All repositories"}
          value={query}
          onChange={(event) => {
            setQuery(event.target.value);
            setOpen(true);
          }}
          onFocus={() => setOpen(true)}
        />
        <button
          type="button"
          className="icon-button"
          aria-label="Show repositories"
          aria-expanded={open}
          onClick={() => setOpen(!open)}
        >
          <Chevron />
        </button>
      </div>
      {open && (
        <fieldset id={listId} className="popover" aria-label="Repositories">
          {matches.slice(0, SHOWN).map((repository) => (
            <label key={repository.id} className="option">
              <input
                type="checkbox"
                checked={selected.includes(repository.id)}
                onChange={() => toggle(repository.id)}
              />
              <RepositoryName id={repository.id} repository={repository} full />
            </label>
          ))}
          <div className="popover-foot">
            <span className="meta">{footer}</span>
            <span className="row">
              <button type="button" className="button small" onClick={() => onChange([])}>
                Clear
              </button>
              <button type="button" className="button small primary" onClick={close}>
                Done
              </button>
            </span>
          </div>
        </fieldset>
      )}
    </div>
  );
}
