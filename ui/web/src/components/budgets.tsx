import { type FormEvent, type ReactNode, useId, useState } from "react";
import { useCreateBudget, useUpdateBudget } from "../api/models";
import type { BudgetResponse } from "../api/types";
import { amount, type BudgetDraft, draftAmount } from "../models";
import { ModelFailure } from "./models";

/** The form's draft of a budget, blank for a new one. */
export function draftOf(budget: BudgetResponse | undefined): BudgetDraft {
  return {
    name: budget?.name ?? "",
    perTicket: draftAmount(budget?.perTicketUsd),
    perDay: draftAmount(budget?.perDayUsd),
  };
}

function Dollars({
  label,
  value,
  required,
  onChange,
}: {
  label: string;
  value: string;
  required: boolean;
  onChange: (value: string) => void;
}) {
  const id = useId();
  return (
    <div className="field fit">
      <label htmlFor={id}>{label}</label>
      <input
        id={id}
        type="number"
        inputMode="decimal"
        min={0}
        step="0.01"
        placeholder="None"
        required={required}
        value={value}
        onChange={(event) => onChange(event.target.value)}
      />
    </div>
  );
}

interface BudgetFormProps {
  /** The budget changed; a new one when absent. */
  budget?: BudgetResponse;
  initial: BudgetDraft;
  submitLabel: string;
  /** What else the form offers, beside its button. */
  actions: ReactNode;
  onSaved: (budget: BudgetResponse) => void;
}

/** A budget's name and amounts, one of them at least. */
export function BudgetForm({ budget, initial, submitLabel, actions, onSaved }: BudgetFormProps) {
  const create = useCreateBudget();
  const update = useUpdateBudget();
  const nameId = useId();
  const [draft, setDraft] = useState(initial);
  const mutation = budget ? update : create;

  const submit = (event: FormEvent) => {
    event.preventDefault();
    const request = {
      name: draft.name,
      perTicketUsd: amount(draft.perTicket),
      perDayUsd: amount(draft.perDay),
    };
    if (budget) update.mutate({ id: budget.id, request }, { onSuccess: onSaved });
    else create.mutate(request, { onSuccess: onSaved });
  };

  return (
    <form className="stack-l" onSubmit={submit}>
      <div className="filters">
        <div className="field">
          <label htmlFor={nameId}>Name</label>
          <input
            id={nameId}
            required
            maxLength={80}
            value={draft.name}
            onChange={(event) => setDraft({ ...draft, name: event.target.value })}
          />
        </div>
        <Dollars
          label="Per ticket ($)"
          value={draft.perTicket}
          required={draft.perDay.trim() === ""}
          onChange={(perTicket) => setDraft({ ...draft, perTicket })}
        />
        <Dollars
          label="Per day ($)"
          value={draft.perDay}
          required={draft.perTicket.trim() === ""}
          onChange={(perDay) => setDraft({ ...draft, perDay })}
        />
      </div>
      <p className="meta">
        The day is shared by all its profiles, and wins: once it is spent, none of their tickets
        goes on.
      </p>
      <span className="row">
        <button type="submit" className="button primary" disabled={mutation.isPending}>
          {submitLabel}
        </button>
        {actions}
      </span>
      {mutation.error ? <ModelFailure error={mutation.error} /> : null}
    </form>
  );
}
