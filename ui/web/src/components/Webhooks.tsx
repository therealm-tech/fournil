import { type FormEvent, useId, useState } from "react";
import type { ChatKind, WebhookResponse } from "../api/types";
import { useCreateWebhook, useDeleteWebhook, useUpdateWebhook, useWebhooks } from "../api/webhooks";
import { Confirm } from "./Confirm";
import { ModelFailure } from "./models";
import { Empty, Loaded } from "./states";

const KINDS: readonly ChatKind[] = ["slack", "discord", "teams"];

const KIND_LABELS: Record<ChatKind, string> = {
  slack: "Slack",
  discord: "Discord",
  teams: "Teams",
};

/** A new webhook, or a change to `webhook`, whose kind stays and whose URL is never shown. */
function WebhookForm({ webhook, onDone }: { webhook?: WebhookResponse; onDone: () => void }) {
  const create = useCreateWebhook();
  const update = useUpdateWebhook(webhook?.id ?? "");
  const id = useId();
  const [kind, setKind] = useState<ChatKind>("slack");
  const [name, setName] = useState(webhook?.name ?? "");
  const [url, setUrl] = useState("");
  const { isPending, error } = webhook ? update : create;

  const submit = (event: FormEvent) => {
    event.preventDefault();
    const named = { name: name.trim() };
    const typed = url.trim();
    if (webhook) {
      update.mutate(typed ? { ...named, url: typed } : named, { onSuccess: onDone });
    } else {
      create.mutate({ ...named, kind, url: typed }, { onSuccess: onDone });
    }
  };

  return (
    <form className="stack-l form" onSubmit={submit}>
      {webhook ? null : (
        <div className="row" role="radiogroup" aria-label="Chat">
          {KINDS.map((option) => (
            <label key={option} className="row">
              <input
                type="radio"
                name={`${id}-kind`}
                checked={kind === option}
                onChange={() => setKind(option)}
              />
              {KIND_LABELS[option]}
            </label>
          ))}
        </div>
      )}
      <div className="field">
        <label htmlFor={`${id}-name`}>Name</label>
        <input
          id={`${id}-name`}
          required
          maxLength={80}
          value={name}
          onChange={(event) => setName(event.target.value)}
        />
      </div>
      <div className="field">
        <label htmlFor={`${id}-url`}>{webhook ? "New URL" : "URL"}</label>
        <input
          id={`${id}-url`}
          type="password"
          autoComplete="off"
          required={webhook === undefined}
          aria-describedby={`${id}-hint`}
          value={url}
          onChange={(event) => setUrl(event.target.value)}
        />
        <span id={`${id}-hint`} className="meta">
          {webhook ? "Leave empty to keep the current one. " : null}
          Fournil posts a first message there, then encrypts it and never shows it again.
        </span>
      </div>
      <span className="row">
        <button type="submit" className="button primary" disabled={isPending}>
          {webhook ? "Save" : "Add webhook"}
        </button>
        <button type="button" className="button" onClick={onDone}>
          Cancel
        </button>
      </span>
      {error ? <ModelFailure error={error} /> : null}
    </form>
  );
}

function WebhookRow({ webhook, onEdit }: { webhook: WebhookResponse; onEdit: () => void }) {
  const remove = useDeleteWebhook();
  return (
    <tr>
      <th scope="row">
        <span className="stack">
          {webhook.name}
          <span className="meta">{KIND_LABELS[webhook.kind]}</span>
          {webhook.failure ? (
            <span className="meta failing">Last message failed: {webhook.failure}</span>
          ) : null}
        </span>
        {remove.error ? <ModelFailure error={remove.error} /> : null}
      </th>
      <td className="right">
        <span className="row">
          <button type="button" className="button small" onClick={onEdit}>
            Edit
          </button>
          <Confirm
            label="Delete"
            question={`Delete ${webhook.name}?`}
            pending={remove.isPending}
            onConfirm={() => remove.mutate(webhook.id)}
          />
        </span>
      </td>
    </tr>
  );
}

function WebhookList({ webhooks }: { webhooks: WebhookResponse[] }) {
  const [adding, setAdding] = useState(false);
  const [editing, setEditing] = useState<string>();
  const edited = webhooks.find((webhook) => webhook.id === editing);
  if (edited) return <WebhookForm webhook={edited} onDone={() => setEditing(undefined)} />;
  if (adding) return <WebhookForm onDone={() => setAdding(false)} />;
  return (
    <div className="stack-l">
      {webhooks.length === 0 ? (
        <Empty>No webhooks.</Empty>
      ) : (
        <div className="scroll">
          <table className="table narrow">
            <thead>
              <tr>
                <th scope="col">Webhook</th>
                <th scope="col" className="right">
                  <span className="visually-hidden">Actions</span>
                </th>
              </tr>
            </thead>
            <tbody>
              {webhooks.map((webhook) => (
                <WebhookRow
                  key={webhook.id}
                  webhook={webhook}
                  onEdit={() => setEditing(webhook.id)}
                />
              ))}
            </tbody>
          </table>
        </div>
      )}
      <span className="row">
        <button type="button" className="button" onClick={() => setAdding(true)}>
          Add a webhook
        </button>
      </span>
    </div>
  );
}

/** The chats told of what needs a person in the workspace. */
export function Webhooks() {
  const webhooks = useWebhooks();
  return (
    <section className="section" aria-label="Webhooks">
      <h2>Webhooks</h2>
      <p>
        Fournil posts there when a ticket needs a person, a budget is spent, or a forge connection
        expires or fails.
      </p>
      <Loaded query={webhooks}>{(data) => <WebhookList webhooks={data} />}</Loaded>
    </section>
  );
}
