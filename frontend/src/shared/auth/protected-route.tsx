import { LoadingState, Button, Notice, ViewSelectionSession } from "@pdlc/ui/ui";
// K2: layout route guard driven by AuthProvider.

import { Navigate, Outlet, useLocation } from "react-router";
import { useCallback } from "react";
import { useAuth, ssoConfig } from "./auth-provider";
import { clearSession, currentSession } from "@/api/auth";
import {
  ApplicationAccessProvider,
  RequireApplicationAccess,
} from "@pdlc/ui/auth";
import { getPlatformProduct } from "@pdlc/ui/platform";

export function ProtectedRoute() {
  const { status, error, invalidate, session, replaceSession } = useAuth();
  const location = useLocation();
  const token = session?.access_token;
  const expire = useCallback(() => {
    if (currentSession()?.access_token !== token) return;
    clearSession();
    invalidate();
    getPlatformProduct()?.recheckAuthorization();
  }, [invalidate, token]);

  if (status === "checking") {
    return <LoadingState />;
  }
  if (status === "authenticated") {
    if (!session) return <LoadingState />;
    return (
      <ApplicationAccessProvider
        issuer={ssoConfig.issuer}
        token={session.access_token}
        sessionRenewal={{ config: ssoConfig, replaceSession }}
        onSessionExpired={expire}
      >
        <RequireApplicationAccess application="ci-cd">
          <ViewSelectionSession>
            <Outlet />
          </ViewSelectionSession>
        </RequireApplicationAccess>
      </ApplicationAccessProvider>
    );
  }
  if (status === "unavailable")
    return (
      <Notice
        role="alert"
        tone="danger"
        appearance="inline"
        actions={
          <Button variant="ghost" onClick={invalidate}>
            Повторить
          </Button>
        }
      >
        {error}
      </Notice>
    );
  if (getPlatformProduct()) {
    getPlatformProduct()?.requireLogin(
      location.pathname + location.search + location.hash,
    );
    return null;
  }
  return (
    <Navigate
      to="/login"
      replace
      state={{ from: location.pathname + location.search }}
    />
  );
}
