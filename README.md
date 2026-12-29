<p align="center">
  <img src="docs/assets/forge-readme-banner.svg" alt="Forge CI/CD - self-hosted Git and pipeline control plane" />
</p>

<p align="center">
  <a href="#overview"><img src="https://img.shields.io/badge/Overview-0f3a4b?style=for-the-badge" alt="Overview" /></a>
  <a href="#capabilities"><img src="https://img.shields.io/badge/Capabilities-075985?style=for-the-badge" alt="Capabilities" /></a>
  <a href="#quick-start"><img src="https://img.shields.io/badge/Quick_Start-166534?style=for-the-badge" alt="Quick start" /></a>
  <a href="#visual-proof"><img src="https://img.shields.io/badge/Visual_Proof-365314?style=for-the-badge" alt="Visual proof" /></a>
  <a href="#safety"><img src="https://img.shields.io/badge/Safety-3f6212?style=for-the-badge" alt="Safety" /></a>
  <a href="#quality"><img src="https://img.shields.io/badge/Quality-334155?style=for-the-badge" alt="Quality" /></a>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Rust-2024-000000?style=flat-square&logo=rust&logoColor=white" alt="Rust 2024" />
  <img src="https://img.shields.io/badge/Axum-0.8-0f766e?style=flat-square" alt="Axum 0.8" />
  <img src="https://img.shields.io/badge/SQLx-0.8-1D4ED8?style=flat-square" alt="SQLx 0.8" />
  <img src="https://img.shields.io/badge/PostgreSQL-17-4169e1?style=flat-square&logo=postgresql&logoColor=white" alt="PostgreSQL 17" />
  <img src="https://img.shields.io/badge/React-19-0ea5e9?style=flat-square&logo=react&logoColor=white" alt="React 19" />
  <img src="https://img.shields.io/badge/Vite-6-646CFF?style=flat-square&logo=vite&logoColor=white" alt="Vite 6" />
  <img src="https://img.shields.io/badge/Tailwind-4-06B6D4?style=flat-square&logo=tailwindcss&logoColor=white" alt="Tailwind 4" />
  <img src="https://img.shields.io/badge/Docker-Compose-2496ED?style=flat-square&logo=docker&logoColor=white" alt="Docker Compose" />
</p>

---

> **Forge CI/CD** — self-hosted control plane для Git-репозиториев и CI/CD: bare Git hosting, Smart HTTP, push-triggered pipelines, Docker/shell jobs, artifacts, secrets, environments, reports, notifications и audit. Проект в стадии **MVP `0.1.x`**: до production hardening запускать только в trusted network или за reverse proxy.

<a name="overview"></a>

## Обзор и Snapshot

[Рабочие окружения разработки](docs/DEVELOPMENT_WORKSPACES.md) сохраняют
исходники, инструменты и данные между сессиями; их runtime управляется через
отдельный API/CLI и раздел проекта. Состояние поставки учитывается отдельно.

| Поле | Значение |
|---|---|
| Backend | Rust 2024, Axum 0.8, SQLx 0.8 |
| Frontend | React 19, Vite 6, Tailwind CSS 4, shadcn/ui |
| Data | PostgreSQL 17 |
| Runtime | Docker Compose, embedded Docker/shell runner, Git Smart HTTP |
| Порты | repository-local: dashboard/Git proxy `22802`, API/direct Git `22801`, PostgreSQL `22543` (loopback); Base umbrella: dashboard `7712`, API `7711` |
| License | FerrPOINT Proprietary Source-Available Evaluation License v1.0 |

<a name="capabilities"></a>

## Возможности

| Feature | Статус |
|---|---|
| Projects, pipelines, stages, jobs и bounded logs | Current verified |
| Immutable pipeline plan snapshots | Current verified MVP |
| Bare Git hosting + Smart HTTP + `post-receive` trigger | Current verified |
| Branch/tag browser, compare и pull request flow | Current verified |
| Artifacts до 50 MiB в local storage с SHA-256 и retention cleanup | Current verified MVP |
| Secrets encrypted at rest с runner injection и stdout masking | Current verified |
| Environments, protected approvals, rollback records, reports и audit trail | Current verified MVP |
| HTTP-only CLI для runtime и platform operations | Current verified MVP |
| Auth/RBAC с `CICD_AUTH_SECRET` | Current verified |
| Configurable CORS allowlist | Current verified MVP |
| Liveness, DB-aware readiness и Prometheus metrics | Current verified |
| Dependency audit, secret scan и SBOM drift gate | Local verified gate (scripts/), вне CI |
| Browser E2E и all-route axe smoke на реальном Compose stack | Current verified MVP |
| RU/EN Dashboard i18n contract parity и динамические status/action keys | Current verified MVP |
| Seeded API/Dashboard performance smoke budgets | Current verified MVP |
| Schedules, outgoing webhooks, in-app/SSE notifications | MVP |
| External adapters, tenant isolation, distributed runners | Target approved |

| Статус | Значение |
|---|---|
| Current verified | Реализовано и подтверждено тестами, CI, screenshots или runbook evidence. |
| MVP | Работает для bounded local сценариев, без distributed guarantees. |
| Target approved | Принято как целевое требование, но не реализовано полностью. |

<a name="quick-start"></a>

## Быстрый старт

```bash
cp .env.example .env
echo "CICD_SECRETS_KEY=$(openssl rand -base64 32)" >> .env
docker compose up --build -d
curl -fsS http://127.0.0.1:22801/api/v1/health
curl -fsS http://127.0.0.1:22801/api/v1/readiness
```

Dashboard: `http://127.0.0.1:22802`.

```bash
curl -X POST http://127.0.0.1:22801/api/v1/repositories \
  -H 'content-type: application/json' \
  -d '{"name":"my-service"}'

git clone http://127.0.0.1:22802/git/my-service.git
# добавить .forge-ci.yml, commit, push через Dashboard/Git proxy
git push
```

Configuration: [docs/ENV.md](docs/ENV.md). CLI: [docs/CLI.md](docs/CLI.md).

<a name="entrypoints"></a>

## Точки входа

| Назначение | Точка входа |
| --- | --- |
| Git, pipelines и runner | Forge Web и REST API |
| CLI | `cargo build --locked -p cicd-cli` · [команды](docs/CLI.md) |
| Схема | [OpenAPI](openapi/openapi.yaml) |

<a name="visual-proof"></a>

## Визуальные доказательства

Актуальные снимки production от 29 декабря 2026 года, 1920×1080, тёмная тема. [Маршруты, образы и SHA256](docs/screenshots/pdlc93-gallery.md).

### Дашборд CI/CD (`wide`)

![Дашборд CI/CD](docs/screenshots/1920x1080/pdlc93-wide.jpg)

### Настройки CI-конфигурации (`reading/form`)

![Настройки CI-конфигурации](docs/screenshots/1920x1080/pdlc93-reading.jpg)

### Пайплайн и журнал исполнения (`detail`)

![Пайплайн и журнал исполнения](docs/screenshots/1920x1080/pdlc93-detail.jpg)

### Ранее собранные материалы

#### Общий Header (2026-10-01)

[Полноширинный Header CI/CD](docs/screenshots/2026-10-01-platform-header/desktop-light-1920.png)

Свежая no-mock проверка общего Header: три темы, 320–2560 px, keyboard/touch,
runtime-каталог и центральный выход. [Mobile, wide, меню и fingerprints](docs/screenshots/2026-10-01-platform-header/README.md).
Изображения отдельных рабочих страниц ниже относятся к предыдущему UI snapshot;
они не подменяют актуальную Header-приёмку или окончательный release gate.

Представительные кадры сняты на реальных маршрутах при `1920x1080` с seeded-
данными и default theme. Responsive QA, включая `375px`, ведётся отдельно в
тестах и screenshot manifest.

#### Дашборд

[Дашборд](docs/screenshots/02-dashboard.png)

#### Настройки

[Настройки](docs/screenshots/07-settings.png)

#### Детали пайплайна

[Детали пайплайна](docs/screenshots/06-pipeline-detail.png)

Полный список маршрутов и responsive capture metadata: [визуальный manifest](docs/assets/screens/manifest.md).

#### Diff конкретного pull-запроса

[Diff конкретного pull-запроса](docs/screenshots/22-pr-diff.png)

#### Секреты проекта

[Секреты проекта](docs/screenshots/14-secrets.png)

#### Раннеры

[Раннеры](docs/screenshots/13-runners.png)

#### Окружения

[Окружения](docs/screenshots/15-environments.png)

#### Артефакты

[Артефакты](docs/screenshots/21-artifacts.png)

#### Логи джоба

[Логи джоба](docs/screenshots/33-job-logs.png)

#### Аудит

[Аудит](docs/screenshots/19-audit-log.png)

#### Подтверждение удаления проекта

[Подтверждение удаления проекта](docs/screenshots/24-project-delete-confirm.png)

Расширенный визуальный реестр (desktop routes, action states, responsive modes и
условия съёмки): [docs/assets/screens/manifest.md](docs/assets/screens/manifest.md).

<a name="architecture"></a>

## Архитектура

```mermaid
flowchart TD
    Dev[Developer git push] --> Git[Smart HTTP + bare repo]
    Git --> Hook[post-receive hook]
    Hook --> Pipe[Pipeline orchestrator]
    Pipe --> Plan[Immutable pipeline plan]
    Pipe --> Runner[Embedded runner / forge-runner]
    Runner --> Logs[Job logs + artifacts]
    API[Axum API] --> DB[(PostgreSQL)]
    UI[React dashboard] --> API
    Plan --> DB
    Pipe --> DB
    Runner --> DB
    API --> Notify[Schedules, webhooks, in-app/SSE]
```

### Карта проекта

```text
CI-CD/
├── Cargo.toml / Cargo.lock # Rust workspace backend и CLI
├── backend/           # API, domain, Git hosting, runner, store
├── cli/               # cicd-cli и tests
├── frontend/          # React dashboard с generated API hooks
├── docs/              # architecture, contracts, operations, quality, screenshots
├── scripts/           # documentation и verification helpers
├── docker-compose.yml # postgres + backend + frontend
└── justfile           # локальные workflow-команды
```

<a name="safety"></a>

## Границы доверия

- Если `CICD_AUTH_SECRET` отсутствует или пуст, API и Dashboard работают в trusted-network mode без auth enforcement.
- С `CICD_AUTH_SECRET` включаются login/JWT/scoped PAT, session-bound access JWT, refresh cookie + CSRF, refresh rotate/logout/revoke, session-family reuse revocation, global roles, project membership RBAC и Git Smart HTTP read/write проверки для linked projects.
- Tenant isolation, service-account tokens и scoped Git credentials остаются target hardening; loopback-only Caddy internal-CA TLS profile доступен в `docker-compose.tls.yml`, публичный ingress/ACME и network policy остаются за оператором.
- CORS пермиссивен только когда `CICD_CORS_ALLOWED_ORIGINS` пуст для изолированной разработки. TLS profile выводит явный origin и включает secure cookies; in-process rate limiting не заменяет reverse-proxy или distributed limiting.
- Embedded runner записывает владение job-ами в `job_leases`, инжектит только объявленные secrets, собирает объявленные artifact-файлы и реконсиалит истёкшие leases. Внешний runner protocol MVP: register/heartbeat/bounded long-poll с in-process + PostgreSQL `LISTEN/NOTIFY` wakeup/ack/renew/`secrets:resolve`/artifact upload/logs/complete с bearer runner credentials и lease tokens; `forge-runner` работает отдельным shell-runner процессом, держит active-lease heartbeat во время команд, пишет stdout/stderr в attempt-owned logs, резолвит secrets и загружает артефакты. Maintenance loop реькеит unacknowledged offers после `ackDeadline`, фейлит dispatch-eligible queued jobs после queue timeout при отсутствии совместимого execution path и переводит stale online runners в offline. Richer log chunks, Kubernetes isolation и продвинутый runner pool/protected-tag policy — target work.
- Pipeline trigger хранит immutable `pipeline_plans` snapshots для current `legacy-linear` и v1 `jobs.needs` DAG plans; policy diagnostics/job-level dispatch — target hardening.
- GitHub Actions workflows удалены. Docs/hygiene, backend fmt/clippy/unit/integration на disposable PostgreSQL, OpenAPI drift, frontend unit/lint/build, dependency audits, secret scan, SBOM drift, Trivy и browser E2E запускаются локально по затронутому scope; результаты фиксируются для точного кандидата.
- Локальные artifacts получают SHA-256 metadata и дефолтную 30-дневную expiry через `CICD_ARTIFACT_RETENTION_DAYS`; expired/purged artifacts не скачиваются, retention worker чистит локальные файлы. Object storage, legal hold и tenant/object isolation — target hardening.
- Protected environments создают pending deployment records, хранят append-only approval decisions и запускают linked deployment pipeline только после `required_approvals`; rollback создаёт отдельную `rollback_of_id` запись.
- Schedules, outgoing webhooks и `in_app`/`sse` notifications работают как MVP local delivery.
- `forge-delivery` выполняет privileged owner-local static-artifact publication,
  actual HTTP identity/health/acceptance checks и last-confirmed rollback.
  [Evidence и ограничения](docs/TASK_DELIVERY_VERIFICATION.md): это локальный
  компонент, authoritative SDLC dispatch остаётся закрытым.
- Outbox delivery history, attempt log и failed-delivery requeue — bounded MVP; inbound provider webhooks, external notification adapters и crash-safe distributed delivery guarantees не завершены.

Полный current-state срез: [docs/CURRENT_STATE.md](docs/CURRENT_STATE.md). Security policy: [SECURITY.md](SECURITY.md).

<a name="quality"></a>

## Качество и проверки

| Проверка | Команда |
|---|---|
| Docs integrity + README contract | `python3 scripts/verify_docs.py --all` |
| Stack up/down | `just up` / `just down` |
| Health / readiness | `just health` / `just readiness` |
| Backend tests | `just test-backend` |
| Frontend tests | `just test-frontend` |
| Frontend build | `just build-frontend` |
| Browser E2E/a11y/perf smoke | `cd frontend && pnpm e2e` |
| Secret scan | `python3 scripts/scan_secrets.py` |
| SBOM drift | `python3 scripts/generate_sbom.py --check` |
| Container image scan | `bash scripts/scan_container_images.sh forge-cicd-backend:ci forge-cicd-frontend:ci` |

## Документы

[Общий UI и управляемый брендинг Base](docs/shared-design-system.md).

Штатная регистрация, изоляция и восстановление локальных jobs описаны в
[Compose runner](docs/COMPOSE_RUNNER.md).

| Аудитория | Документы |
|---|---|
| Overview | [docs/README.md](docs/README.md), [docs/CURRENT_STATE.md](docs/CURRENT_STATE.md), [docs/ROADMAP.md](docs/ROADMAP.md) |
| User/owner | [docs/USER_GUIDE.md](docs/USER_GUIDE.md), [docs/PRODUCT_REQUIREMENTS.md](docs/PRODUCT_REQUIREMENTS.md) |
| Developer | [docs/DEVELOPMENT_GUIDE.md](docs/DEVELOPMENT_GUIDE.md), [docs/API.md](docs/API.md), [docs/DATA_MODEL.md](docs/DATA_MODEL.md), [docs/ENV.md](docs/ENV.md), [docs/CLI.md](docs/CLI.md), [docs/LIBRARIES.md](docs/LIBRARIES.md) |
| Operator | [docs/OPERATIONS.md](docs/OPERATIONS.md), [docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md), [docs/SLO.md](docs/SLO.md), [docs/METRICS.md](docs/METRICS.md), [docs/DISASTER_RECOVERY.md](docs/DISASTER_RECOVERY.md), [docs/INCIDENT_RESPONSE.md](docs/INCIDENT_RESPONSE.md) |
| Architecture | [docs/ARCHITECTURE_INDEX.md](docs/ARCHITECTURE_INDEX.md), [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md), [docs/FUNCTIONAL_ARCHITECTURE.md](docs/FUNCTIONAL_ARCHITECTURE.md), [docs/AUTHORIZATION.md](docs/AUTHORIZATION.md), [docs/RUNNER_ARCHITECTURE.md](docs/RUNNER_ARCHITECTURE.md), [docs/AUTOMATION_ARCHITECTURE.md](docs/AUTOMATION_ARCHITECTURE.md), [docs/STORAGE_ARCHITECTURE.md](docs/STORAGE_ARCHITECTURE.md), [docs/DELIVERY_ARCHITECTURE.md](docs/DELIVERY_ARCHITECTURE.md), [docs/ADR.md](docs/ADR.md), [docs/contracts](docs/contracts), [docs/architecture](docs/architecture) |
| Executable specs | [docs/IMPLEMENTATION_CONTRACTS.md](docs/IMPLEMENTATION_CONTRACTS.md), [docs/MIGRATION_EXECUTION_SPEC.md](docs/MIGRATION_EXECUTION_SPEC.md), [docs/AUTH_IMPLEMENTATION_SPEC.md](docs/AUTH_IMPLEMENTATION_SPEC.md), [docs/EXECUTION_AUTOMATION_IMPLEMENTATION_SPEC.md](docs/EXECUTION_AUTOMATION_IMPLEMENTATION_SPEC.md) |
| Quality/security | [docs/TEST_PLAN.md](docs/TEST_PLAN.md), [docs/TRACEABILITY.md](docs/TRACEABILITY.md), [docs/THREAT_MODEL.md](docs/THREAT_MODEL.md), [docs/RISK_REGISTER.md](docs/RISK_REGISTER.md), [docs/ACCESSIBILITY.md](docs/ACCESSIBILITY.md), [docs/THIRD_PARTY.md](docs/THIRD_PARTY.md), [SECURITY.md](SECURITY.md) |
| Policy | [CONTRIBUTING.md](CONTRIBUTING.md), [SUPPORT.md](SUPPORT.md), [CHANGELOG.md](CHANGELOG.md), [LICENSE](LICENSE) |

<a name="license"></a>

## Лицензия

Proprietary source-available. Not open source. Viewing/evaluation only.

Commercial, production, resale, redistribution, SaaS/hosting use require written license from FerrPOINT. См. [LICENSE](LICENSE), [NOTICE](NOTICE) и [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

Нормативные термины и зависимости: [PDLC и интеграция с Base](docs/PDLC_BASE_INTEGRATION.md).


### Общий бюджет host для runner jobs

Опциональный операторский `CICD_RUNNER_CGROUP_PARENT` задаёт именованный systemd
slice, например `pdlc4.slice`. Transfer, job и сервисы временного deployment
получают общий `cgroup_parent`; deployment readback проверяет настоящий
`HostConfig.CgroupParent`. Slice должен существовать на Docker host и иметь
нужные CPU/RAM budgets. Параметр не передаётся окружению job. Без параметра
сохраняется прежнее поведение; индивидуальные ограничения resource class остаются.

## Разработка UI со справочником Base

[Порядок для разработчика и ИИ](https://github.com/FerrPOINT/services-base/blob/ae2b41291eee5af752daff89f760fba5aff41783/base-modules/ui/reference/guides/agent.md): версия UI → check → поиск/карточка
→ один пример → интеграция → проверка поведения.
Из корня подготовленного React-продукта: `pnpm --dir frontend exec pdlc-ui`.
Полный каталог и запуск Storybook/API для offline-поиска не нужны. Общие
компоненты и брендинг исправляются в Base, данные и правила остаются у продукта.

## Единое пространство PDLC

[Согласованная M:N-модель и план](docs/plans/unified-spaces-20261019.md): реализация в работе. Source, tests,
миграция, образы и live dev acceptance учитываются раздельно; документация цели
не подтверждает установленную политику.

## Единое пространство: source candidate

[Human Git admission](docs/adr/0034-git-common-space-admission.md) использует Admin
и общий SDK, сохраняет исходный deadline до native IO/ref preparation.
Migration0097 выключена по умолчанию; partial activation запрещена.
[Матрица](docs/UNIFIED_SPACE_SURFACES.md) отдельно показывает REST/machine/V3,
полный cohort, миграцию, rollback и live gates. Source test не означает,
что эти изменения уже установлены.

Глобальный [repository catalog read](docs/adr/0035-repository-catalog-read-admission.md)
также opt-in: SQL admission до count/page, original proof до body handoff.
Detail и group repositories list также используют тот же proof.
[Git-браузер и PR read](docs/adr/0036-repository-browse-read-admission.md) подготовлены
отдельным source candidate; их native qualification пока остановлена resource
preflight. PR write/merge, sync и остальные REST endpoints остаются gates.

[Запись PR и original deadline](docs/adr/0037-pull-request-write-admission.md) —
следующий opt-in source candidate: role/lifecycle locks, atomic number+PR,
detached native owner и exact ref preparation. Native qualification в работе.
GET task links использует repository read admission, POST — write permit;
[Durable merge recovery](docs/adr/0038-durable-pull-merge-recovery.md) добавляет
сохранённое намерение и readback без повторной публикации. Это source candidate.
CI/sync/machine и полный serving cohort остаются gates.

## Локальные проверки

GitHub Actions automation удалена: PR и push не запускают workflows.
Штатные команды quality/security/API/data проверок сохранены; выбранный набор
и его evidence выполняет и фиксирует владелец задачи. Команды приведены в
[руководстве разработки](docs/DEVELOPMENT_GUIDE.md#ci-гейты).

Полные workspace, PostgreSQL/integration и браузерные E2E запускаются вручную
по соответствующему поручению. Быстрые unit, format, typecheck и lint не заменяют
необходимую integration/live/E2E приёмку. Forge/Jenkins automation этим
изменением не включается; приложение, runtime и test contracts не меняются.
