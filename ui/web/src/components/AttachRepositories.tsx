import { type FormEvent, useDeferredValue, useId, useState } from "react";
import { ApiError } from "../api/client";
import {
  isListing,
  REACHABLE_SHOWN,
  useForgeConnections,
  useReachableRepositories,
} from "../api/connections";
import type {
  ForgeConnectionResponse,
  ReachableRepositoryResponse,
  RepositoryUsage,
} from "../api/types";
import { useAttachRepositories } from "../api/workspaces";
import { plural } from "../format";
import { WorkspaceLink } from "../workspace";
import { ModelFailure } from "./models";
import { Empty, Loaded } from "./states";

const USAGES: readonly { id: RepositoryUsage; label: string; hint: string }[] = [
  { id: "managed", label: "Managed", hint: "Fournil works on its tickets." },
  { id: "context", label: "Context", hint: "Agents read it, and never write to it." },
];

/** The most repositories one request attaches. */
const MAX_ATTACHED = 100;

function AttachFailure({ error }: { error: unknown }) {
  if (error instanceof ApiError && error.kind === "held-elsewhere") {
    return (
      <p className="error" role="alert">
        Another workspace manages {error.detail ?? "one of them"}. Nothing was attached.
      </p>
    );
  }
  return <ModelFailure error={error} />;
}

/** Why the repository cannot be attached for `usage`; `undefined` when it can. */
function refusal(
  repository: ReachableRepositoryResponse,
  usage: RepositoryUsage,
): string | undefined {
  if (repository.attachedAs) return repository.attachedAs === "managed" ? "Managed" : "Context";
  if (usage === "context") return undefined;
  if (repository.managedElsewhere) return "Managed by another workspace";
  if (!repository.administered) return "The connection's account is no admin of it";
  return undefined;
}

function NothingReached({ connection }: { connection: ForgeConnectionResponse }) {
  return (
    <Empty>
      {connection.name} reaches no repository.{" "}
      {connection.installUrl ? <a href={connection.installUrl}>Install it on GitHub</a> : null}
    </Empty>
  );
}

function RepositoryChoices({
  connection,
  usage,
  selected,
  onChange,
}: {
  connection: ForgeConnectionResponse;
  usage: RepositoryUsage;
  selected: readonly string[];
  onChange: (paths: string[]) => void;
}) {
  const searchId = useId();
  const [search, setSearch] = useState("");
  const q = useDeferredValue(search.trim());
  const reachable = useReachableRepositories(connection, q);
  if (connection.unusableReason) {
    return (
      <Empty>
        {connection.name} is unusable.{" "}
        <WorkspaceLink to="/connections">Open Forge connections</WorkspaceLink>
      </Empty>
    );
  }
  if (isListing(connection)) {
    return (
      <p className="meta" role="status">
        Listing what {connection.name} reaches…
      </p>
    );
  }
  const toggle = (path: string) =>
    onChange(selected.includes(path) ? selected.filter((p) => p !== path) : [...selected, path]);
  return (
    <Loaded query={reachable}>
      {({ items, total }) =>
        total === 0 && q === "" ? (
          <NothingReached connection={connection} />
        ) : (
          <>
            <div className="field">
              <label htmlFor={searchId}>Search</label>
              <input
                id={searchId}
                type="search"
                autoComplete="off"
                value={search}
                onChange={(event) => setSearch(event.target.value)}
              />
            </div>
            <fieldset className="option-list" aria-label="Repositories">
              {items.map((repository) => {
                const why = refusal(repository, usage);
                return (
                  <label key={repository.path} className="option">
                    <input
                      type="checkbox"
                      disabled={why !== undefined}
                      checked={selected.includes(repository.path)}
                      onChange={() => toggle(repository.path)}
                    />
                    <span>{repository.path}</span>
                    {why ? <span className="meta">{why}</span> : null}
                  </label>
                );
              })}
              {items.length === 0 ? <span className="meta">No match.</span> : null}
            </fieldset>
            {total > REACHABLE_SHOWN ? (
              <p className="meta">
                {REACHABLE_SHOWN} of {total} shown. Search for the others.
              </p>
            ) : null}
          </>
        )
      }
    </Loaded>
  );
}

function UsagePicker({
  usage,
  onChange,
}: {
  usage: RepositoryUsage;
  onChange: (usage: RepositoryUsage) => void;
}) {
  return (
    <div className="row-l" role="radiogroup" aria-label="Use">
      {USAGES.map(({ id, label, hint }) => (
        <label key={id} className="row">
          <input type="radio" name="usage" checked={usage === id} onChange={() => onChange(id)} />
          {label} <span className="meta">{hint}</span>
        </label>
      ))}
    </div>
  );
}

interface AttachProps {
  /** What to attach them for; asked when absent. */
  usage?: RepositoryUsage;
  onDone: () => void;
  onCancel?: () => void;
}

function AttachForm({
  connections,
  usage: fixed,
  onDone,
  onCancel,
}: AttachProps & {
  connections: readonly [ForgeConnectionResponse, ...ForgeConnectionResponse[]];
}) {
  const attach = useAttachRepositories();
  const connectionId = useId();
  const [picked, setPicked] = useState<string>();
  const [asked, setAsked] = useState<RepositoryUsage>("managed");
  const [paths, setPaths] = useState<string[]>([]);
  const usage = fixed ?? asked;
  const connection = connections.find(({ id }) => id === picked) ?? connections[0];

  const submit = (event: FormEvent) => {
    event.preventDefault();
    attach.mutate({ connectionId: connection.id, usage, paths }, { onSuccess: onDone });
  };

  return (
    <form className="stack-l" onSubmit={submit}>
      {connections.length > 1 ? (
        <div className="field">
          <label htmlFor={connectionId}>Forge connection</label>
          <select
            id={connectionId}
            value={connection.id}
            onChange={(event) => {
              setPicked(event.target.value);
              setPaths([]);
            }}
          >
            {connections.map(({ id, name, url }) => (
              <option key={id} value={id}>
                {name} · {url.replace("https://", "")}
              </option>
            ))}
          </select>
        </div>
      ) : null}
      {fixed ? null : (
        <UsagePicker
          usage={usage}
          onChange={(next) => {
            setAsked(next);
            setPaths([]);
          }}
        />
      )}
      <RepositoryChoices
        key={connection.id}
        connection={connection}
        usage={usage}
        selected={paths}
        onChange={setPaths}
      />
      <span className="row">
        <button
          type="submit"
          className="button primary"
          disabled={attach.isPending || paths.length === 0 || paths.length > MAX_ATTACHED}
        >
          {paths.length === 0
            ? "Attach"
            : `Attach ${plural(paths.length, "repository", "repositories")}`}
        </button>
        {onCancel ? (
          <button type="button" className="button" onClick={onCancel}>
            Cancel
          </button>
        ) : null}
      </span>
      {paths.length > MAX_ATTACHED ? <p className="meta">At most {MAX_ATTACHED} at once.</p> : null}
      {attach.error ? <AttachFailure error={attach.error} /> : null}
    </form>
  );
}

/** Attaches repositories one of the workspace's forge connections reaches. */
export function AttachRepositories(props: AttachProps) {
  const connections = useForgeConnections();
  return (
    <Loaded query={connections}>
      {([first, ...others]) =>
        first === undefined ? (
          <Empty>
            No forge connection.{" "}
            <WorkspaceLink to="/connections">Add one in Forge connections</WorkspaceLink>
          </Empty>
        ) : (
          <AttachForm connections={[first, ...others]} {...props} />
        )
      }
    </Loaded>
  );
}
