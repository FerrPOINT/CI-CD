# Security — Forge CI/CD

## 1. Overview

Forge CI/CD — self-hosted CI/CD control plane. Текущая версия остаётся MVP и не является production-safe: без непустого `CICD_AUTH_SECRET` backend работает в trusted-network режиме; при включённом секрете уже применяются route roles, project memberships, scoped PAT, session-bound access JWT, refresh cookie + CSRF для browser flow, refresh rotate/logout/revoke и session-family reuse revocation, но tenant isolation, service-account tokens и scoped Git credentials остаются target. Безопасность встроена на уровне SQL-запросов, валидации ввода, секретов at rest, условного auth middleware и audit.

## 2. Текущий статус

| Механизм | Статус | Описание |
|----------|--------|----------|
| Auth (login/JWT) | ✅ conditional | Включается при непустом `CICD_AUTH_SECRET`; access JWT привязан к `sessions.id`, без секрета API остаётся open trusted-network |
| RBAC | ✅ MVP | Глобальные роли `admin`/`maintainer`/`developer`/`viewer` + `project_memberships`; scoped PAT current, tenant scope и service-account tokens — target |
| Secrets management | ✅ MVP | AES-256-GCM at rest, `CICD_SECRETS_KEY`; env injection в embedded runner + masking stdout |
| API tokens | ✅ conditional | PAT `cicd_...` проверяется middleware при непустом `CICD_AUTH_SECRET`; новые PAT требуют project scope, scopes и expiry, legacy записи с `project_id = NULL` остаются global до отзыва; hash пока SHA-256 без pepper/HMAC |
| Users & roles | ✅ MVP | Users, argon2id credentials, sessions, enabled flag |
| Audit log | ✅ MVP | Последние 200 событий |
| Artifacts storage | ✅ MVP | Локальная ФС, 50 MiB лимит |
| SQL injection prevention | ✅ реализовано | parameterized queries через SQLx |
| Input validation | ✅ частично | проверка `trim().is_empty()` на входе |
| CORS | ✅ configurable MVP | Пустой `CICD_CORS_ALLOWED_ORIGINS` сохраняет permissive dev-режим; непустой список включает allowlist origins, credentials и запрещает explicit `*` |
| Rate limiting | ✅ MVP | in-process fixed-window для auth, API, Git Smart HTTP, internal hook и artifact upload; distributed/proxy policy — target |
| HTTPS/TLS | ✅ bounded internal profile | `docker-compose.tls.yml` terminates loopback HTTPS with Caddy internal CA; public ingress, ACME and network firewall policy remain operator-owned |

## 3. Authentication

### 3.1 JWT

- Current: access token — JWT HS256, срок жизни 15 минут, подпись через `CICD_AUTH_SECRET`, привязка к `sessions.id` и `users.token_version`; middleware проверяет активную session, enabled user, текущую роль и token version из БД на protected routes.
- Current: refresh token хранится hash-ом в таблице `sessions`; browser flow получает `forge_refresh` как `HttpOnly; SameSite=Lax` cookie и `forge_csrf` как companion cookie, а `/api/v1/auth/refresh` и `/api/v1/auth/logout` требуют matching `X-CSRF-Token`; body `refresh_token` остаётся совместимым для CLI/API clients и legacy dashboard migration. Logout/rotate немедленно инвалидируют session-bound access JWT; rotation/reuse сериализуются по `family_id`, а повторное использование уже заменённого refresh token отзывает всю family и один раз повышает `users.token_version`.
- Current: пароли хранятся как `argon2id` hash в `user_credentials`.
- Target: key management и bootstrap owner procedure.

### 3.2 Эндпоинты

```
POST /api/v1/auth/login     — вход, выдача access + refresh
POST /api/v1/auth/refresh   — обновление access-токена
POST /api/v1/auth/logout    — выход, отзыв refresh session
```

### 3.3 Login lockout

- Current: in-process per-client limit 30 login attempts/minute.
- Current: login/denied события пишутся в audit.
- Target: persistent per-IP + per-user lockout, alerting и admin unlock flow.

### 3.4 MFA

- TOTP (RFC 6238) — future, интерфейс заложить в схему `users` при реализации.

## 4. Authorization

### 4.1 RBAC

Current middleware проверяет `Authorization: Bearer ...` при непустом `CICD_AUTH_SECRET`. Если секрет не задан или пустой, запросы пропускаются без principal. Глобальная роль задаёт максимум прав:

| Role | Permissions |
|------|-------------|
| `admin` | users/tokens и все mutation routes |
| `maintainer` | управление проектами, pipelines, platform resources в рамках project membership |
| `developer` | запуск/повтор jobs/pipelines и чтение ресурсов |
| `viewer` | только чтение большинства API |

- Project-owned routes дополнительно требуют `project_memberships`; `admin` имеет instance-wide bypass. Scoped PAT дополнительно ограничивает REST методы scopes `api:read`/`api:write`, project boundary через `project_id`, а Git Smart HTTP — scopes `git:read`/`git:write`. Tenant boundary, service-account tokens и scoped Git credentials — **Target approved**.
- Центральный PAT требует явных `ci-cd:read`/`ci-cd:write` для REST и Git. Отсутствие локального `token_id` не снимает ограничения. Пустые и посторонние PAT отклоняются до JIT; JWT scopes human session не являются PAT capabilities. Локальные PAT сохраняют точные `api:*`/`git:*` scopes.
- `/git/*` использует JWT/PAT principal и Git scopes; shared operator bypass удалён. Isolated trusted-local режим без `CICD_AUTH_SECRET` не предназначен для shared/public endpoint.

### 4.2 Middleware

```rust
// Current shape: simplified excerpt.
async fn require_auth(req: Request, next: Next) -> Result<Response, ApiError> {
    if state.auth_secret.is_none() {
        return Ok(next.run(req).await); // trusted-network mode
    }
    // verify JWT/PAT, active session, enabled user, route role policy and project membership
}
```

## 5. Secrets Management (Phase 7 — план)

### 5.1 Текущее состояние

Project secrets хранятся в `project_secrets`, encrypted at rest в формате `v1:nonce:payload`, ключ — `CICD_SECRETS_KEY` (base64 32 bytes). API/UI возвращают только metadata. Embedded runner расшифровывает секреты проекта перед выполнением job, добавляет их в env и маскирует значения в stdout/stderr logs.

### 5.2 Планируемое

- Scoped secret selection в DSL, environment/project policy, rotation и audit trail.
- Least-privilege runner lease вместо передачи всех project secrets.
- Маскирование stderr/stdout уже есть как best-effort, но target требует edge-case suite, redaction в audit/error/trace и запрет secret-like output.
- Интеграция с внешними vault (HashiCorp Vault, AWS Secrets Manager) — future.

### 5.3 Правила

- Никогда не коммитить credentials, токены, пароли.
- Runtime/config secrets — через env vars или secret manager; project secrets — через API/UI с `CICD_SECRETS_KEY`.
- `.env.example` содержит только плейсхолдеры.
- Перед push проверять, что в diff нет чувствительных данных.
- Ротация JWT/refresh секретов периодически.

## 6. Input Validation

### 6.1 Backend

- Все входящие DTO проверяются на пустоту (`trim().is_empty()`).
- `name` и `repository_url` — обязательные поля при создании проекта.
- `message` — обязательное поле при добавлении лога.
- UUID-параметры парсятся Axum (`Path<Uuid>`) — неверный формат = 400 Bad Request.
- Статусы задач проходят `serde`-десериализацию `JobStatus` enum — неверное значение = 400 Bad Request.
- Transition-правила валидируются доменно (`JobStatus::transition_to`).

### 6.2 Планируемое

- Полная DTO-валидация через `validator` crate (email format, URL format, length limits).
- Whitelist mime-types для загружаемых артефактов.
- Filename sanitization.
- Limit на размер лог-сообщения и количество строк.

### 6.3 Frontend

- Валидация форм через `zod` (планируется при реализации форм создания).
- Типобезопасные API DTO генерируются из `openapi/openapi.yaml` в `frontend/src/api/schema.d.ts`; handwritten API wrapper отвечает за headers, errors, binary upload/download и SSE.

## 7. SQL Injection Prevention

### 7.1 SQLx Parameterized Queries

Все SQL-запросы используют parameterized queries через `sqlx::query` с плейсхолдерами `$1`, `$2`, ...:

```rust
// ✅ Правильно — parameterized query
sqlx::query_as::<_, Project>(
    "INSERT INTO projects (id, name, repository_url, default_branch) \
     VALUES ($1, $2, $3, $4) \
     RETURNING id, name, repository_url, default_branch, created_at"
)
.bind(Uuid::new_v4())
.bind(input.name.trim())
.bind(input.repository_url.trim())
.bind(input.default_branch.unwrap_or_else(|| "main".into()))
.fetch_one(pool)
.await?
```

```rust
// ❌ Запрещено — string interpolation
let sql = format!("SELECT * FROM projects WHERE name = '{}'", input.name);
```

### 7.2 Правила

- Никогда не использовать `format!` для построения SQL-запросов с пользовательским вводом.
- Все значения передаются через `.bind()`.
- Имена таблиц и колонок — статические строки в коде, не из пользовательского ввода.
- `sqlx::raw_sql` используется только для статической DDL (миграции) — без пользовательского ввода.
- Compile-time проверка запросов (при включении `sqlx::macros`) — дополнительная защита.

### 7.3 Динамические запросы

При появлении динамических фильтров (search, sort) — использовать `sqlx::QueryBuilder`:

```rust
let mut query = sqlx::QueryBuilder::new("SELECT * FROM pipelines WHERE 1=1");
if let Some(status) = status_filter {
    query.push(" AND status = ").push_bind(status);
}
```

## 8. Transport

### 8.1 Текущее состояние

- HTTP без TLS остаётся development-путём.
- Для bounded internal deployment доступен `docker-compose.tls.yml`: Caddy на loopback завершает HTTPS собственной internal CA, сбрасывает direct API/Dashboard ports, выставляет trusted proxy headers, точный CORS origin и `CICD_AUTH_COOKIE_SECURE=true`.
- `/metrics` не публикуется Caddy profile; monitoring traffic остаётся в private network path.
- Public DNS/ACME, host firewall/VPN и доверие internal CA на клиентах — operator-owned prerequisites, а не свойства приложения.

### 8.2 Целевое ограничение

Internal TLS profile не закрывает tenant isolation, service-account/scoped Git credentials, mTLS runner identity или production network policy. Shared/public deployment требует этих независимых контуров и отдельной ingress review.

## 9. CORS

### 9.1 Текущее состояние

```rust
// api.rs
cors_layer_from_allowed_origins(std::env::var("CICD_CORS_ALLOWED_ORIGINS").ok().as_deref())
```

Пустой `CICD_CORS_ALLOWED_ORIGINS` оставляет permissive CORS для isolated local development. Непустой comma-separated список включает allowlist origins, явные методы/заголовки и `Access-Control-Allow-Credentials: true`; explicit `*` отклоняется при старте.

### 9.2 Production policy

```rust
let cors = CorsLayer::new()
    .allow_origin("https://cicd.example.com".parse::<HeaderValue>()?)
    .allow_methods([Method::GET, Method::POST, Method::PATCH, Method::DELETE])
    .allow_headers([header::CONTENT_TYPE, header::AUTHORIZATION, HeaderName::from_static("x-csrf-token")])
    .allow_credentials(true);
```

Конфигурация через `CICD_CORS_ALLOWED_ORIGINS` env var. Для shared/production deployment задайте точный origin Dashboard/reverse proxy; wildcard (`*`) не допускается. Browser refresh/logout использует `forge_refresh` + `forge_csrf` и `X-CSRF-Token`; в production включите TLS и `CICD_AUTH_COOKIE_SECURE=true`.

## 10. Rate Limiting

- Current: in-process fixed-window middleware ограничивает auth, API read/write, Git Smart HTTP, internal Git hook и artifact upload; key берётся из IP реального TCP peer без порта, а без socket metadata — общий `unknown`. `X-Forwarded-For`/`X-Real-IP` не доверяются и не создают новые buckets. За reverse proxy клиенты разделяют его бюджет; trusted-proxy policy требует отдельного решения.
- Target: trusted reverse-proxy limiter, distributed counters, per-account lockout для auth endpoints, request body/time/concurrency policy и alerting.

| Endpoint | Limit |
|----------|-------------|
| Login | current 30/min per client |
| Refresh | current 120/min per client |
| Internal Git hook | current 120/min per client |
| Git Smart HTTP | current 240/min per client |
| Artifact upload | current 60/min per client |
| API general | current 1200/min read, 600/min write per client |

## 11. Dependency Security

- Current: Cargo/npm обновляются вручную с полным workspace; GHA-only Dependabot configuration удалена вместе с workflows.
- Current: GitHub Actions workflows удалены. Docs/hygiene, Rust fmt/clippy/tests, real PostgreSQL integration, OpenAPI drift, frontend `openapi:check`, test/lint/build, secret scan, dependency audit, SBOM drift, image scan, release build и backward compatibility сохраняются как локальные checks по scope. Их исполнение и evidence подтверждаются для точного кандидата отдельно.
- Current: YAML compatibility path использует dependency alias `serde_yaml = { package = "yaml_serde" }`; resolved graph больше не содержит deprecated crate `serde_yaml` или `unsafe-libyaml`.
- Current: `RUSTSEC-2023-0071` игнорируется только после guard-команд `cargo tree -i sqlx-mysql --edges features --target all` и `cargo tree -i rsa --target all`; это компенсирует Cargo.lock false-positive от optional SQLx MySQL path, который не активен в Postgres-only build.
- Current: `cargo audit` может печатать allowed warnings `RUSTSEC-2026-0183`/`RUSTSEC-2026-0184` по `git2 0.20.4`; `git2 0.21.0` проверен и не компилируется на закреплённом Rust 1.88, поэтому remediation — совместимый upstream patch либо отдельный MSRV/toolchain bump.
- Current: container image scan выполняется helper-скриптом `scripts/scan_container_images.sh` по уже собранным backend/frontend images, использует pinned Trivy CLI image digest и блокирует critical fixable vulnerabilities.
- Target: добавить `cargo-deny` с license/source/ban policy, broader image severity/exception policy, SBOM release artifact, deeper history/container secret scanning и documented exceptions/remediation.
- Target: убрать `RUSTSEC-2023-0071` ignore после SQLx upgrade/замены macro path либо при любом намеренном включении MySQL/RSA.
- Target: pin container images до immutable digests там, где это нужно release policy.

## 12. Container Security

### 12.1 Backend Dockerfile

- Multi-stage build: `rust:1.88-slim` → `debian:bookworm-slim`.
- Non-root user: `uid 10001`.
- Минимальный финальный образ.

### 12.2 Frontend Dockerfile

- Multi-stage build: `node:22-bookworm-slim` → `nginx:1.31.4-alpine`.
- Статические файлы, без runtime Node.js.

### 12.3 PostgreSQL

- Официальный `postgres:17.6-alpine`.
- Порт не экспонировать в production (internal network only).

### 12.4 Рекомендации

- Read-only filesystem где возможно.
- Scan images with Trivy.
- No secrets в image layers.

## 13. Audit Logging

- Current: `audit_log` append-only table; legacy API возвращает последние 200
  событий, а отдельный page endpoint даёт полный журнал со stable ordering,
  bounded pagination, exact action filter и literal search.
- Current: login, denied request, runner, secret, artifact, environment, deployment, schedule, webhook, notification, user/token и часть pipeline/job mutations пишут события.
- Target: immutable authorisation context, tenant/project scope, export,
  retention policy и alerting.

## References

- `docs/ROADMAP.md` — фазы внедрения security-функций.
- `docs/ARCHITECTURE.md` — архитектура backend.
- `docs/DEPLOYMENT.md` — production deployment с reverse proxy.
- `docs/CODE_STYLE.md` — правила работы с секретами.
