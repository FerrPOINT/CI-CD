// Browser access tokens remain in memory; a reload re-enters Central Auth.
const LEGACY_REFRESH_KEY = 'forge.refresh_token'

export type Session = {
  access_token: string
  expires_at: number
  username?: string
  subject?: string
}

let session: Session | null = null
let revision = 0

function purgeLegacyRefreshToken(): void {
  try {
    window.localStorage.removeItem(LEGACY_REFRESH_KEY)
  } catch {
    // Storage may be unavailable in hardened browsers.
  }
}

purgeLegacyRefreshToken()

export function currentSession(): Session | null {
  return session
}

export function sessionRevision(): number {
  return revision
}

export function clearSession(): void {
  session = null
  revision += 1
  purgeLegacyRefreshToken()
  // Central SSO owns only the in-memory session. A host-wide legacy cookie
  // may still belong to another deployment on this hostname.
}

export function acceptSso(
  accessToken: string,
  expiresAt: number,
  username: string,
  subject?: string,
): Session {
  clearSession()
  session = {
    access_token: accessToken,
    expires_at: Math.floor(expiresAt / 1000),
    username,
    subject,
  }
  return session
}

export function renewSession(
  previous: string,
  accessToken: string,
  expiresAt: number,
  subject: string,
): Session | null {
  if (
    session?.access_token !== previous ||
    session.subject !== subject ||
    !Number.isFinite(expiresAt) ||
    expiresAt <= Date.now()
  )
    return null
  session = { ...session, access_token: accessToken, expires_at: Math.floor(expiresAt / 1000) }
  return session
}

export async function logout(): Promise<void> {
  clearSession()
}

/** Retire pending requests without changing credentials or central session. */
export function rotateSessionAccess(): Session | null {
  if (session) revision += 1
  return session
}
