import { type FormEvent, useId, useState } from "react";
import {
  useCreateProfile,
  useDefaults,
  useDeleteProfile,
  useProfiles,
  useUpdateProfile,
} from "../api/models";
import type { DefaultsResponse, ModelChoiceRequest, ProfileResponse } from "../api/types";
import { Confirm } from "../components/Confirm";
import { areSet, DefaultsForm } from "../components/Defaults";
import { Eyebrow } from "../components/Eyebrow";
import {
  type Choice,
  ModelFailure,
  ModelSelect,
  showChoice,
  TermsFields,
  Unpriced,
  unpricedModel,
  useChoices,
} from "../components/models";
import { Empty, Loaded, Loading } from "../components/states";
import { MODEL_ROLES, type ModelRole, ROLE_LABELS, termsDraft, termsRequest } from "../models";
import { WorkspaceLink } from "../workspace";

type ProfileModels = Partial<Record<ModelRole, ModelChoiceRequest>>;

const NAME = /^[a-z0-9][a-z0-9-]{0,39}$/;

function modelsOf(profile: ProfileResponse | undefined): ProfileModels {
  const models: ProfileModels = {};
  for (const role of MODEL_ROLES) {
    const choice = profile?.models[role];
    if (choice) models[role] = { providerId: choice.providerId, model: choice.model };
  }
  return models;
}

function DeleteProfile({ name, onDeleted }: { name: string; onDeleted: () => void }) {
  const remove = useDeleteProfile();
  return (
    <>
      <Confirm
        label="Delete"
        question={`Delete ${name}?`}
        pending={remove.isPending}
        onConfirm={() => remove.mutate(name, { onSuccess: onDeleted })}
      >
        <p className="meta">Tickets with its label go to a person.</p>
      </Confirm>
      {remove.error ? <ModelFailure error={remove.error} /> : null}
    </>
  );
}

interface ProfileFormProps {
  defaults: DefaultsResponse;
  choices: Choice[];
  /** The profile changed; a new one when absent. */
  profile?: ProfileResponse;
  onDone: () => void;
}

function ProfileForm({ defaults, choices, profile, onDone }: ProfileFormProps) {
  const create = useCreateProfile();
  const update = useUpdateProfile(profile?.name ?? "");
  const nameId = useId();
  const nameHint = useId();
  const [name, setName] = useState("");
  const [models, setModels] = useState(() => modelsOf(profile));
  const [terms, setTerms] = useState(() => termsDraft(profile));
  const mutation = profile ? update : create;
  const unpriced = terms.budgetId
    ? unpricedModel(
        MODEL_ROLES.map((role) => models[role] ?? defaults.models[role]),
        choices,
      )
    : undefined;

  const submit = (event: FormEvent) => {
    event.preventDefault();
    const request = {
      models: { specCheck: models.specCheck, author: models.author, reviewer: models.reviewer },
      ...termsRequest(terms),
    };
    if (profile) update.mutate(request, { onSuccess: onDone });
    else create.mutate({ name, ...request }, { onSuccess: onDone });
  };

  return (
    <form className="stack-l" onSubmit={submit}>
      {profile ? null : (
        <div className="field">
          <label htmlFor={nameId}>Name</label>
          <input
            id={nameId}
            className="mono"
            required
            maxLength={40}
            pattern={NAME.source}
            aria-describedby={nameHint}
            value={name}
            onChange={(event) => setName(event.target.value)}
          />
          <span id={nameHint} className="meta">
            Label <span className="mono">fournil::profile::{name || "<name>"}</span>. Fixed once
            created.
          </span>
        </div>
      )}
      <div className="filters">
        {MODEL_ROLES.map((role) => {
          const fallback = defaults.models[role];
          return (
            <ModelSelect
              key={role}
              label={ROLE_LABELS[role]}
              choices={choices}
              value={models[role]}
              followsDefault={`Default${fallback ? ` · ${fallback.model}` : ""}`}
              onChange={(choice) => setModels({ ...models, [role]: choice })}
            />
          );
        })}
      </div>
      <TermsFields draft={terms} onChange={setTerms} />
      {unpriced ? <Unpriced model={unpriced} /> : null}
      <span className="row">
        <button
          type="submit"
          className="button primary"
          disabled={mutation.isPending || unpriced !== undefined}
        >
          {profile ? "Save" : "Create profile"}
        </button>
        <button type="button" className="button" onClick={onDone}>
          Cancel
        </button>
        {profile ? <DeleteProfile name={profile.name} onDeleted={onDone} /> : null}
      </span>
      {mutation.error ? <ModelFailure error={mutation.error} /> : null}
    </form>
  );
}

function ProfileRow({
  profile,
  defaults,
  onEdit,
}: {
  profile: ProfileResponse;
  defaults: DefaultsResponse;
  onEdit: () => void;
}) {
  return (
    <tr>
      <th scope="row">
        <span className="stack">
          {profile.name}
          <span className="meta mono">{profile.label}</span>
        </span>
      </th>
      {MODEL_ROLES.map((role) => {
        const choice = profile.models[role] ?? defaults.models[role];
        return (
          <td key={role}>
            <span className="stack">
              <span className="mono" title={choice ? showChoice(choice) : undefined}>
                {choice?.model}
              </span>
              {profile.models[role] ? null : <span className="meta">default</span>}
            </span>
          </td>
        );
      })}
      <td>
        {profile.budget ? (
          <WorkspaceLink to="/budget">{profile.budget.name}</WorkspaceLink>
        ) : (
          "Unlimited"
        )}
      </td>
      <td className="right">
        <button
          type="button"
          className="button small"
          aria-label={`Edit ${profile.name}`}
          onClick={onEdit}
        >
          Edit
        </button>
      </td>
    </tr>
  );
}

function ProfileList({
  profiles,
  defaults,
  onEdit,
}: {
  profiles: ProfileResponse[];
  defaults: DefaultsResponse;
  onEdit: (profile: ProfileResponse) => void;
}) {
  if (profiles.length === 0) return <Empty>No profiles. Every ticket runs on the defaults.</Empty>;
  return (
    <section className="section" aria-label="Profiles">
      <div className="scroll">
        <table className="table">
          <thead>
            <tr>
              <th scope="col">Profile</th>
              {MODEL_ROLES.map((role) => (
                <th key={role} scope="col">
                  {ROLE_LABELS[role]}
                </th>
              ))}
              <th scope="col">Budget</th>
              <th scope="col" className="right">
                <span className="visually-hidden">Actions</span>
              </th>
            </tr>
          </thead>
          <tbody>
            {profiles.map((profile) => (
              <ProfileRow
                key={profile.name}
                profile={profile}
                defaults={defaults}
                onEdit={() => onEdit(profile)}
              />
            ))}
          </tbody>
        </table>
      </div>
    </section>
  );
}

type Editing = { kind: "new" } | { kind: "edit"; profile: ProfileResponse } | undefined;

function ProfilesOf({ defaults, choices }: { defaults: DefaultsResponse; choices: Choice[] }) {
  const profiles = useProfiles();
  const [editing, setEditing] = useState<Editing>(undefined);
  if (!areSet(defaults)) {
    return <Empty>A profile changes the workspace defaults: save them first.</Empty>;
  }
  return (
    <>
      <div className="section-head">
        <h2>
          Profiles{" "}
          <span className="meta">Other models or budget, for the tickets with their label</span>
        </h2>
        <button type="button" className="button" onClick={() => setEditing({ kind: "new" })}>
          New profile
        </button>
      </div>
      <Loaded query={profiles}>
        {(list) => (
          <ProfileList
            profiles={list}
            defaults={defaults}
            onEdit={(profile) => setEditing({ kind: "edit", profile })}
          />
        )}
      </Loaded>
      {editing ? (
        <section
          className="box"
          aria-label={editing.kind === "new" ? "New profile" : "Edit profile"}
        >
          <h2>
            {editing.kind === "new" ? (
              "New profile"
            ) : (
              <>
                Edit {editing.profile.name}{" "}
                <span className="meta">
                  Label <span className="mono">{editing.profile.label}</span>
                </span>
              </>
            )}
          </h2>
          <ProfileForm
            key={editing.kind === "new" ? "" : editing.profile.name}
            defaults={defaults}
            choices={choices}
            {...(editing.kind === "edit" ? { profile: editing.profile } : {})}
            onDone={() => setEditing(undefined)}
          />
        </section>
      ) : null}
    </>
  );
}

function Workspace({ defaults }: { defaults: DefaultsResponse }) {
  const choices = useChoices();
  if (choices === undefined) return <Loading />;
  if (choices.length === 0) {
    return (
      <Empty>
        No models to choose from.{" "}
        <WorkspaceLink to="/providers">Add a model provider</WorkspaceLink>
      </Empty>
    );
  }
  return (
    <>
      <section className="box" aria-label="Workspace defaults">
        <h2>
          Workspace defaults <span className="meta">Every ticket without a profile label</span>
        </h2>
        <DefaultsForm current={defaults} choices={choices} />
      </section>
      <ProfilesOf defaults={defaults} choices={choices} />
    </>
  );
}

/** The workspace defaults, and the profiles a ticket takes by label instead. */
export function Profiles() {
  const defaults = useDefaults();
  return (
    <main className="page">
      <div className="page-head">
        <div className="page-title">
          <Eyebrow project={undefined} />
          <h1>Profiles</h1>
        </div>
      </div>
      <Loaded query={defaults}>{(current) => <Workspace defaults={current} />}</Loaded>
    </main>
  );
}
