export function browserToken({
  issuer,
  subject,
  role = "user",
  applications = ["ci-cd"],
  expiresAt = Date.now() + 900_000,
}: {
  issuer: string;
  subject: string;
  role?: "admin" | "user";
  applications?: string[];
  expiresAt?: number;
}) {
  const claims = {
    iss: issuer,
    aud: "pdlc",
    sub: subject,
    sid: `session-${subject}`,
    exp: Math.floor(expiresAt / 1000),
    pdlc_navigation: { role, applications },
  };
  return `header.${btoa(JSON.stringify(claims)).replace(/=/g, "").replace(/\+/g, "-").replace(/\//g, "_")}.signature`;
}

/** Isolated presentation tests use a fixed navigation context. */
export function applicationAccessFixture(actor: {
  role: "user" | "admin";
  applications: string[];
}) {
  return {
    permits: (applications: readonly string[], administrative = false) =>
      actor.role === "admin" ||
      (!administrative && applications.every(key => actor.applications.includes(key))),
  };
}
