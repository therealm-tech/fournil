import { type FormEvent, type ReactNode, useId, useState } from "react";
import {
  useCreateModelProvider,
  useDeleteModelProvider,
  useModelProviders,
  useUpdateModelProvider,
} from "../api/models";
import type { DeclaredModelRequest, ModelProviderKind, ModelProviderResponse } from "../api/types";
import { Confirm } from "../components/Confirm";
import { ModelFailure } from "../components/models";
import { Empty, Loaded } from "../components/states";
import { amount, draftAmount, KIND_LABELS } from "../models";

const KINDS: readonly ModelProviderKind[] = [
  "anthropicApiKey",
  "claudeSubscription",
  "openaiCompatible",
];

const CREDENTIAL_LABELS: Record<ModelProviderKind, string> = {
  anthropicApiKey: "API key",
  claudeSubscription: "Token",
  openaiCompatible: "API key (optional)",
};

function Field({
  label,
  hint,
  children,
}: {
  label: string;
  hint?: string;
  children: (id: string, describedBy: string | undefined) => ReactNode;
}) {
  const id = useId();
  const hintId = useId();
  return (
    <div className="field">
      <label htmlFor={id}>{label}</label>
      {children(id, hint ? hintId : undefined)}
      {hint ? (
        <span id={hintId} className="meta">
          {hint}
        </span>
      ) : null}
    </div>
  );
}

interface ModelDraft {
  id: string;
  input: string;
  output: string;
}

const NO_MODEL: ModelDraft = { id: "", input: "", output: "" };

function declared(models: readonly ModelDraft[]): DeclaredModelRequest[] {
  return models
    .filter((model) => model.id.trim() !== "")
    .map((model) => ({
      id: model.id.trim(),
      inputUsdPerMtok: amount(model.input),
      outputUsdPerMtok: amount(model.output),
    }));
}

function DeclaredModels({
  models,
  onChange,
}: {
  models: ModelDraft[];
  onChange: (models: ModelDraft[]) => void;
}) {
  const set = (index: number, field: keyof ModelDraft, value: string) =>
    onChange(models.map((model, at) => (at === index ? { ...model, [field]: value } : model)));
  const name = (index: number) => (index === 0 ? "" : ` ${index + 1}`);
  return (
    <fieldset className="stack-l">
      <legend>Models</legend>
      <p className="meta">Prices in $ per million tokens, optional. A budget needs them.</p>
      {models.map((model, index) => (
        // biome-ignore lint/suspicious/noArrayIndexKey: rows have no identity until typed
        <div key={index} className="filters">
          <Field label={`Model${name(index)}`}>
            {(id) => (
              <input
                id={id}
                className="mono"
                required={index === 0}
                value={model.id}
                onChange={(event) => set(index, "id", event.target.value)}
              />
            )}
          </Field>
          <Field label={`Input${name(index)}`}>
            {(id) => (
              <input
                id={id}
                type="number"
                min={0}
                step="0.01"
                value={model.input}
                onChange={(event) => set(index, "input", event.target.value)}
              />
            )}
          </Field>
          <Field label={`Output${name(index)}`}>
            {(id) => (
              <input
                id={id}
                type="number"
                min={0}
                step="0.01"
                value={model.output}
                onChange={(event) => set(index, "output", event.target.value)}
              />
            )}
          </Field>
          {models.length > 1 ? (
            <button
              type="button"
              className="button small"
              aria-label={`Remove ${model.id || `model${name(index)}`}`}
              onClick={() => onChange(models.filter((_, at) => at !== index))}
            >
              Remove
            </button>
          ) : null}
        </div>
      ))}
      <button
        type="button"
        className="button small"
        onClick={() => onChange([...models, NO_MODEL])}
      >
        Add a model
      </button>
    </fieldset>
  );
}

/** The form that adds a provider; without `onCancel`, it has no Cancel button. */
export function AddProvider({ onDone, onCancel }: { onDone?: () => void; onCancel?: () => void }) {
  const create = useCreateModelProvider();
  const [kind, setKind] = useState<ModelProviderKind>("anthropicApiKey");
  const [name, setName] = useState("");
  const [credential, setCredential] = useState("");
  const [baseUrl, setBaseUrl] = useState("");
  const [models, setModels] = useState<ModelDraft[]>([NO_MODEL]);
  const openai = kind === "openaiCompatible";

  const submit = (event: FormEvent) => {
    event.preventDefault();
    create.mutate(
      {
        name: name.trim(),
        kind,
        ...(credential ? { credential } : {}),
        ...(openai ? { baseUrl: baseUrl.trim(), models: declared(models) } : {}),
      },
      {
        onSuccess: () => {
          setCredential("");
          onDone?.();
        },
      },
    );
  };

  return (
    <form className="stack-l" onSubmit={submit}>
      <div className="row" role="radiogroup" aria-label="Kind">
        {KINDS.map((option) => (
          <label key={option} className="row">
            <input
              type="radio"
              name="kind"
              checked={kind === option}
              onChange={() => setKind(option)}
            />
            {KIND_LABELS[option]}
          </label>
        ))}
      </div>
      <Field label="Name" hint="Shown in the model pickers.">
        {(id, describedBy) => (
          <input
            id={id}
            required
            maxLength={80}
            aria-describedby={describedBy}
            value={name}
            onChange={(event) => setName(event.target.value)}
          />
        )}
      </Field>
      {openai ? (
        <Field label="Base URL" hint="https:// on a host the operator allows.">
          {(id, describedBy) => (
            <input
              id={id}
              type="url"
              required
              className="mono"
              placeholder="https://llm.example.com/v1"
              aria-describedby={describedBy}
              value={baseUrl}
              onChange={(event) => setBaseUrl(event.target.value)}
            />
          )}
        </Field>
      ) : null}
      <Field
        label={CREDENTIAL_LABELS[kind]}
        {...(kind === "claudeSubscription"
          ? {
              hint: "The agents of this workspace's runs can read this token, which draws on its owner's Claude subscription. A hosted service using one may go against Anthropic's terms.",
            }
          : {})}
      >
        {(id, describedBy) => (
          <input
            id={id}
            type="password"
            autoComplete="off"
            required={!openai}
            aria-describedby={describedBy}
            value={credential}
            onChange={(event) => setCredential(event.target.value)}
          />
        )}
      </Field>
      {openai ? <DeclaredModels models={models} onChange={setModels} /> : null}
      <span className="row">
        <button type="submit" className="button primary" disabled={create.isPending}>
          {create.isPending ? "Checking…" : "Add provider"}
        </button>
        {onCancel ? (
          <button type="button" className="button" onClick={onCancel}>
            Cancel
          </button>
        ) : null}
      </span>
      <p className="meta">
        Fournil lists the provider's models first, which costs nothing. The credential is encrypted
        and never shown again.
      </p>
      {create.error ? <ModelFailure error={create.error} /> : null}
    </form>
  );
}

function draftOf(model: ModelProviderResponse["models"][number]): ModelDraft {
  return {
    id: model.id,
    input: draftAmount(model.inputUsdPerMtok),
    output: draftAmount(model.outputUsdPerMtok),
  };
}

/** A provider's name and, for an endpoint, its base URL and declared models. */
function EditProvider({
  provider,
  onDone,
}: {
  provider: ModelProviderResponse;
  onDone: () => void;
}) {
  const update = useUpdateModelProvider(provider.id);
  const [name, setName] = useState(provider.name);
  const [baseUrl, setBaseUrl] = useState(provider.baseUrl ?? "");
  const [credential, setCredential] = useState("");
  const [models, setModels] = useState<ModelDraft[]>(() => provider.models.map(draftOf));
  const openai = provider.kind === "openaiCompatible";
  const movedTo = baseUrl.trim();
  const moved = openai && movedTo !== provider.baseUrl;
  const keyAgain = moved && provider.credentialStored;

  const submit = (event: FormEvent) => {
    event.preventDefault();
    update.mutate(
      {
        name: name.trim(),
        ...(moved ? { baseUrl: movedTo } : {}),
        ...(keyAgain ? { credential } : {}),
        ...(openai ? { models: declared(models) } : {}),
      },
      { onSuccess: onDone },
    );
  };

  return (
    <form className="stack-l" onSubmit={submit}>
      <Field label="Name">
        {(id) => (
          <input
            id={id}
            required
            maxLength={80}
            value={name}
            onChange={(event) => setName(event.target.value)}
          />
        )}
      </Field>
      {openai ? (
        <>
          <Field label="Base URL" hint="A new one is checked before it is saved.">
            {(id, describedBy) => (
              <input
                id={id}
                type="url"
                required
                className="mono"
                aria-describedby={describedBy}
                value={baseUrl}
                onChange={(event) => setBaseUrl(event.target.value)}
              />
            )}
          </Field>
          {keyAgain ? (
            <Field label="API key" hint="Needed again for a new base URL.">
              {(id, describedBy) => (
                <input
                  id={id}
                  type="password"
                  autoComplete="off"
                  required
                  aria-describedby={describedBy}
                  value={credential}
                  onChange={(event) => setCredential(event.target.value)}
                />
              )}
            </Field>
          ) : null}
          <DeclaredModels models={models} onChange={setModels} />
        </>
      ) : null}
      <span className="row">
        <button type="submit" className="button primary" disabled={update.isPending}>
          Save
        </button>
        <button type="button" className="button" onClick={onDone}>
          Cancel
        </button>
      </span>
      {update.error ? <ModelFailure error={update.error} /> : null}
    </form>
  );
}

function ReplaceCredential({ provider }: { provider: ModelProviderResponse }) {
  const update = useUpdateModelProvider(provider.id);
  const [open, setOpen] = useState(false);
  const [credential, setCredential] = useState("");
  const id = useId();
  if (!open) {
    return (
      <button type="button" className="button small" onClick={() => setOpen(true)}>
        Replace
      </button>
    );
  }
  const submit = (event: FormEvent) => {
    event.preventDefault();
    update.mutate(
      { credential },
      {
        onSuccess: () => {
          setCredential("");
          setOpen(false);
        },
      },
    );
  };
  return (
    <form className="stack" onSubmit={submit}>
      <label htmlFor={id}>New {CREDENTIAL_LABELS[provider.kind].replace(" (optional)", "")}</label>
      <input
        id={id}
        type="password"
        autoComplete="off"
        required
        value={credential}
        onChange={(event) => setCredential(event.target.value)}
      />
      <span className="row">
        <button type="submit" className="button small primary" disabled={update.isPending}>
          Save
        </button>
        <button type="button" className="button small" onClick={() => setOpen(false)}>
          Cancel
        </button>
      </span>
      {update.error ? <ModelFailure error={update.error} /> : null}
    </form>
  );
}

function ProviderRow({
  provider,
  onEdit,
}: {
  provider: ModelProviderResponse;
  onEdit: () => void;
}) {
  const remove = useDeleteModelProvider();
  return (
    <tr>
      <th scope="row">
        <span className="stack">
          {provider.name}
          <span className="meta">
            {KIND_LABELS[provider.kind]}
            {provider.baseUrl ? ` · ${provider.baseUrl}` : ""}
          </span>
        </span>
        {remove.error ? <ModelFailure error={remove.error} /> : null}
      </th>
      <td className="mono">
        {provider.kind === "openaiCompatible"
          ? provider.models.map((model) => model.id).join(", ")
          : "Anthropic's models"}
      </td>
      <td>
        <span className="stack">
          {provider.credentialStored ? "Stored" : "None"}
          <ReplaceCredential provider={provider} />
        </span>
      </td>
      <td className="right">
        <span className="row">
          <button type="button" className="button small" onClick={onEdit}>
            Edit
          </button>
          <Confirm
            label="Delete"
            question={`Delete ${provider.name}?`}
            pending={remove.isPending}
            onConfirm={() => remove.mutate(provider.id)}
          >
            <p className="meta">Its credential goes with it.</p>
          </Confirm>
        </span>
      </td>
    </tr>
  );
}

function ProviderList({
  providers,
  onEdit,
}: {
  providers: ModelProviderResponse[];
  onEdit: (provider: ModelProviderResponse) => void;
}) {
  if (providers.length === 0) return <Empty>No model providers. Agents need one to run.</Empty>;
  return (
    <section className="section" aria-label="Model providers">
      <div className="scroll">
        <table className="table">
          <thead>
            <tr>
              <th scope="col">Provider</th>
              <th scope="col">Models</th>
              <th scope="col">Credential</th>
              <th scope="col" className="right">
                <span className="visually-hidden">Actions</span>
              </th>
            </tr>
          </thead>
          <tbody>
            {providers.map((provider) => (
              <ProviderRow key={provider.id} provider={provider} onEdit={() => onEdit(provider)} />
            ))}
          </tbody>
        </table>
      </div>
    </section>
  );
}

type Editing = { kind: "new" } | { kind: "edit"; provider: ModelProviderResponse } | undefined;

/** The accounts agents call models with: owners and admins only. */
export function Providers() {
  const providers = useModelProviders();
  const [editing, setEditing] = useState<Editing>(undefined);
  const done = () => setEditing(undefined);
  return (
    <main className="page">
      <div className="page-head">
        <div className="page-title">
          <h1>Model providers</h1>
        </div>
      </div>
      {editing?.kind === "new" ? (
        <section className="box" aria-label="Add a provider">
          <h2>Add a provider</h2>
          <AddProvider onDone={done} onCancel={done} />
        </section>
      ) : editing?.kind === "edit" ? (
        <section className="box" aria-label="Edit provider">
          <h2>Edit {editing.provider.name}</h2>
          <EditProvider key={editing.provider.id} provider={editing.provider} onDone={done} />
        </section>
      ) : (
        <button
          type="button"
          className="button primary"
          onClick={() => setEditing({ kind: "new" })}
        >
          Add a provider
        </button>
      )}
      <Loaded query={providers}>
        {(list) => (
          <ProviderList
            providers={list}
            onEdit={(provider) => setEditing({ kind: "edit", provider })}
          />
        )}
      </Loaded>
    </main>
  );
}
