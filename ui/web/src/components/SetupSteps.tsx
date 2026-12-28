/** The steps of the guide a workspace starts with, in order. */
export const SETUP_STEPS = [
  { id: "workspace", label: "Your workspace" },
  { id: "forge", label: "Connect a forge" },
  { id: "repository", label: "Attach a repository" },
  { id: "models", label: "Models" },
] as const;

export type SetupStep = (typeof SETUP_STEPS)[number]["id"];

export function isSetupStep(value: string | undefined): value is SetupStep {
  return SETUP_STEPS.some((step) => step.id === value);
}

/** The step after `step`, `undefined` after the last one. */
export function nextStep(step: SetupStep): SetupStep | undefined {
  const index = SETUP_STEPS.findIndex((candidate) => candidate.id === step);
  return SETUP_STEPS[index + 1]?.id;
}

export function SetupProgress({ current }: { current: SetupStep }) {
  return (
    <div className="stack">
      <ol className="setup-steps" aria-label="Setup steps">
        {SETUP_STEPS.map((step, index) => (
          <li key={step.id} aria-current={step.id === current ? "step" : undefined}>
            <span className="num">{index + 1}</span> {step.label}
          </li>
        ))}
      </ol>
      <p className="meta">Every step but the first can wait. Without models, no ticket starts.</p>
    </div>
  );
}
