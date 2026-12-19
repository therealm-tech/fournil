/** The steps of the guide a workspace starts with, in order. */
export const SETUP_STEPS = [
  { id: "workspace", label: "Workspace" },
  { id: "forge", label: "Forge connection" },
  { id: "repository", label: "Repository" },
  { id: "provider", label: "Model provider" },
  { id: "models", label: "Default models" },
  { id: "budget", label: "Default budget" },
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
    <ol className="setup-steps" aria-label="Setup steps">
      {SETUP_STEPS.map((step, index) => (
        <li key={step.id} aria-current={step.id === current ? "step" : undefined}>
          <span className="num">{index + 1}</span> {step.label}
        </li>
      ))}
    </ol>
  );
}
