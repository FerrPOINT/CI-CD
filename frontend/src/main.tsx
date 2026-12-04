import { relaySsoCallback, ssoCallbackPath } from '@pdlc/ui/sso-relay'

if (!relaySsoCallback(ssoCallbackPath(import.meta.env.BASE_URL))) {
  void import('./mount')
}
