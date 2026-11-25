import { applicationPolicyRequired } from "./application-policy";
import { SpaceAdmissionBoundary } from "./space-admission-boundary";
import { LoadingState, Button, Notice } from "@pdlc/ui/ui";
// K2: layout route guard driven by AuthProvider.

import { Navigate, Outlet, useLocation } from "react-router";
import { Activity, useCallback, useEffect, useState } from "react";
import { useAuth, ssoConfig } from "./auth-provider";
import { clearSession, currentSession } from "@/api/auth";
import {
  ApplicationAccessProvider,
  RequireApplicationAccess,
  watchBrowserSession,
} from "@pdlc/ui/auth";
import { getPlatformProduct } from "@pdlc/ui/platform";

export function ProtectedRoute() {
  const { status, error, invalidate, session, replaceSession } = useAuth();
  const location = useLocation();
  const policyRequired = applicationPolicyRequired();
  const token = session?.access_token;
  const [expiredToken, setExpiredToken] = useState<string>();
  const expire = useCallback(() => {
    if (currentSession()?.access_token !== token) return;
    clearSession();
    invalidate();
    getPlatformProduct()?.recheckAuthorization();
  }, [invalidate, token]);

  useEffect(() => {
    if (status !== "authenticated" || policyRequired || !session) return;
    const deadline = performance.now() + session.expires_at * 1000 - Date.now();
    const clock = watchBrowserSession({
      token: session.access_token,
      deadline: () => deadline,
      renewal: () => ({ config: ssoConfig, replaceSession }),
      onCredentialExpired: () => setExpiredToken(session.access_token),
      onExpired: expire,
    });
    clock.check();
    return clock.stop;
  }, [status, policyRequired, session, replaceSession, expire]);

  if (status === "checking") {
    return <LoadingState />;
  }
  if (status === "authenticated") {
    if (!policyRequired) {
      const renewing = token !== undefined && expiredToken === token;
      return (
        <>
          <Activity mode={renewing ? "hidden" : "visible"}>
            <SpaceAdmissionBoundary><Outlet /></SpaceAdmissionBoundary>
          </Activity>
          {renewing && <LoadingState message="Проверка доступа…" />}
        </>
      );
    }
    return (
      <ApplicationAccessProvider
        issuer={ssoConfig.issuer}
        token={session?.access_token ?? null}
        sessionRenewal={{ config: ssoConfig, replaceSession }}
        onSessionExpired={expire}
      >
        <RequireApplicationAccess application="ci-cd">
          <SpaceAdmissionBoundary>
            <Outlet />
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
