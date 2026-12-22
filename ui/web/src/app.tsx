import { QueryCache, QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { ReactNode } from "react";
import { Navigate, Route, Routes } from "react-router";
import { markLoggedOut } from "./api/auth";
import { ApiError } from "./api/client";
import { Login } from "./components/Login";
import { AccountLayout, ManagersOnly, SignedIn, WorkspaceLayout } from "./components/Shell";
import { Empty } from "./components/states";
import { Account } from "./pages/Account";
import { Admin } from "./pages/Admin";
import { Attention } from "./pages/Attention";
import { Board } from "./pages/Board";
import { Budget } from "./pages/Budget";
import { Connections } from "./pages/Connections";
import { Flow } from "./pages/Flow";
import { GithubAppCallback } from "./pages/GithubAppCallback";
import { History } from "./pages/History";
import { Home } from "./pages/Home";
import { Invite } from "./pages/Invite";
import { Join } from "./pages/Join";
import { Members } from "./pages/Members";
import { Messages } from "./pages/Messages";
import { Milestone } from "./pages/Milestone";
import { NewWorkspace } from "./pages/NewWorkspace";
import { Profiles } from "./pages/Profiles";
import { Providers as ModelProviders } from "./pages/Providers";
import { Releases } from "./pages/Releases";
import { Repositories } from "./pages/Repositories";
import { Reset } from "./pages/Reset";
import { Run } from "./pages/Run";
import { Runs } from "./pages/Runs";
import { Settings } from "./pages/Settings";
import { Setup } from "./pages/Setup";
import { Ticket } from "./pages/Ticket";
import { Tickets } from "./pages/Tickets";
import { Tokens } from "./pages/Tokens";

const MAX_RETRIES = 2;

export function createQueryClient(): QueryClient {
  return new QueryClient({
    queryCache: new QueryCache({
      onError: (error) => {
        if (error instanceof ApiError && error.status === 401) markLoggedOut();
      },
    }),
    defaultOptions: {
      queries: {
        staleTime: 10_000,
        retry: (failures, error) =>
          !(error instanceof ApiError && error.status < 500) && failures < MAX_RETRIES,
      },
    },
  });
}

function NotFound() {
  return (
    <main className="page">
      <h1>Not found</h1>
      <Empty>No page at this address.</Empty>
    </main>
  );
}

export function AppRoutes() {
  return (
    <Routes>
      <Route path="login" element={<Login />} />
      <Route path="invite" element={<Invite />} />
      <Route path="reset" element={<Reset />} />
      <Route path="join" element={<Join />} />
      <Route element={<SignedIn />}>
        <Route element={<AccountLayout />}>
          <Route index element={<Home />} />
          <Route path="workspaces/new" element={<NewWorkspace />} />
          <Route path="account" element={<Account />} />
          <Route path="tokens" element={<Tokens />} />
          <Route path="admin" element={<Admin />} />
        </Route>
        <Route path="w/:slug" element={<WorkspaceLayout />}>
          <Route index element={<Board />} />
          <Route path="flow" element={<Flow />} />
          <Route path="attention" element={<Attention />} />
          <Route path="runs" element={<Runs />} />
          <Route path="runs/:runId" element={<Run />} />
          <Route path="tickets" element={<Tickets />} />
          <Route path="tickets/:ticketId" element={<Ticket />} />
          <Route path="messages" element={<Messages />} />
          <Route path="history" element={<History />} />
          <Route path="releases" element={<Releases />} />
          <Route path="projects/:projectName/milestones/:milestoneTitle" element={<Milestone />} />
          <Route path="budget" element={<Budget />} />
          <Route element={<ManagersOnly />}>
            <Route path="members" element={<Members />} />
            <Route path="repositories" element={<Repositories />} />
            <Route path="connections" element={<Connections />} />
            <Route path="connections/github-app" element={<GithubAppCallback />} />
            <Route path="providers" element={<ModelProviders />} />
            <Route path="profiles" element={<Profiles />} />
            <Route path="settings" element={<Settings />} />
            <Route path="setup" element={<Setup />} />
          </Route>
          <Route path="*" element={<NotFound />} />
        </Route>
        <Route path="*" element={<Navigate replace to="/" />} />
      </Route>
    </Routes>
  );
}

export function Providers({ client, children }: { client: QueryClient; children: ReactNode }) {
  return <QueryClientProvider client={client}>{children}</QueryClientProvider>;
}
