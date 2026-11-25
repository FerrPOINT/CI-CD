import { useForgePermissions } from "@/shared/auth/application-policy";
import { usePlatformServices, TextLink } from "@pdlc/ui/ui";
import { transportViewSelection, useViewSearch } from "@pdlc/ui/lib";
import type { Workspace } from "@/api/workspaces";

export function WorkspaceLinks({
  space,
}: {
  space?: Pick<
    Workspace,
    "registry_instance_id" | "space_id"
  >;
}) {
  const { services } = usePlatformServices();
  const access = useForgePermissions();
  const view = useViewSearch();
  const links = [
    { key: "task-tracker", label: "Проекты Tracker", path: "/projects" },
    { key: "wiki", label: "Пространства Wiki", path: "/spaces" },
    ...(space ? [{
          key: "admin-panel",
          label: "Управление пространством",
          path: "/spaces/manage?" + new URLSearchParams({
            registry_instance_id: space.registry_instance_id,
            space_id: space.space_id,
          }).toString(),
    }] : []),
  ];

  return (
    <div className="flex flex-wrap gap-4 text-sm">
      {links
        .filter(({ key }) => access?.permits([key], key === "admin-panel"))
        .map(({ key, label, path }) => {
          const url = services.find((service) => service.key === key)?.ui_url;
          const destination = url && url.replace(/\/+$/, "") + path;
          const href = destination && (key === "admin-panel" ? destination : transportViewSelection(destination, view));
          return href ? (
            <TextLink key={key} href={href}>
              {label}
            </TextLink>
          ) : (
            <span key={key} className="text-text-muted">
              {label}: недоступно
            </span>
          );
        })}
    </div>
  );
}
