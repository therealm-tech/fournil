import { type FormEvent, type ReactNode, useId, useState } from "react";
import { Navigate, useNavigate } from "react-router";
import { useForgeConnections } from "../api/connections";
import { useDefaults, useModelProviders, useSaveDefaults } from "../api/models";
import { useFirstRepository, useRepositoryCount } from "../api/queries";
import type { DefaultsResponse } from "../api/types";
import { AttachRepositories } from "../components/AttachRepositories";
import { areSet, DefaultModelFields, defaultsRequest, initialModels } from "../components/Defaults";
import { type Choice, ModelFailure, useChoices } from "../components/models";
import {
  isSetupStep,
  nextStep,
  SETUP_STEPS,
  SetupProgress,
  type SetupStep,
} from "../components/SetupSteps";
import { Empty, Failure, Loaded, Loading } from "../components/states";
import { useFilters } from "../filters";
import { termsDraft } from "../models";
import { useWorkspace, WorkspaceLink, workspaceHome } from "../workspace";
import { AddConnection, CONNECTION_KIND_LABELS, ConnectionHealth } from "./Connections";
import { AddProvider } from "./Providers";

interface StepProps {
  /** Moves on to the next step, or ends the guide. */
  onNext: () => void;
  /** Ends the guide, leaving the rest as it is. */
  onFinish: () => void;
}

function Step({
  step,
  actions,
  children,
}: {
  step: SetupStep;
  actions: ReactNode;
  children: ReactNode;
}) {
  const headingId = useId();
  const label = SETUP_STEPS.find((candidate) => candidate.id === step)?.label;
  return (
    <section className="box setup-step" aria-labelledby={headingId}>
      <h2 id={headingId}>{label}</h2>
      {children}
      {actions ? <div className="row">{actions}</div> : null}
    </section>
  );
}

function SkipButton({ onClick }: { onClick: () => void }) {
  return (
    <button type="button" className="button" onClick={onClick}>
      Skip for now
    </button>
  );
}

function ForgeStep({ onNext }: StepProps) {
  const connections = useForgeConnections();
  const [adding, setAdding] = useState(false);
  const none = connections.data?.length === 0;
  return (
    <Step
      step="forge"
      actions={
        adding ? null : none ? (
          <SkipButton onClick={onNext} />
        ) : (
          <button type="button" className="button primary" onClick={onNext}>
            Next
          </button>
        )
      }
    >
      <p>
        Your login identifies you. A forge connection gives Fournil its own rights on your
        repositories.
      </p>
      <Loaded query={connections}>
        {(list) => (
          <>
            {list.length > 0 ? (
              <ul className="plain-list stack" aria-label="Forge connections">
                {list.map((connection) => (
                  <li key={connection.id} className="row">
                    <span>{connection.name}</span>
                    <span className="meta">{CONNECTION_KIND_LABELS[connection.kind]}</span>
                    <ConnectionHealth connection={connection} />
                  </li>
                ))}
              </ul>
            ) : null}
            {adding ? (
              <AddConnection onDone={() => setAdding(false)} />
            ) : (
              <button
                type="button"
                className={list.length > 0 ? "button" : "button primary"}
                onClick={() => setAdding(true)}
              >
                Add a connection
              </button>
            )}
          </>
        )}
      </Loaded>
    </Step>
  );
}

function RepositoryStep({ onNext }: StepProps) {
  const held = useRepositoryCount();
  return (
    <Step
      step="repository"
      actions={
        held.data ? (
          <button type="button" className="button primary" onClick={onNext}>
            Next
          </button>
        ) : (
          <SkipButton onClick={onNext} />
        )
      }
    >
      <AttachRepositories usage="managed" onDone={onNext} />
    </Step>
  );
}

/** Saves the default models, and leaves their budget as it is. */
function ModelsForm({
  current,
  choices,
  onFinish,
}: StepProps & { current: DefaultsResponse; choices: Choice[] }) {
  const save = useSaveDefaults();
  const [models, setModels] = useState(() => initialModels(current, choices));

  const submit = (event: FormEvent) => {
    event.preventDefault();
    const request = defaultsRequest(models, termsDraft(current));
    if (request) save.mutate(request, { onSuccess: onFinish });
  };

  return (
    <form className="stack-l" onSubmit={submit}>
      <DefaultModelFields choices={choices} models={models} onChange={setModels} />
      {current.budget ? null : (
        <p className="meta">
          Budget: unlimited. You can create one later in Budgets, then pick it in Profiles.
        </p>
      )}
      <div className="row">
        <SkipButton onClick={onFinish} />
        <button type="submit" className="button primary" disabled={save.isPending}>
          Save and finish
        </button>
      </div>
      {save.error ? <ModelFailure error={save.error} /> : null}
    </form>
  );
}

function FirstTicket() {
  const repository = useFirstRepository();
  return (
    <section className="box setup-step" aria-label="Your first ticket">
      <h2>Then, your first ticket</h2>
      <p>
        Put the label <span className="mono">fournil::ready</span> on an issue of{" "}
        {repository.data ? (
          <span className="mono">{repository.data.path}</span>
        ) : (
          "a repository of this workspace"
        )}
        . Fournil takes it from there.
      </p>
    </section>
  );
}

function ModelsStep(props: StepProps) {
  const defaults = useDefaults();
  const providers = useModelProviders();
  const choices = useChoices();
  const loaded = defaults.data !== undefined && choices !== undefined;
  return (
    <>
      <Step
        step="models"
        actions={loaded && choices.length > 0 ? null : <SkipButton onClick={props.onFinish} />}
      >
        <p>
          Add a model provider, then pick the model each role runs with. Profiles can come later.
        </p>
        {defaults.error ? (
          <Failure error={defaults.error} />
        ) : !loaded ? (
          <Loading />
        ) : providers.data?.length === 0 ? (
          <AddProvider />
        ) : choices.length === 0 ? (
          <Empty>
            No provider offers a model. Check them in{" "}
            <WorkspaceLink to="/providers">Model providers</WorkspaceLink>.
          </Empty>
        ) : (
          <ModelsForm current={defaults.data} choices={choices} {...props} />
        )}
      </Step>
      <FirstTicket />
    </>
  );
}

const STEPS: Record<Exclude<SetupStep, "workspace">, (props: StepProps) => ReactNode> = {
  forge: ForgeStep,
  repository: RepositoryStep,
  models: ModelsStep,
};

/** Where an interrupted guide resumes: the first step whose thing the workspace lacks, or `done`. */
function useFirstMissing(enabled: boolean): SetupStep | "done" | undefined {
  const connections = useForgeConnections(enabled);
  const held = useRepositoryCount();
  const defaults = useDefaults();
  if (!enabled) return undefined;
  if (!connections.data || held.data === undefined || !defaults.data) return undefined;
  if (connections.data.length === 0) return "forge";
  if (held.data === 0) return "repository";
  if (!areSet(defaults.data)) return "models";
  return "done";
}

/** The guide's steps after the workspace's creation, each but the first skippable. */
export function Setup() {
  const workspace = useWorkspace();
  const { get, set } = useFilters();
  const navigate = useNavigate();
  const asked = get("step");
  const named = isSetupStep(asked) && asked !== "workspace" ? asked : undefined;
  const resumed = useFirstMissing(named === undefined);
  const step = named ?? resumed;
  const home = workspaceHome(workspace.slug);
  const onFinish = () => void navigate(home);
  const onNext = () => {
    const next = step && step !== "done" ? nextStep(step) : undefined;
    if (next) set({ step: next });
    else onFinish();
  };

  if (step === "done") return <Navigate replace to={home} />;
  const Current = step && step !== "workspace" ? STEPS[step] : undefined;
  return (
    <main className="page">
      <div className="page-head">
        <div className="page-title">
          <h1>Set up {workspace.name}</h1>
        </div>
      </div>
      {step === undefined || Current === undefined ? (
        <Loading />
      ) : (
        <div className="setup">
          <SetupProgress current={step} />
          <Current onNext={onNext} onFinish={onFinish} />
        </div>
      )}
    </main>
  );
}
