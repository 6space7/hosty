import { QueryClientProvider } from "@tanstack/react-query";
import { StrictMode, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import { BrowserRouter, Navigate, Route, Routes, useLocation } from "react-router";
import "./index.css";
import { queryClient, useApi, useMe } from "./lib/api";
import { Login, Setup } from "./pages/auth";
import { DeploymentPage } from "./pages/deployment";
import { Home, NewProject } from "./pages/home";
import { ActivityPage, ServerPage, Servers, TemplatesPage } from "./pages/infra";
import { NewService } from "./pages/new-service";
import * as P from "./pages/project";
import * as S from "./pages/service";
import { SettingsPage } from "./pages/settings";
import { Shell } from "./shell";
import { Tasks } from "./pages/tasks";
import { buttonClass, Loading } from "./ui";
import { Toasts } from "./ui/toast";

function SignedIn({ children }: { children: ReactNode }) {
  const me = useMe();
  const status = useApi<{ needs_setup: boolean }>("/status");
  const { pathname } = useLocation();
  if (status.data?.needs_setup) return <Navigate to="/setup" replace />;
  if (me.isError) return <Navigate to="/login" state={{ from: pathname }} replace />;
  return me.data ? children : <Loading />;
}

const NotFound = () => (
  <div className="grid min-h-[60vh] place-items-center text-center">
    <div><h1 className="text-xl font-semibold">Page not found</h1><p className="mt-1 mb-5 text-muted">It may have been deleted or moved.</p><a href="/" className={buttonClass()}>Go to projects</a></div>
  </div>
);

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <QueryClientProvider client={queryClient}>
      <BrowserRouter>
        <Routes>
          <Route path="/setup" element={<Setup />} />
          <Route path="/login" element={<Login />} />
          <Route element={<SignedIn><Shell /></SignedIn>}>
            <Route index element={<Home />} />
            <Route path="new" element={<NewProject />} />
            <Route path="p/:project" element={<P.ProjectLayout />}>
              <Route index element={<P.Overview />} />
              <Route path="new" element={<NewService />} />
              <Route path="deployments" element={<P.Deployments />} />
              <Route path="domains" element={<P.Domains />} />
              <Route path="variables" element={<P.Variables />} />
              <Route path="logs" element={<P.Logs />} />
              <Route path="metrics" element={<P.Metrics />} />
              <Route path="settings" element={<P.Settings />} />
            </Route>
            <Route path="s/:id" element={<S.ServiceLayout />}>
              <Route index element={<S.Overview />} />
              <Route path="deployments" element={<S.Deployments />} />
              <Route path="variables" element={<S.Variables />} />
              <Route path="domains" element={<S.Domains />} />
              <Route path="logs" element={<S.Logs />} />
              <Route path="metrics" element={<S.Metrics />} />
              <Route path="backups" element={<S.Backups />} />
              <Route path="tasks" element={<Tasks />} />
              <Route path="settings" element={<S.Settings />} />
            </Route>
            <Route path="d/:id" element={<DeploymentPage />} />
            <Route path="servers" element={<Servers />} />
            <Route path="servers/:id" element={<ServerPage />} />
            <Route path="activity" element={<ActivityPage />} />
            <Route path="templates" element={<TemplatesPage />} />
            <Route path="settings/:tab?" element={<SettingsPage />} />
            <Route path="*" element={<NotFound />} />
          </Route>
        </Routes>
        <Toasts />
      </BrowserRouter>
    </QueryClientProvider>
  </StrictMode>,
);
