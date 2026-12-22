import { useApplicationAccess } from "@pdlc/ui/auth";
import {
  SidebarList,
  AccountMenu,
  AppShell as BaseAppShell,
  SidebarNavigationGroup,
  useSidebarDisclosure,
  SidebarItemLabel,
  SidebarItem,
  Button,
  PlatformHeader,
  PlatformMark,
} from "@pdlc/ui/ui";

import { ForgeViewSelection } from "./view-selection-header";
import { transportViewSelection, useProjectDisclosures } from "@pdlc/ui/lib";
import { ProjectNavigation } from "./project-navigation";
import { Link, Outlet, useLocation, useMatch } from "react-router";
import {
  Cpu,
  FolderGit2,
  GitFork,
  RefreshCw,
  History,
  LayoutDashboard,
  Settings,
} from "lucide-react";
import { useTranslation } from "react-i18next";

import { ssoConfig, useAuth } from "@/shared/auth/auth-provider";
import { standRoute } from "@/api/workspaces";

type NavigationListProps = {
  onNavigate?: () => void;
  compact?: boolean;
  utilities: ReturnType<typeof useSidebarDisclosure>;
  utilityActive: boolean;
  projects: ReturnType<typeof useProjectDisclosures>;
};

function NavigationList({
  onNavigate,
  compact = false,
  utilities,
  utilityActive,
  projects,
}: NavigationListProps) {
  const { t } = useTranslation();
  const location = useLocation();

  const canAdmin = useApplicationAccess()?.permits([], true) === true;
  const navItems = [
    { to: "/", icon: LayoutDashboard, label: t("navigation.dashboard") },
    { to: "/spaces", icon: FolderGit2, label: "Пространства" },
    { to: "/repositories", icon: GitFork, label: "Все репозитории" },
  ];
  const utilityItems = [
    { to: "/repository-syncs", icon: RefreshCw, label: "Синхронизации" },
    { to: "/runners", icon: Cpu, label: t("navigation.runners") },
    { to: "/audit-log", icon: History, label: t("navigation.auditLog") },
    { to: "/settings", icon: Settings, label: "Конфигурация сервера" },
    {
      to: "/delivery-configs",
      icon: FolderGit2,
      label: "Непривязанные CI-конфигурации",
    },
  ];
  const links = (items: typeof navItems) => (
    <SidebarList asChild>
      <nav aria-label={t('navigation.main')}>
        {items.map(({ to, icon: Icon, label }) => {
          const active = location.pathname === to || (to !== "/" && location.pathname.startsWith(`${to}/`))
            || (to === "/repositories" && location.pathname.startsWith("/catalog/repositories/"));
          return <SidebarItem key={to} asChild active={active} compact={compact}>
            <Link
              to={transportViewSelection(to, location.search)}
              aria-current={active ? "page" : undefined}
              onClick={onNavigate}
              aria-label={label}
              title={label}
            >
              <Icon aria-hidden />
              <SidebarItemLabel>{label}</SidebarItemLabel>
            </Link>
          </SidebarItem>;
        })}
      </nav>
    </SidebarList>
  )
  return (
    <div>
      {links(navItems)}
      <ProjectNavigation
        disclosures={projects}
        compact={compact}
        onNavigate={onNavigate}
      />
      {canAdmin && (
        <SidebarNavigationGroup
          label="Служебное"
          active={utilityActive}
          compact={compact}
          {...utilities}
        >
          {links(utilityItems)}
        </SidebarNavigationGroup>
      )}
    </div>
  );
}

export function AppShell() {
  const { session, logout } = useAuth();
  const { t } = useTranslation();
  const location = useLocation();
  const stand = useMatch(standRoute);
  const utilityActive = !stand && [
    "/repository-syncs",
    "/runners",
    "/audit-log",
    "/settings",
    "/delivery-configs",
  ].some(
    (to) => location.pathname === to || location.pathname.startsWith(to + "/"),
  );
  const utilities = useSidebarDisclosure(
    utilityActive ? location.pathname : null,
  );
  const projects = useProjectDisclosures("forge:project-disclosures");
  const username = session?.username ?? t("navigation.profileFallback");
  const pullView = new URLSearchParams(location.search).get("view") ?? "overview";
  const pageLayout = location.pathname === "/settings" ? "reading"
    : /^\/catalog\/repositories\/[^/]+\/pulls\/[^/]+$/.test(location.pathname) && pullView === "overview"
      ? "detail-with-aside" : "wide";

  return (
    <BaseAppShell
      currentServiceKey="ci-cd"
      title={t("app.name")}
      layout={pageLayout}
      collapsibleSidebar
      sidebarStorageKey="forge:sidebar-compact"
      renderNavigation={({ compact, onNavigate }) => (
        <NavigationList
          utilities={utilities}
          utilityActive={utilityActive}
          projects={projects}
          compact={compact}
          onNavigate={onNavigate}
        />
      )}
      renderHeader={(navigationTrigger) => (
        <PlatformHeader
          currentServiceKey="ci-cd"
          context={<ForgeViewSelection />}
          leading={
            <>
              {navigationTrigger}

              <Button asChild variant="ghost" size="icon">
                <Link to={transportViewSelection("/", location.search)} aria-label={t("app.name")}>
                  <PlatformMark size="shell" withName={false} />
                </Link>
              </Button>
            </>
          }
          actions={
            <>
              {session && (
                <AccountMenu account={{
                  label: username,
                  onLogout: () => void logout(),
                  session: { issuer: ssoConfig.issuer, token: session.access_token },
                }} />
              )}
            </>
          }
        />
      )}
    >
      <Outlet />
    </BaseAppShell>
  );
}
