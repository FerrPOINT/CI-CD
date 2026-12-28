import { UserAvatar, useIdentityPresentation } from "@pdlc/ui/ui";

// Native Forge machine actors are stored as central:<subject UUID> by the verified
// request identity. Local usernames receive an explicit subject from the owner API.
const centralActor = /^central:([0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12})$/;

export function ActorPresentation({ name, subject }: { name: string; subject?: string | null }) {
  const central = centralActor.exec(name)?.[1];
  const identity = central ?? subject;
  const { presentation } = useIdentityPresentation(identity);
  const displayName = presentation?.display_name || name;
  return (
    <span className="inline-flex min-w-0 items-center gap-1.5">
      {identity && <UserAvatar name={displayName} userId={identity} />}
      <span className="min-w-0 break-all">{displayName}</span>
    </span>
  );
}
