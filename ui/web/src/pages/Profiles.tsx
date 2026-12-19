import { type FormEvent, useId, useState } from "react";
import {
  useCreateProfile,
  useDefaults,
  useDeleteProfile,
  useProfiles,
  useUpdateProfile,
} from "../api/models";
import type {
  BudgetRequest,
  DefaultsResponse,
  ModelChoiceRequest,
  ProfileResponse,
} from "../api/types";
import { Confirm } from "../components/Confirm";
import { budgetDraft, DefaultsForm } from "../components/Defaults";
import {
  BudgetFields,
  type Choice,
  ModelFailure,
  ModelSelect,
  showChoice,
  useChoices,
} from "../components/models";
import { Empty, Loaded, Loading } from "../components/states";
import {
  amount,
  type BudgetDraft,
  PROFILE_ROLES,
  type ProfileRole,
  ROLE_LABELS,
  showAmount,
} from "../models";
import { WorkspaceLink } from "../workspace";

type ProfileModels = Partial<Record<ProfileRole, ModelChoiceRequest>>;

const NAME = /^[a-z0-9][a-z0-9-]{0,39}$/;

function budgetRequest(draft: BudgetDraft): BudgetRequest {
  return {
    unit: draft.unit,
    perTicket: Number(draft.perTicket),
    attempts: Number(draft.attempts),
    perDay: amount(draft.perDay),
    perMilestone: amount(draft.perMilestone),
  };
}

function modelsOf(profile: ProfileResponse | undefined): ProfileModels {
  const models: ProfileModels = {};
  for (const role of PROFILE_ROLES) {
    const choice = profile?.models[role];
    if (choice) models[role] = { providerId: choice.providerId, model: choice.model };
  }
  return models;
}

function budgetSummary(profile: ProfileResponse): string {
  const { unit, perTicket, attempts, perDay } = profile.budget;
  const daily =
    perDay === null || perDay === undefined ? "" : ` · ${showAmount(unit, perDay)} a day`;
  return `${showAmount(unit, perTicket)} a ticket · ${attempts} attempts${daily}`;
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
  const [budget, setBudget] = useState(() => budgetDraft(profile?.budget ?? defaults.budget));
  const mutation = profile ? update : create;

  const submit = (event: FormEvent) => {
    event.preventDefault();
    const request = {
      models: { specCheck: models.specCheck, author: models.author, reviewer: models.reviewer },
      budget: budgetRequest(budget),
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
      <fieldset className="stack-l">
        <legend>Models</legend>
        <div className="filters">
          {PROFILE_ROLES.map((role) => {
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
      </fieldset>
      <BudgetFields draft={budget} onChange={setBudget} />
      <span className="row">
        <button type="submit" className="button primary" disabled={mutation.isPending}>
          {profile ? "Save" : "Create profile"}
        </button>
        <button type="button" className="button" onClick={onDone}>
          Cancel
        </button>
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
  const remove = useDeleteProfile();
  return (
    <tr>
      <th scope="row">
        <span className="stack">
          {profile.name}
          <span className="meta mono">{profile.label}</span>
        </span>
        {remove.error ? <ModelFailure error={remove.error} /> : null}
      </th>
      {PROFILE_ROLES.map((role) => {
        const choice = profile.models[role];
        const fallback = defaults.models[role];
        return (
          <td key={role}>
            {choice ? (
              showChoice(choice)
            ) : (
              <>
                <span className="meta">default</span> {fallback?.model ?? ""}
              </>
            )}
          </td>
        );
      })}
      <td>{budgetSummary(profile)}</td>
      <td className="right">
        <span className="row">
          <button type="button" className="button small" onClick={onEdit}>
            Edit
          </button>
          <Confirm
            label="Delete"
            question={`Delete ${profile.name}?`}
            pending={remove.isPending}
            onConfirm={() => remove.mutate(profile.name)}
          >
            <p className="meta">Tickets with its label go to a person.</p>
          </Confirm>
        </span>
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
              {PROFILE_ROLES.map((role) => (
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
  if (!defaults.budget) {
    return <Empty>A profile changes the workspace defaults: save them first.</Empty>;
  }
  return (
    <>
      {editing ? (
        <section
          className="box"
          aria-label={editing.kind === "new" ? "New profile" : "Edit profile"}
        >
          <h2>{editing.kind === "new" ? "New profile" : `Edit ${editing.profile.name}`}</h2>
          <ProfileForm
            key={editing.kind === "new" ? "" : editing.profile.name}
            defaults={defaults}
            choices={choices}
            {...(editing.kind === "edit" ? { profile: editing.profile } : {})}
            onDone={() => setEditing(undefined)}
          />
        </section>
      ) : (
        <button
          type="button"
          className="button primary"
          onClick={() => setEditing({ kind: "new" })}
        >
          New profile
        </button>
      )}
      <Loaded query={profiles}>
        {(list) => (
          <ProfileList
            profiles={list}
            defaults={defaults}
            onEdit={(profile) => setEditing({ kind: "edit", profile })}
          />
        )}
      </Loaded>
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
        <h2>Workspace defaults</h2>
        <p className="meta">Every ticket, unless a profile changes a role.</p>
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
          <h1>Profiles</h1>
        </div>
      </div>
      <p className="meta">
        Each role runs with a model of a provider. A profile changes some roles and has its own
        budget, for the tickets that carry its label.
      </p>
      <Loaded query={defaults}>{(current) => <Workspace defaults={current} />}</Loaded>
    </main>
  );
}
