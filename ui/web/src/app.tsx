import { QueryCache, QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { ReactNode } from "react";
import { Outlet, Route, Routes } from "react-router";
import { markLoggedOut, useLoggedOut } from "./api/auth";
import { ApiError } from "./api/client";
import { UpdatesProvider } from "./api/updates";
import { Login } from "./components/Login";
import { Nav } from "./components/Nav";
import { Empty } from "./components/states";
import { Account } from "./pages/Account";
import { Admin } from "./pages/Admin";
import { Attention } from "./pages/Attention";
import { Board } from "./pages/Board";
import { Flow } from "./pages/Flow";
import { History } from "./pages/History";
import { Invite } from "./pages/Invite";
import { Messages } from "./pages/Messages";
import { Milestone } from "./pages/Milestone";
import { Releases } from "./pages/Releases";
import { Reset } from "./pages/Reset";
import { Run } from "./pages/Run";
import { Runs } from "./pages/Runs";
import { Ticket } from "./pages/Ticket";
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

function Layout() {
  const loggedOut = useLoggedOut();
  if (loggedOut) return <Login />;
  return (
    <UpdatesProvider>
      <div className="shell">
        <Nav />
        <Outlet />
      </div>
    </UpdatesProvider>
  );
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
      <Route element={<Layout />}>
        <Route index element={<Board />} />
        <Route path="flow" element={<Flow />} />
        <Route path="attention" element={<Attention />} />
        <Route path="runs" element={<Runs />} />
        <Route path="runs/:runId" element={<Run />} />
        <Route path="tickets/:ticketId" element={<Ticket />} />
        <Route path="messages" element={<Messages />} />
        <Route path="history" element={<History />} />
        <Route path="releases" element={<Releases />} />
        <Route path="account" element={<Account />} />
        <Route path="tokens" element={<Tokens />} />
        <Route path="admin" element={<Admin />} />
        <Route path="projects/:projectName/milestones/:milestoneTitle" element={<Milestone />} />
        <Route path="*" element={<NotFound />} />
      </Route>
    </Routes>
  );
}

export function Providers({ client, children }: { client: QueryClient; children: ReactNode }) {
  return <QueryClientProvider client={client}>{children}</QueryClientProvider>;
}
