import { applicationPolicyRequired } from "./application-policy";
import { SpaceAdmissionBoundary } from "./space-admission-boundary";
import { LoadingState, Button, Notice, ViewSelectionSession } from "@pdlc/ui/ui";
// K2: layout route guard driven by AuthProvider.

import { Navigate, Outlet, useLocation } from "react-router";
import { useCallback } from "react";
import { useAuth, ssoConfig } from "./auth-provider";
import { clearSession, currentSession } from "@/api/auth";
import {
  ApplicationAccessProvider,
  RequireApplicationAccess,
  BrowserSessionBoundary,
  browserTokenIdentity,
} from "@pdlc/ui/auth";
import { getPlatformProduct } from "@pdlc/ui/platform";

export function ProtectedRoute() {
  const { status, error, invalidate, session, replaceSession } = useAuth();
  const location = useLocation();
  const policyRequired = applicationPolicyRequired();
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
    if (!policyRequired) {
      const actor = browserTokenIdentity(session.access_token);
      const identity = actor ? { issuer: ssoConfig.issuer, subject: actor.subject } : null;
      return (
        <BrowserSessionBoundary
          token={session.access_token}
          expiresAt={session.expires_at * 1000}
          renewal={{ config: ssoConfig, replaceSession }}
          onExpired={expire}
        >
          <SpaceAdmissionBoundary>
            <ViewSelectionSession identity={identity}>
              <Outlet />
            </ViewSelectionSession>
          </SpaceAdmissionBoundary>
        </BrowserSessionBoundary>
      );
    }
    return (
      <ApplicationAccessProvider
        issuer={ssoConfig.issuer}
        token={session.access_token}
        sessionRenewal={{ config: ssoConfig, replaceSession }}
        onSessionExpired={expire}
      >
        <RequireApplicationAccess application="ci-cd">
          <SpaceAdmissionBoundary>
            <ViewSelectionSession>
              <Outlet />
            </ViewSelectionSession>
          </SpaceAdmissionBoundary>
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
