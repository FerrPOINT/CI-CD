//! Route coverage regression (server crate: needs ApiDoc + route_access).
use crate::api::ApiDoc;
use cicd_app::route_access;

#[test]
fn namespace_owner_and_reader_routes_never_grant_human_roles() {
    use cicd_app::{Role, RouteAccess, allows};
    for (method, path, expected) in [
        (
            "PUT",
            "/api/v2/spaces/018f3c59-38f6-7c2a-bc55-081eb78cbf17/018f3c59-38f6-7c2a-bc55-081eb78cbf18/git-group",
            RouteAccess::NamespaceOwner,
        ),
        (
            "GET",
            "/api/v2/spaces/018f3c59-38f6-7c2a-bc55-081eb78cbf17/018f3c59-38f6-7c2a-bc55-081eb78cbf18/repositories",
            RouteAccess::NamespaceReader,
        ),
        (
            "GET",
            "/api/v1/namespace-repositories/018f3c59-38f6-7c2a-bc55-081eb78cbf17",
            RouteAccess::NamespaceReader,
        ),
        (
            "GET",
            "/api/v1/namespace-repositories/018f3c59-38f6-7c2a-bc55-081eb78cbf17/source",
            RouteAccess::NamespaceReader,
        ),
        (
            "GET",
            "/api/v1/namespace-repositories/018f3c59-38f6-7c2a-bc55-081eb78cbf17/devops-evidence",
            RouteAccess::NamespaceReader,
        ),
        (
            "POST",
            "/api/v1/internal/development-workspace-git-check",
            RouteAccess::System,
        ),
        (
            "GET",
            "/api/v1/background/runs/{run}/repositories/{repository}/tree",
            RouteAccess::System,
        ),
        (
            "GET",
            "/api/v1/background/runs/{run}/repositories/{repository}/blob",
            RouteAccess::System,
        ),
        (
            "GET",
            "/api/v1/background/runs/{run}/architecture",
            RouteAccess::System,
        ),
        (
            "GET",
            "/api/v2/spaces/018f3c59-38f6-7c2a-bc55-081eb78cbf17/018f3c59-38f6-7c2a-bc55-081eb78cbf18/task-evidence/018f3c59-38f6-7c2a-bc55-081eb78cbf17/018f3c59-38f6-7c2a-bc55-081eb78cbf18",
            RouteAccess::NamespaceReader,
        ),
        (
            "GET",
            "/api/v2/spaces/018f3c59-38f6-7c2a-bc55-081eb78cbf17/018f3c59-38f6-7c2a-bc55-081eb78cbf18/task-deployments/018f3c59-38f6-7c2a-bc55-081eb78cbf17/018f3c59-38f6-7c2a-bc55-081eb78cbf18",
            RouteAccess::NamespaceReader,
        ),
    ] {
        assert_eq!(route_access(method, path), Some(expected));
        assert!(!allows(Role::Viewer, method, path));
        assert!(!allows(Role::Admin, method, path));
        assert!(!cicd_app::human_allows(true, method, path));
    }
    assert!(allows(
        Role::Viewer,
        "GET",
        "/api/v1/catalog/available-repositories"
    ));
    assert!(!allows(
        Role::Viewer,
        "PUT",
        "/api/v1/catalog/repositories/018f3c59-38f6-7c2a-bc55-081eb78cbf17/group"
    ));
    assert!(allows(
        Role::Developer,
        "PUT",
        "/api/v1/catalog/repositories/018f3c59-38f6-7c2a-bc55-081eb78cbf17/group"
    ));
}

#[test]
fn view_selection_catalogs_use_existing_human_read_access() {
    use cicd_app::{Role, allows};
    for path in ["/api/v1/view-spaces", "/api/v1/view-projects"] {
        assert!(allows(Role::Viewer, "GET", path));
        assert!(!allows(Role::Viewer, "PUT", path));
    }
}

#[test]
fn repository_browser_routes_use_existing_human_read_access() {
    use cicd_app::{Action, Role, RouteAccess, allows};
    for path in [
        "/api/v1/repos/demo/revision",
        "/api/v1/repos/demo/commits/0123456789abcdef0123456789abcdef01234567",
        "/api/v1/repos/demo/compare/commits",
    ] {
        assert_eq!(
            route_access("GET", path),
            Some(RouteAccess::User {
                action: Action::Read,
                min_role: Role::Viewer
            })
        );
        assert!(allows(Role::Viewer, "GET", path));
        assert!(cicd_app::human_allows(false, "GET", path));
        assert!(!allows(Role::Viewer, "POST", path));
        assert!(!cicd_app::human_allows(true, "POST", path));
    }
}

#[test]
fn git_and_repository_operations_have_explicit_object_contracts() {
    let doc = serde_json::to_value(<ApiDoc as utoipa::OpenApi>::openapi()).unwrap();
    let paths = &doc["paths"];
    let schemas = &doc["components"]["schemas"];
    let ordinary_push = &paths["/api/v1/internal/git-push"]["post"]["requestBody"]["content"]["application/json"]
        ["schema"];
    assert_eq!(
        ordinary_push,
        &serde_json::json!({"$ref":"#/components/schemas/GitPushEvent"})
    );
    let repository_read = &paths["/api/v1/namespace-repositories/{id}"]["get"]["responses"]["200"]
        ["content"]["application/json"]["schema"];
    assert_eq!(
        repository_read,
        &serde_json::json!({"$ref":"#/components/schemas/VerifiedRepository"})
    );
    for name in [
        "GitPushEvent",
        "VerifiedRepository",
        "VerifiedSource",
        "DevelopmentWorkspaceGitCheck",
        "CandidateCheckReadback",
    ] {
        assert_eq!(schemas[name]["type"], "object", "{name}");
        for union in ["oneOf", "anyOf", "allOf"] {
            assert!(schemas[name].get(union).is_none(), "{name}/{union}");
        }
    }
    for (schema, field) in [
        ("GitPushEvent", "repository_id"),
        ("GitPushEvent", "new_rev"),
        ("GitPushEvent", "ref_name"),
        ("VerifiedRepository", "kind"),
    ] {
        assert!(
            schemas[schema]["required"]
                .as_array()
                .unwrap()
                .contains(&serde_json::json!(field))
        );
    }
    let source = &paths["/api/v1/namespace-repositories/{id}/source"]["get"];
    assert_eq!(
        source["responses"]["200"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/VerifiedSource"
    );
    let parameters = source["parameters"].as_array().unwrap();
    assert!(
        parameters
            .iter()
            .any(|p| p["name"] == "base_ref" && p["required"] == true)
    );
    assert!(parameters.iter().all(|p| p["name"] != "base_commit"));
    let task = &paths["/api/v1/internal/development-workspace-git-check"]["post"];
    assert_eq!(
        task["requestBody"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/DevelopmentWorkspaceGitCheck"
    );
    assert_eq!(
        task["responses"]["200"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/CandidateCheckReadback"
    );
}

#[test]
fn route_policy_inventory_covers_generated_openapi() {
    let doc =
        serde_json::to_value(<ApiDoc as utoipa::OpenApi>::openapi()).expect("serialize openapi");
    let paths = doc
        .get("paths")
        .and_then(serde_json::Value::as_object)
        .expect("openapi paths object");
    let methods = ["get", "post", "put", "patch", "delete", "head", "options"];
    let mut missing = Vec::new();

    for (path, item) in paths {
        let Some(operations) = item.as_object() else {
            continue;
        };
        for method in methods {
            if operations.contains_key(method) {
                let method = method.to_ascii_uppercase();
                if route_access(&method, path).is_none() {
                    missing.push(format!("{method} {path}"));
                }
            }
        }
    }

    assert!(
        missing.is_empty(),
        "authz route inventory is missing entries for: {missing:?}"
    );
}
