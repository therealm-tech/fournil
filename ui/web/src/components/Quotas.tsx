import { type FormEvent, useId, useState } from "react";
import {
  useDefaultQuotas,
  useDeleteQuotaException,
  useQuotaExceptions,
  useSetQuotaException,
  useUsers,
} from "../api/accounts";
import type { DefaultQuotasResponse, QuotaExceptionResponse, UserResponse } from "../api/types";
import { amount, draftAmount } from "../models";
import { Failure, Loaded } from "./states";

function Limit({
  label,
  value,
  fallback,
  max,
  onChange,
}: {
  label: string;
  value: string;
  fallback: number;
  max: number;
  onChange: (value: string) => void;
}) {
  const id = useId();
  return (
    <div className="field fit">
      <label htmlFor={id}>{label}</label>
      <input
        id={id}
        type="number"
        inputMode="numeric"
        min={1}
        max={max}
        placeholder={String(fallback)}
        value={value}
        onChange={(event) => onChange(event.target.value)}
      />
    </div>
  );
}

interface QuotaFormProps {
  user: UserResponse;
  exception: QuotaExceptionResponse | undefined;
  defaults: DefaultQuotasResponse;
  onDone: () => void;
}

/** A user's exception: a field left empty follows the instance's quota. */
function QuotaForm({ user, exception, defaults, onDone }: QuotaFormProps) {
  const set = useSetQuotaException();
  const remove = useDeleteQuotaException();
  const [runs, setRuns] = useState(draftAmount(exception?.concurrentRuns));
  const [minutes, setMinutes] = useState(draftAmount(exception?.runMinutes));
  const error = set.error ?? remove.error;

  const submit = (event: FormEvent) => {
    event.preventDefault();
    const request = { concurrentRuns: amount(runs), runMinutes: amount(minutes) };
    if (request.concurrentRuns === null && request.runMinutes === null) {
      remove.mutate(user.id, { onSuccess: onDone });
    } else {
      set.mutate({ userId: user.id, request }, { onSuccess: onDone });
    }
  };

  return (
    <form className="stack-l" aria-label={`Quotas of ${user.email}`} onSubmit={submit}>
      <h3>{user.email}</h3>
      <div className="filters">
        <Limit
          label="Runs at once"
          value={runs}
          fallback={defaults.concurrentRuns}
          max={10_000}
          onChange={setRuns}
        />
        <Limit
          label="Longest run (minutes)"
          value={minutes}
          fallback={defaults.runMinutes}
          max={525_600}
          onChange={setMinutes}
        />
      </div>
      <p className="meta">Empty follows the instance.</p>
      <span className="row">
        <button
          type="submit"
          className="button primary small"
          disabled={set.isPending || remove.isPending}
        >
          Save
        </button>
        <button type="button" className="button small" onClick={onDone}>
          Cancel
        </button>
      </span>
      {error ? <Failure error={error} /> : null}
    </form>
  );
}

function Value({
  exception,
  fallback,
  unit = "",
}: {
  exception: number | null | undefined;
  fallback: number;
  unit?: string;
}) {
  if (exception === null || exception === undefined) {
    return (
      <span className="meta">
        {fallback}
        {unit}
      </span>
    );
  }
  return (
    <>
      {exception}
      {unit} <span className="badge ember">Exception</span>
    </>
  );
}

/** What each account may use over all the workspaces it created. */
export function Quotas() {
  const users = useUsers();
  const defaults = useDefaultQuotas();
  const exceptions = useQuotaExceptions();
  const [editing, setEditing] = useState<string>();
  return (
    <section className="section stack" aria-label="Quotas">
      <h2>Quotas</h2>
      <p className="meta">Over all the workspaces the account created.</p>
      <Loaded query={defaults}>
        {(instance) => (
          <Loaded query={exceptions}>
            {(set) => (
              <Loaded query={users}>
                {(accounts) => {
                  const edited = accounts.find((user) => user.id === editing);
                  const of = (user: UserResponse) => set.find((e) => e.userId === user.id);
                  return (
                    <>
                      <div className="scroll">
                        <table className="table">
                          <thead>
                            <tr>
                              <th scope="col">Email</th>
                              <th scope="col">Runs at once</th>
                              <th scope="col">Longest run</th>
                              <th scope="col" className="right">
                                <span className="visually-hidden">Actions</span>
                              </th>
                            </tr>
                          </thead>
                          <tbody>
                            {accounts.map((user) => (
                              <tr key={user.id}>
                                <th scope="row">{user.email}</th>
                                <td>
                                  <Value
                                    exception={of(user)?.concurrentRuns}
                                    fallback={instance.concurrentRuns}
                                  />
                                </td>
                                <td>
                                  <Value
                                    exception={of(user)?.runMinutes}
                                    fallback={instance.runMinutes}
                                    unit=" min"
                                  />
                                </td>
                                <td className="right">
                                  <button
                                    type="button"
                                    className="button small"
                                    onClick={() => setEditing(user.id)}
                                  >
                                    Edit
                                  </button>
                                </td>
                              </tr>
                            ))}
                          </tbody>
                        </table>
                      </div>
                      {edited ? (
                        <QuotaForm
                          key={edited.id}
                          user={edited}
                          exception={of(edited)}
                          defaults={instance}
                          onDone={() => setEditing(undefined)}
                        />
                      ) : null}
                    </>
                  );
                }}
              </Loaded>
            )}
          </Loaded>
        )}
      </Loaded>
    </section>
  );
}
