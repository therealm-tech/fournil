import { type FormEvent, type ReactNode, useId, useState } from "react";
import { Navigate, useNavigate } from "react-router";
import { useBudgets, useDefaults, useModelProviders, useSaveDefaults } from "../api/models";
import { useRepositoryCount, useSession } from "../api/queries";
import type { BudgetResponse, DefaultsResponse } from "../api/types";
import { AttachRepository } from "../components/AttachRepository";
import { BudgetForm, draftOf } from "../components/budgets";
import { areSet, DefaultModelFields, defaultsRequest, initialModels } from "../components/Defaults";
import { type Choice, ModelFailure, useChoices } from "../components/models";
import { FORGE_KIND_LABELS } from "../components/repository";
import {
  isSetupStep,
  nextStep,
  SETUP_STEPS,
  SetupProgress,
  type SetupStep,
} from "../components/SetupSteps";
import { Empty, Failure, Loaded, Loading } from "../components/states";
import { useFilters } from "../filters";
import { SUGGESTED_BUDGET, termsDraft } from "../models";
import { useWorkspace, workspaceHome } from "../workspace";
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
      Skip
    </button>
  );
}

function ForgeStep({ onNext }: StepProps) {
  const session = useSession();
  return (
    <Step
      step="forge"
      actions={
        <button type="button" className="button primary" onClick={onNext}>
          Next
        </button>
      }
    >
      <p>
        Your login identifies you. A forge connection gives Fournil its own rights on your
        repositories.
      </p>
      <Loaded query={session}>
        {({ forges }) =>
          forges.length === 0 ? (
            <Empty>No forge connected.</Empty>
          ) : (
            <ul className="plain-list stack" aria-label="Forges">
              {forges.map((forge) => (
                <li key={forge.id} className="row">
                  <span>{FORGE_KIND_LABELS[forge.kind]}</span>
                  <span className="meta mono">{forge.url}</span>
                </li>
              ))}
            </ul>
          )
        }
      </Loaded>
    </Step>
  );
}

/** Where someone who is no instance admin learns who attaches the workspace's repositories. */
function AskAnAdmin() {
  const { slug } = useWorkspace();
  return (
    <p>
      An instance admin attaches this workspace's repositories. Its slug:{" "}
      <code className="mono">{slug}</code>
    </p>
  );
}

function RepositoryStep({ onNext }: StepProps) {
  const { slug } = useWorkspace();
  const session = useSession();
  const held = useRepositoryCount();
  const admin = Boolean(session.data?.user?.instanceRole);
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
      {session.data === undefined ? (
        <Loading />
      ) : admin ? (
        <AttachRepository workspaceSlug={slug} />
      ) : (
        <AskAnAdmin />
      )}
    </Step>
  );
}

function ProviderStep({ onNext }: StepProps) {
  return (
    <Step step="provider" actions={<SkipButton onClick={onNext} />}>
      <AddProvider onDone={onNext} />
    </Step>
  );
}

/** Saves the models, and leaves the budget as it is: the next step sets it. */
function ModelsForm({
  current,
  choices,
  onNext,
  onFinish,
}: StepProps & { current: DefaultsResponse; choices: Choice[] }) {
  const save = useSaveDefaults();
  const [models, setModels] = useState(() => initialModels(current, choices));

  const submit = (event: FormEvent) => {
    event.preventDefault();
    const request = defaultsRequest(models, termsDraft(current));
    if (request) save.mutate(request, { onSuccess: onNext });
  };

  return (
    <form className="stack-l" onSubmit={submit}>
      <DefaultModelFields choices={choices} models={models} onChange={setModels} />
      <div className="row">
        <button type="submit" className="button primary" disabled={save.isPending}>
          Save
        </button>
        <SkipButton onClick={onFinish} />
      </div>
      {save.error ? <ModelFailure error={save.error} /> : null}
    </form>
  );
}

function ModelsStep(props: StepProps) {
  const defaults = useDefaults();
  const choices = useChoices();
  const loaded = defaults.data !== undefined && choices !== undefined;
  return (
    <Step
      step="models"
      actions={loaded && choices.length > 0 ? null : <SkipButton onClick={props.onFinish} />}
    >
      {defaults.error ? (
        <Failure error={defaults.error} />
      ) : !loaded ? (
        <Loading />
      ) : choices.length === 0 ? (
        <Empty>No model provider.</Empty>
      ) : (
        <ModelsForm current={defaults.data} choices={choices} {...props} />
      )}
    </Step>
  );
}

/** Gives the defaults a budget of their own, or changes the one they have. */
function DefaultBudgetForm({ current, onFinish }: StepProps & { current: DefaultsResponse }) {
  const save = useSaveDefaults();
  const budgets = useBudgets();
  const [created, setCreated] = useState<BudgetResponse>();
  const budget = created ?? budgets.data?.find(({ id }) => id === current.budget?.id);
  if (budgets.data === undefined) return <Loading />;

  const pick = (saved: BudgetResponse) => {
    setCreated(saved);
    const terms = { ...termsDraft(current), budgetId: saved.id };
    const request = defaultsRequest(initialModels(current, []), terms);
    if (request) save.mutate(request, { onSuccess: onFinish });
  };

  return (
    <div className="stack-l">
      <p className="meta">Without one, tickets spend without a limit.</p>
      <BudgetForm
        {...(budget ? { budget } : {})}
        initial={budget ? draftOf(budget) : SUGGESTED_BUDGET}
        submitLabel="Save and finish"
        actions={<SkipButton onClick={onFinish} />}
        onSaved={pick}
      />
      {save.error ? <ModelFailure error={save.error} /> : null}
    </div>
  );
}

function BudgetStep(props: StepProps) {
  const defaults = useDefaults();
  const set = defaults.data !== undefined && areSet(defaults.data);
  return (
    <Step step="budget" actions={set ? null : <SkipButton onClick={props.onFinish} />}>
      <Loaded query={defaults}>
        {(current) =>
          set ? (
            <DefaultBudgetForm current={current} {...props} />
          ) : (
            <Empty>No default models.</Empty>
          )
        }
      </Loaded>
    </Step>
  );
}

const STEPS: Record<Exclude<SetupStep, "workspace">, (props: StepProps) => ReactNode> = {
  forge: ForgeStep,
  repository: RepositoryStep,
  provider: ProviderStep,
  models: ModelsStep,
  budget: BudgetStep,
};

/**
 * Where an interrupted guide resumes: the first step whose thing the workspace lacks, or
 * `done`. The forge step holds nothing of the workspace's, so the guide resumes past it.
 */
function useFirstMissing(enabled: boolean): SetupStep | "done" | undefined {
  const held = useRepositoryCount();
  const providers = useModelProviders(enabled);
  const defaults = useDefaults();
  if (!enabled) return undefined;
  if (held.data === undefined || !providers.data || !defaults.data) return undefined;
  if (held.data === 0) return "repository";
  if (providers.data.length === 0) return "provider";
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
