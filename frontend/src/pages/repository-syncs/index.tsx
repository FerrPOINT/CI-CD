import { RepositorySyncsPage } from "@/features/repository-sync";
import { useNamespaceRef } from "@/widgets/namespace-context";

export function RepositorySyncsRoute() {
  const { malformed } = useNamespaceRef();
  return <RepositorySyncsPage malformed={malformed} />;
}
