import { type FormEvent, Fragment, type ReactNode, useId, useState } from "react";
import { useNavigate } from "react-router";
import { ApiError } from "../api/client";
import { useSession } from "../api/queries";
import type { MemberInvitationResponse, MemberResponse, WorkspaceRole } from "../api/types";
import {
  useChangeRole,
  useCreateMemberInvitation,
  useDeleteMemberInvitation,
  useLeaveWorkspace,
  useMemberInvitations,
  useMembers,
  useRemoveMember,
} from "../api/workspaces";
import { Confirm } from "../components/Confirm";
import { Shown } from "../components/Shown";
import { Empty, Failure, Loaded } from "../components/states";
import { date } from "../format";
import { grantableRoles, managesMember, ROLES } from "../roles";
import { forgetWorkspace, useWorkspace } from "../workspace";

const ROLE_RIGHTS: Record<WorkspaceRole, string> = {
  owner: "Everything, admins, owners and deleting the workspace included.",
  admin: "Members and viewers, repositories, settings.",
  member: "Board, tickets, runs, transcripts and messages. No settings.",
  viewer: "Board, costs and history. No transcripts, no messages.",
};

export function memberFailure(error: unknown): ReactNode {
  if (error instanceof ApiError && error.kind === "last-owner") {
    return (
      <p className="error" role="alert">
        A workspace keeps at least one owner. Make someone else owner first.
      </p>
    );
  }
  return <Failure error={error} />;
}

function signsInWith(member: MemberResponse): string {
  return [...(member.password ? ["Password"] : []), ...member.providers].join(", ") || "—";
}

function RoleSelect({
  member,
  roles,
  pending,
  onChange,
}: {
  member: MemberResponse;
  roles: readonly WorkspaceRole[];
  pending: boolean;
  onChange: (role: WorkspaceRole) => void;
}) {
  return (
    <select
      aria-label={`Role of ${member.email}`}
      value={member.role}
      disabled={pending}
      onChange={(event) => {
        const role = roles.find((candidate) => candidate === event.target.value);
        if (role) onChange(role);
      }}
    >
      {roles.map((role) => (
        <option key={role} value={role}>
          {role}
        </option>
      ))}
    </select>
  );
}

function MemberRow({ member, me }: { member: MemberResponse; me: string | undefined }) {
  const workspace = useWorkspace();
  const navigate = useNavigate();
  const change = useChangeRole();
  const remove = useRemoveMember();
  const leave = useLeaveWorkspace();
  const self = member.userId === me;
  const manages =
    managesMember(workspace.role, member.role) && (!self || workspace.role === "owner");
  const error = change.error ?? remove.error ?? leave.error;
  return (
    <tr>
      <th scope="row">
        <span className="row">
          {member.email}
          {self ? <span className="meta">you</span> : null}
        </span>
        {error ? memberFailure(error) : null}
      </th>
      <td>{signsInWith(member)}</td>
      <td>
        {manages ? (
          <RoleSelect
            member={member}
            roles={grantableRoles(workspace.role)}
            pending={change.isPending}
            onChange={(role) => change.mutate({ userId: member.userId, role })}
          />
        ) : (
          member.role
        )}
      </td>
      <td className="num">{date(member.joinedAt)}</td>
      <td className="right">
        {self ? (
          <Confirm
            label="Leave"
            question={`Leave ${workspace.name}?`}
            pending={leave.isPending}
            onConfirm={() =>
              leave.mutate(member.userId, {
                onSuccess: () => {
                  forgetWorkspace();
                  void navigate("/", { replace: true });
                },
              })
            }
          >
            <p className="meta">Only a new invitation brings you back.</p>
          </Confirm>
        ) : manages ? (
          <Confirm
            label="Remove"
            question={`Remove ${member.email}?`}
            pending={remove.isPending}
            onConfirm={() => remove.mutate(member.userId)}
          >
            <p className="meta">They lose access to {workspace.name}.</p>
          </Confirm>
        ) : null}
      </td>
    </tr>
  );
}

function MemberList({ members }: { members: MemberResponse[] }) {
  const { data: session } = useSession();
  return (
    <section className="section" aria-label="Members">
      <div className="scroll">
        <table className="table">
          <thead>
            <tr>
              <th scope="col">Member</th>
              <th scope="col">Signs in with</th>
              <th scope="col">Role</th>
              <th scope="col">Joined</th>
              <th scope="col" className="right">
                <span className="visually-hidden">Actions</span>
              </th>
            </tr>
          </thead>
          <tbody>
            {members.map((member) => (
              <MemberRow key={member.userId} member={member} me={session?.user?.id} />
            ))}
          </tbody>
        </table>
      </div>
    </section>
  );
}

function InviteForm() {
  const workspace = useWorkspace();
  const create = useCreateMemberInvitation();
  const emailId = useId();
  const emailHint = useId();
  const roleId = useId();
  const roles = grantableRoles(workspace.role);
  const [email, setEmail] = useState("");
  const [role, setRole] = useState<WorkspaceRole>("member");
  const [invited, setInvited] = useState("");

  const submit = (event: FormEvent) => {
    event.preventDefault();
    create.mutate(
      { email, role },
      {
        onSuccess: () => {
          setInvited(email);
          setEmail("");
        },
      },
    );
  };

  return (
    <div className="stack-l">
      <form className="filters" onSubmit={submit}>
        <div className="field">
          <label htmlFor={emailId}>Email</label>
          <input
            id={emailId}
            type="email"
            required
            maxLength={320}
            aria-describedby={emailHint}
            value={email}
            onChange={(event) => setEmail(event.target.value)}
          />
          <span id={emailHint} className="meta">
            A label for you: Fournil sends no mail.
          </span>
        </div>
        <div className="field fit">
          <label htmlFor={roleId}>Role</label>
          <select
            id={roleId}
            value={role}
            onChange={(event) =>
              setRole(roles.find((candidate) => candidate === event.target.value) ?? "member")
            }
          >
            {roles.map((candidate) => (
              <option key={candidate} value={candidate}>
                {candidate}
              </option>
            ))}
          </select>
        </div>
        <button type="submit" className="button primary" disabled={create.isPending}>
          Create invitation link
        </button>
      </form>
      {create.error ? <Failure error={create.error} /> : null}
      {create.data ? (
        <Shown label="Invitation link" secret={create.data.url}>
          <p className="meta">
            For {invited}. Send it yourself. Works once, until {date(create.data.expiresAt)}.
          </p>
        </Shown>
      ) : null}
    </div>
  );
}

function InvitationRow({
  invitation,
  emailOf,
}: {
  invitation: MemberInvitationResponse;
  emailOf: (userId: string | null | undefined) => string;
}) {
  const remove = useDeleteMemberInvitation();
  const used = invitation.usedAt !== null && invitation.usedAt !== undefined;
  return (
    <tr>
      <th scope="row">
        {invitation.email}
        {remove.error ? <Failure error={remove.error} /> : null}
      </th>
      <td>{invitation.role}</td>
      <td>{emailOf(invitation.creatorId)}</td>
      <td>{used ? `Used by ${emailOf(invitation.userId)}` : "Pending"}</td>
      <td className="num">{date(invitation.expiresAt)}</td>
      <td className="right">
        {used ? null : (
          <button
            type="button"
            className="button small"
            disabled={remove.isPending}
            onClick={() => remove.mutate(invitation.id)}
          >
            Delete
          </button>
        )}
      </td>
    </tr>
  );
}

function Invitations({ members }: { members: MemberResponse[] }) {
  const invitations = useMemberInvitations();
  const emailOf = (userId: string | null | undefined) =>
    members.find((member) => member.userId === userId)?.email ?? "—";
  return (
    <section className="section stack-l" aria-label="Invitations">
      <h2>Invitations</h2>
      <InviteForm />
      <Loaded query={invitations}>
        {(items) =>
          items.length === 0 ? (
            <Empty>No invitations.</Empty>
          ) : (
            <div className="scroll">
              <table className="table">
                <thead>
                  <tr>
                    <th scope="col">Invitation</th>
                    <th scope="col">Role</th>
                    <th scope="col">Made by</th>
                    <th scope="col">State</th>
                    <th scope="col">Expires</th>
                    <th scope="col" className="right">
                      <span className="visually-hidden">Actions</span>
                    </th>
                  </tr>
                </thead>
                <tbody>
                  {items.map((invitation) => (
                    <InvitationRow key={invitation.id} invitation={invitation} emailOf={emailOf} />
                  ))}
                </tbody>
              </table>
            </div>
          )
        }
      </Loaded>
    </section>
  );
}

function Roles() {
  return (
    <section className="section" aria-label="Roles">
      <h2>Roles</h2>
      <dl className="kv">
        {ROLES.map((role) => (
          <Fragment key={role}>
            <dt className="mono">{role}</dt>
            <dd>{ROLE_RIGHTS[role]}</dd>
          </Fragment>
        ))}
      </dl>
    </section>
  );
}

/** The workspace's members and invitations, for its owners and admins. */
export function Members() {
  const members = useMembers();
  return (
    <main className="page">
      <div className="page-head">
        <div className="page-title">
          <h1>Members</h1>
        </div>
      </div>
      <Loaded query={members}>
        {(items) => (
          <>
            <MemberList members={items} />
            <Invitations members={items} />
          </>
        )}
      </Loaded>
      <Roles />
    </main>
  );
}
