import { applicationPolicyRequired } from "./application-policy";
import { SpaceAdmissionBoundary } from "./space-admission-boundary";
import { LoadingState, Button, Notice, ViewSelectionSession } from "@pdlc/ui/ui";
// K2: layout route guard driven by AuthProvider.

import { Navigate, Outlet, useLocation } from "react-router";
import { useAuth, ssoConfig } from "./auth-provider";
import { clearSession } from "@/api/auth";
import {
  ApplicationAccessProvider,
  browserTokenIdentity,
  RequireApplicationAccess,
} from "@pdlc/ui/auth";
import { getPlatformProduct } from "@pdlc/ui/platform";

export function ProtectedRoute() {
  const { status, error, invalidate, session } = useAuth();
  const location = useLocation();

  if (status === "checking") {
    return <LoadingState />;
  }
  if (status === "authenticated") {
    if (!applicationPolicyRequired()) {
      const token = session?.access_token;
      const actor = token ? browserTokenIdentity(token) : null;
      const identity = actor ? { issuer: ssoConfig.issuer, subject: actor.subject } : null;
      return (
        <SpaceAdmissionBoundary>
          <ViewSelectionSession identity={identity}><Outlet /></ViewSelectionSession>
        </SpaceAdmissionBoundary>
      );
    }
    return (
      <ApplicationAccessProvider
        issuer={ssoConfig.issuer}
        token={session?.access_token ?? null}
        onSessionExpired={() => {
          clearSession();
          invalidate();
          getPlatformProduct()?.recheckAuthorization();
        }}
      >
        <RequireApplicationAccess application="ci-cd">
          <SpaceAdmissionBoundary>
            <ViewSelectionSession><Outlet /></ViewSelectionSession>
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
