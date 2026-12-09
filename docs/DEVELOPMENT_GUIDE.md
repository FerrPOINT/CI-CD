# Руководство по разработке Forge CI/CD

## Kubernetes baseline и миграции

[ADR-0042](adr/0042-production-migration-chain.md) описывает объединённый baseline,
выбор SQLx history и запрет подмены checksums. Проверки native executor:
[disposable qualification](KUBERNETES_EXECUTOR_NATIVE_TEST.md),
[server canary](KUBERNETES_SERVER_CANARY.md),
[recovery до подтверждённой отправки](KUBERNETES_UNSUBMITTED_RECOVERY.md).
Каждая поверхность имеет отдельное evidence; source merge не является runtime-приёмкой.

## Несколько подключений синхронизации

[ADR-0040](adr/0040-multiple-repository-sync-connections.md) сохраняет старые UUID
и добавляет независимые подключения. Регрессии `multiple_sync` в `integration_db`
проверяют populated migration 0105→0106, сохранение ciphertext и original-key
readback, архивные/frozen записи и восстановление guards, CAS, отдельные credentials,
раздельную историю, отказ чужого repository UUID, конкурентные scheduler/claim,
отключение одного подключения и приоритет recovery над следующим подключением.
Дополнительные регрессии проверяют более старое queued-подключение при running/
stopping/reconciling соседе, очередь из 101 подключения без вытеснения другого
репозитория, одновременный CAS создания, original-key replay после ротации токена,
конкурентную коллизию UUID между репозиториями и остановку с unknown Git intent.

В собственном временном Compose-проекте с disposable `CICD_TEST_DATABASE_URL`:

```bash
cargo test --release --locked --features integration --test integration_db multiple_sync -- --test-threads=1
```

`multiple_sync_real_https_workers_relay_between_independent_connections` запускается
отдельно с `--ignored` и `FORGE_SYNC_PRIVATE_TLS_QA=1`, только внутри disposable
root QA-контейнера. Два настоящих worker-процесса передают Git refs двум HTTPS
репозиториям с разными credentials и проверяют последующую автоматическую передачу
входящего fast-forward через Forge. Проверяются терминальные receipts, завершение
цепочки автоматических no-op и конфликт разошедшихся внешних веток: успешный
входящий fast-forward первого подключения сохраняется, второе получает конфликт
без перезаписи refs. Локальный CA удаляется вместе с fixture.
Это настоящий Git HTTPS и имитация провайдера; проверкой GitHub.com/GitLab сервера
внешнего оператора такой тест не является.

Frontend: `repository-sync.test.ts`, `pages/repository-syncs/index.test.tsx`,
`repository-sync-multiple.spec.ts`. Изолированный Playwright entrypoint проверяет
два подключения одного репозитория, сохранение connection_id в URL/контроллерах,
раздельную историю и доступность таблицы при 375/768/1440/1920/2560 px. Fixtures
не входят в production bundle и не обращаются к установленным API. React-регрессия
проверяет отсутствие переноса токена, черновика и неизвестной операции сохранения
между подключениями одного репозитория.

Этот документ описывает воспроизводимый локальный цикл разработки и проверки. Он не заменяет нормативные контракты: порядок источников и статус утверждений определены в [DOCUMENTATION GOVERNANCE](DOCUMENTATION_GOVERNANCE.md). Фактически работающие возможности перечислены в [CURRENT STATE](CURRENT_STATE.md); код, committed migrations и OpenAPI после их появления имеют приоритет над этим guide.

## Статусы

Перед коммитом и публикацией используйте [проверку Git-гигиены](REPOSITORY_HYGIENE.md).

### Scoped Runner Recovery Source Gate

`cargo test --locked -p cicd-server --lib runner_workspace`, binary unit tests
`--bin forge-runner`, `--test runner_binary_contract` и PostgreSQL integration
`runner_terminal_receipt_is_owned_durable_and_does_not_acknowledge_expiry`
проверяют journal/reopen/conflicts, retained unknown execution, offline CLI,
restart readback, отсутствие duplicate POST, чужую/revoked credential, expired
lease и old attempt identity после retry. DB-тест также выполняет curl к
настоящему ephemeral Axum HTTP listener. Тот же DB/API-тест запускает настоящий
`forge-runner` в отдельных процессах: readback с сохранением workspace, повторный
readback перед cleanup, затем отказ cleanup/poll при server expiry и revoked
credential даже с сохранённым локальным ACK. Счётчики HTTP подтверждают только
семь GET и ни одного completion POST или нового work poll в этой recovery-фазе.
Embedded pin/prepare-failure regressions
проверяют прежний cleanup и сохранение foreign папки. Это source/component
evidence, не автономный installed SDLC или подтверждение process-tree sandbox.
Fault injection OS `wait()` failure и полная crash/power-loss приёмка остаются
отдельными gates; source не превращает неизвестное завершение в ACK.

### Live Header Gate

`SDLC_LIVE_QA=1 SDLC_QA_SESSION_FILE=/private/qa-session.json
E2E_BASE_URL=http://localhost:7712 pnpm e2e platform-header-live.spec.ts`
проверяет новый общий Header на работающем umbrella QA-стенде, без подмены API.
Секреты читаются из приватного файла, trace/video отключены. Проверка включает
99 route/theme/width сочетаний (320–2560 px), реальный каталог, keyboard/touch,
focus и выход через Central Auth. Full-page evidence пишется в локальный
gitignored каталог; `SDLC_HEADER_EVIDENCE_DIR` переопределяет его путь.
Этот gate не заменяет общий SSO, backend/PG, security и финальный release smoke.

- **Current verified** -- команда, пакет или проверка существуют в текущем checkout и используются runtime/CI.
- **Configuration only** -- сущность или экран можно настроить, но execution/delivery не реализованы.
- **Target approved** -- требование принято ADR или контрактом, но не должно выдаваться за работающую возможность.

## Быстрый старт

### Требования

Для полного Docker-цикла достаточно Docker Engine с Compose plugin, `curl` и (опционально) `just`. Локальный режим дополнительно требует Rust 1.88, Node.js 22.20.0 и pnpm 10.28.1. Версии runtime и образов зафиксированы в `docker-compose.yml`, `backend/Dockerfile` и `frontend/package.json`.

Перед первым запуском создайте только локальный файл конфигурации:

```bash
cd /opt/dev/CI-CD
cp .env.example .env
# Замените development-only значения перед общим или удалённым запуском.
docker compose config -q
just up
just health
just readiness
```

`just up` выполняет `docker compose up --build -d`. После изменения Dockerfile, образа или env пересоздавайте сервисы командой `docker compose up -d` (с `--build`, если менялся образ); не используйте `docker compose restart` для применения этих изменений.

Полезные текущие recipes из `justfile`:

```bash
just                 # список recipes
just up              # собрать и запустить весь stack
just logs            # docker compose logs -f
just health          # GET /api/v1/health
just readiness       # GET /api/v1/readiness (PostgreSQL + SQLx migrations)
just down            # остановить stack
just test-backend    # cargo test в rust:1.88-bookworm
just test-frontend   # Vitest на хосте
just build-frontend  # TypeScript check и Vite build на хосте
```

### Адреса и порты

| Сервис | Адрес по умолчанию | Источник настройки | Статус |
|---|---|---|---|
| API и Git Smart HTTP | `http://127.0.0.1:22801` | `CICD_API_PORT`, `CICD_BIND` | Current verified |
| Dashboard в Compose | `http://127.0.0.1:22802` | `CICD_WEB_PORT` | Current verified |
| Dashboard в Vite dev mode | `http://127.0.0.1:5173` | Vite | Current verified |
| PostgreSQL 17 | `127.0.0.1:22543` | `CICD_DATABASE_PORT` | Current verified |

Vite proxy направляет `/api` на `http://localhost:22801`; отдельная frontend env-переменная для API в текущем режиме не нужна. PostgreSQL Compose-профиля привязан к `127.0.0.1`, а API и Dashboard защищены только при непустом `CICD_AUTH_SECRET`: включаются JWT/PAT, session-bound access invalidation, route roles, project membership enforcement и Git Smart HTTP read/write checks по связанному проекту. Это допустимо только для изолированной локальной разработки или закрытого shared-контура; ограничения и известные риски перечислены в [CURRENT STATE](CURRENT_STATE.md).

### Переменные окружения

Используйте только переменные с префиксом `CICD_`; `.env` не коммитится. `.env.example` содержит безопасный шаблон, а полный справочник владельцев, defaults и последствий ротации ключей находится в [ENV](ENV.md).

| Группа | Основные переменные | Когда нужны |
|---|---|---|
| Compose database | `CICD_DATABASE_USER`, `CICD_DATABASE_PASSWORD`, `CICD_DATABASE_NAME`, `CICD_DATABASE_PORT` | PostgreSQL в Compose |
| Публикация сервисов | `CICD_API_PORT`, `CICD_WEB_PORT`, `CICD_BIND` | Изменение host port или bind address |
| Прямой backend запуск | `CICD_DATABASE_URL`, `RUST_LOG` | Сервер запущен вне Compose |
| Git и embedded runner | `CICD_GIT_ROOT`, `CICD_GIT_INTERNAL_TOKEN`, `CICD_EMBEDDED_RUNNER_ENABLED`, `CICD_RUNNER_MODE`, `CICD_RUNNER_KEEP_WORKSPACE` | Local Git hosting и встроенное выполнение job |
| External runner | `CICD_API_URL`, `CICD_RUNNER_REGISTRATION_TOKEN`, `CICD_RUNNER_CREDENTIAL`, `CICD_RUNNER_NAME`, `CICD_RUNNER_TAGS`, `CICD_RUNNER_TOTAL_SLOTS`, `CICD_RUNNER_POLL_INTERVAL_SECONDS`, `CICD_RUNNER_NO_CHECKOUT`, `CICD_RUNNER_WORK_DIR`, `CICD_RUNNER_KEEP_WORKSPACE` | Отдельный `forge-runner` shell process поверх runner protocol MVP |
| Secrets и artifacts | `CICD_SECRETS_KEY`, `CICD_ARTIFACTS_DIR` | Project secrets и локальные artifacts |
| CLI | `CICD_API_URL`, `CICD_API_TOKEN`, `CICD_TIMEOUT_SECONDS`, `CICD_OUTPUT` | `cicd-cli` вне контейнера |

Не передавайте пароль БД, bearer token, `CICD_SECRETS_KEY` или production URL в команды shell history, fixture, screenshot либо PR. Для общего deployment обязательно задайте уникальный `CICD_GIT_INTERNAL_TOKEN`; пустое значение оставляйте только для isolated local development, а legacy `forge-internal-dev-token` backend отклоняет при старте. Генерация ключей и политика ротации описаны в [ENV](ENV.md).

### Локальный режим без контейнеров приложения

Поднимите только БД и запустите два процесса в отдельных terminals:

```bash
cd /opt/dev/CI-CD
docker compose up -d postgres

# Terminal 1
cd backend
CICD_DATABASE_URL='postgresql://cicd:<password>@127.0.0.1:22543/cicd' \
  CICD_BIND=127.0.0.1:22801 \
  cargo run --bin cicd-server

# Terminal 2
cd frontend
pnpm install --frozen-lockfile
pnpm dev
```

Текущий backend применяет committed SQLx migrations из `backend/migrations/` при старте. `cicd-migrate` существует как отдельный migration binary; production target остаётся строже: pre-runtime migration under owner role, verify-only startup и runtime role без DDL.

### Внешний `forge-runner` shell MVP

Embedded runner включён по умолчанию. Чтобы проверить внешний процесс, отключите embedded execution и запустите runner отдельно:

```bash
CICD_EMBEDDED_RUNNER_ENABLED=false cargo run --bin cicd-server

CICD_API_URL=http://127.0.0.1:22801 \
  CICD_RUNNER_REGISTRATION_TOKEN="$CICD_RUNNER_REGISTRATION_TOKEN" \
  cargo run --bin forge-runner -- --once
```

В Compose доступен профиль `external-runner`:

```bash
CICD_EMBEDDED_RUNNER_ENABLED=false docker compose --profile external-runner up --build
```

Current `forge-runner` регистрируется или использует `CICD_RUNNER_CREDENTIAL`, heartbeat-ит capacity/tags/capabilities, получает compatible `LeaseOffer` через durable `job_queue` claim с `required_tags ⊆ runner.tags`, current `shell` executor compatibility и bounded `waitSeconds` long-poll wakeup через process-local signal + PostgreSQL `LISTEN/NOTIFY`, клонирует `workspace.checkoutUrl`, после ack получает only declared `attempt.secrets`, держит active-lease heartbeat во время выполнения, выполняет команды shell с secret env, загружает only declared `attempt.artifacts` files, отправляет stdout/stderr в attempt-owned `job_logs` с masking, poll-ит cancel control signal и отправляет terminal result. Когда embedded runner выключен, backend всё равно запускает maintenance loop для ack-timeout requeue, expiry/missing lease и stale-runner offline reconciliation. Idempotent chunked logs, Kubernetes isolation, pool/protected-tag policy and advanced capability matching remain target; resumable artifact sessions, per-project dispatch cap and Docker seccomp/resource classes are current.

Временный транспортный сбой idle `heartbeat` до заголовков ответа повторяется
в постоянном режиме после текущего интервала опроса с минимумом в одну
секунду. Задание запрашивается после успешного heartbeat. Явные HTTP-отказы
и первый сбой в режиме `--once` возвращаются вызывающей стороне.

После обрыва `work:poll` до получения задания постоянный раннер ждёт остаток
интервала опроса, минимум одну секунду, и снова проходит допуск и heartbeat.
Forge повторно выдаёт неподтверждённое задание после `ackDeadline`. Ошибка
HTTP, полный некорректный ответ и сбой опроса в `--once` завершают вызов
с ошибкой. Операции с полученным lease работают по обычному протоколу.

## Карта workspace и пакетов

### Scoped workspace checks, source slice 2026-10-03

```bash
cargo test --locked -p cicd-server --lib runner_workspace -- --test-threads=1
cargo test --locked -p cicd-server --lib docker_execution_uses_the_declared_image -- --test-threads=1
cargo test --locked -p cicd-server --bin forge-runner -- --test-threads=1
cargo test --locked -p cicd-server --features integration --test integration_db embedded_workspace_uses_pin -- --test-threads=1
cargo test --locked -p cicd-server --features integration --test integration_db embedded_runner_closes_lease_when_prepare_fails -- --test-threads=1
cargo clippy --locked -p cicd-server --lib --bin forge-runner -- -D warnings
```

Integration tests используют собственную PostgreSQL test database и схемы, никогда
принятые runtime volumes. Git fixture с двумя commits проверяет checkout старого pin
при новом branch HEAD. Также проверяются сохранение чужой старой папки, failed retry
с новой generation, marker/link denial, запрет no-checkout bypass и потеря completion
response. HTTP ACK fixture не доказывает live owner integration. Эти быстрые source
checks не заменяют общий release gate или автономную SDLC acceptance.

Результат 2026-10-03: 21 scoped тест PASS (4 physical IO, 1 Docker arguments,
14 external runner, 2 PostgreSQL17.6 integration), scoped clippy для lib/bin и
изменённого integration target PASS, fmt и docs links/anchors/canonical/orphans PASS.
Secret scan: 440 text files PASS. Ни deployment, ни live seven-agent scenario,
ни общий release build этим evidence не подтверждены.

| Путь / package | Ответственность | Статус |
|---|---|---|
| `backend/Cargo.toml` | Cargo workspace root, общие Rust dependencies; members `.` / `domain` / `cli` | Current verified |
| `backend/` -- `cicd-server` | Axum control plane, HTTP routes, SQLx store, Git hosting, embedded runner и composition root | Current verified |
| `backend/src/bin/forge-runner.rs` | Отдельный shell-runner process для runner protocol MVP | Current verified MVP |
| `backend/domain/` -- `cicd-domain` | Чистые доменные типы и state machine `JobStatus` | Current verified |
| `backend/cli/` -- `cicd-cli` | HTTP-only CLI для runtime и platform операций; runtime binary не линкует server code, test-only harness использует server crate только как disposable HTTP fixture | Current verified MVP |
| `backend/tests/` | no-DB API/domain contracts, `integration_db` real PostgreSQL suite; `tests/sql/init-roles.sql` для runtime role fixture | Current verified |
| `backend/cli/tests/` | CLI contract tests для command groups/help/global flags/platform mutations и real HTTP/API/PostgreSQL smoke | Current verified |
| `backend/docker-compose.test.yml` | Ephemeral PostgreSQL 17 fixture без host port | Current verified fixture |
| `frontend/` -- `cicd-dashboard` | React SPA, Vite, Tailwind, i18n, pages/widgets/entities/shared UI | Current verified |
| `frontend/src/api/` | Typed API wrapper/hooks + generated OpenAPI DTO `schema.d.ts` | Current verified |
| `frontend/src/api/schema.d.ts` | Generated OpenAPI types from `openapi/openapi.yaml` | Current verified |
| `backend/migrations/`, `backend/migration/` -- `cicd-migrate` | Immutable SQL migrations и migration tool | Current verified |
| `backend/api/` -- `cicd-api` | Routes/DTO/OpenAPI annotations как отдельная граница | Target approved |

Целевая декомпозиция `domain -> app -> infra -> api -> server` описана в [ADR-0005](adr/0005-workspace-layered-architecture.md) и [ARCHITECTURE](ARCHITECTURE.md). Не создавайте новые target package или generated outputs только потому, что они упомянуты в документации: они появляются вместе с реализацией и тестами.

## Проверки и тестовая матрица

| Уровень | Что проверяется | Текущий запуск | Статус и следующий обязательный шаг |
|---|---|---|---|
| Rust unit | `JobStatus::transition_to()` и чистые domain правила | `cargo test -p cicd-server --test domain_transitions` | Current verified |
| API contract без БД | router wiring, liveness/readiness no-DB behavior и extractor behavior через `app(None)` | `cargo test -p cicd-server --test api_contract` | Current verified; не заменяет persistence tests |
| CLI contract | `cicd-cli --help`, public command groups, auth/output flags, pagination и ключевые platform mutations | `cargo test -p cicd-cli --test cli_contract` | Current verified |
| Frontend unit | Components, pages, i18n contract и UI behavior через Vitest/Testing Library | `pnpm test` | Current verified |
| Dependency/SBOM security | Rust/Node advisories, committed-secret baseline и SBOM drift | Локально: SQLx optional MySQL/RSA feature guard, `cargo audit --ignore RUSTSEC-2023-0071`, `pnpm audit --audit-level high`, `python3 scripts/scan_secrets.py`, `python3 scripts/generate_sbom.py --check` | Local verification |
| Compose smoke | Запуск образов, `GET /api/v1/health`, `GET /api/v1/readiness` и frontend nginx | Локально: `just up && just health && just readiness` | Local verification |
| API + PostgreSQL | CRUD, constraints, migrations/readiness, persisted side effects, headers/error envelope, auth/PAT и current pagination cases | `cargo clippy --locked -p cicd-server --features integration --test integration_db -- -D warnings`, затем `cargo test --locked --features integration --test integration_db -- --test-threads=1` с PostgreSQL service в CI | Feature gate проверяется отдельно от default workspace; isolated owner/runtime matrix всё ещё target |
| Scheduler/outbox/approval policy + PostgreSQL | UTC/DST, misfire, outbox ledger, повторный голос и окончательное отклонение deployment | `cargo test --locked --features integration --test integration_target_policy -- --test-threads=1` с `CICD_TEST_DATABASE_URL` | Отдельный локальный gate; защищённые API используют JWT тестовых учёток, не anonymous bypass |
| CLI + real API | Current smoke: project create/list, idempotent pipeline run, attempts, protected deployment approval, env/flag config precedence, bounded HTTP timeout, JWT/PAT auth-mode, RBAC denial, project-scoped read-only PAT, token redaction на CLI failure, JSON output и non-zero API error exit; target hardening: expanded redaction fixtures, OS keyring and request tracing; profiles/NDJSON/completions/stable exit codes are current | `cargo test -p cicd-cli --features integration --test cli_real_api -- --test-threads=1` с `CICD_TEST_DATABASE_URL`; CI backend job | Current verified MVP |
| Browser E2E | Critical UI journeys, all-route desktop accessibility и seeded performance smoke against built frontend и real API/PostgreSQL | Локально: `pnpm seed:evidence && pnpm e2e` на running Compose stack | Local verification; full auth/RBAC/CLI journeys остаются target |
| Accessibility | Keyboard flow, semantic controls, colour contrast и serious/critical violations | Локально: Playwright + axe по baseline routes; mobile drawer Escape/focus | Local verification; full keyboard/theme/Lighthouse coverage остаётся target |
| Performance | Seeded API read p95 и Dashboard route ready-time regression budgets | Локально: `frontend/e2e/performance.spec.ts` в `pnpm e2e`; Lighthouse/load/30-day SLO evidence target | Local verification |

Для нового endpoint добавьте focused test на нужном уровне и выполните `curl` against running stack. Для UI-изменения добавьте component/feature test; после внедрения E2E сохраняйте Playwright trace, screenshot, video при failure и compose logs. Скриншоты не заменяют interaction assertions.

Нормативные требования не переписываются в этом guide. Выбирайте owner-контракт по изменению:

- HTTP/OpenAPI, errors, pagination и idempotency: [API CONTRACT](contracts/API_CONTRACT.md).
- Typed frontend transport, cache, errors и mutation behavior: [UI API CONTRACT](contracts/UI_API_CONTRACT.md).
- Auth, tenant scope и RBAC: [AUTHZ CONTRACT](contracts/AUTHZ_CONTRACT.md).
- Versioned migrations, DB roles и real-DB fixture: [MIGRATION CONTRACT](contracts/MIGRATION_CONTRACT.md).
- Pipelines and YAML parser: [PIPELINE DSL](contracts/PIPELINE_DSL.md).
- Runner registration, leases и fencing: [RUNNER PROTOCOL](contracts/RUNNER_PROTOCOL.md).
- Events, outbox and deliveries: [EVENT CONTRACT](contracts/EVENT_CONTRACT.md).
- Retention, storage ownership and destructive lifecycle: [DATA LIFECYCLE](contracts/DATA_LIFECYCLE.md).

## Команды локальной проверки

### Backend в Rust Docker image

Команда ниже повторяет текущий backend CI набор в pinned image и сохраняет artifacts в `backend/target/`:

```bash
cd /opt/dev/CI-CD
docker run --rm --entrypoint /bin/bash \
  -v "$PWD/backend:/workspace" \
  -w /workspace \
  -e CARGO_TARGET_DIR=/workspace/target \
  rust:1.88-bookworm \
  -lc '/usr/local/cargo/bin/cargo fmt --all -- --check && \
       /usr/local/cargo/bin/cargo clippy --workspace --all-targets -- -D warnings && \
       /usr/local/cargo/bin/cargo test --workspace && \
       /usr/local/cargo/bin/cargo build --release --workspace'
```

Для real-DB проверки нужен PostgreSQL и `CICD_TEST_DATABASE_URL`; CI запускает `cargo test --features integration --test integration_db -- --test-threads=1`, потому что scheduler/runner dispatch тесты используют глобальные due/queued scans. CLI real-API smoke запускается тем же PostgreSQL service командой `cargo test -p cicd-cli --features integration --test cli_real_api -- --test-threads=1`. Backend release build входит в current CI gate.

### Frontend через Node Docker image

Текущий `just test-frontend` и `just build-frontend` используют host pnpm. Если host Node/pnpm отсутствуют, запускайте эквивалент в pinned Node image:

```bash
cd /opt/dev/CI-CD
docker run --rm -it \
  -v "$PWD/frontend:/workspace" \
  -w /workspace \
  node:22-bookworm-slim \
  bash -lc 'corepack enable && pnpm install --frozen-lockfile && pnpm test && pnpm build'
```

Если меняются frontend dependencies, оставьте обновлённый `pnpm-lock.yaml` в diff; локальная установка использует `--frozen-lockfile`. Frontend gate включает generated-client drift, `pnpm lint`, `pnpm test` и `pnpm build`.

Для браузерной проверки нужен поднятый disposable Compose stack и synthetic `CICD_SECRETS_KEY` для seeded secrets:

```bash
cd /opt/dev/CI-CD
export CICD_SECRETS_KEY="$(openssl rand -base64 32)"
docker compose up --build -d
cd frontend
pnpm install --frozen-lockfile
pnpm e2e:install
pnpm seed:evidence
pnpm e2e
cd ..
docker compose down -v --remove-orphans
```

### Compose и документация

```bash
cd /opt/dev/CI-CD
docker compose config -q
docker compose build
docker compose up --build -d
docker compose ps
curl -fsS http://127.0.0.1:22801/api/v1/health
curl -fsS http://127.0.0.1:22801/api/v1/readiness
docker compose down

# Удаляет локальные volumes и все данные Compose; используйте только для disposable dev data.
docker compose down -v

python3 scripts/generate_sbom.py --check
python3 scripts/verify_docs.py --all
```

## CI-гейты

### Локальные проверки

GitHub Actions workflows удалены. Автоматический запуск checks на GitHub не
настроен; запуск и evidence выбранных проверок принадлежат владельцу задачи.
Локальные quality, security, OpenAPI и data gates сохраняются.

| Область | Проверки по затронутому scope |
|---|---|
| Backend | Полный интеграционный профиль запускает `cargo fmt`, Clippy и `cargo test` со `--features cicd-server/integration,cicd-cli/integration`. Тесты в PostgreSQL выполняются последовательно на выделенной тестовой БД. Для точечного прогона используется `cargo test --features integration --test integration_db -- --test-threads=1`. |
| Frontend | Frozen install, `pnpm openapi:check`, `pnpm test`, `pnpm lint`, `pnpm build`. |
| Docs / hygiene | `python3 scripts/verify_docs.py --all`, `python3 -m unittest scripts.tests.test_ci_contract_checks scripts.tests.test_verify_docs scripts.tests.test_repository_hygiene`, `python3 scripts/check_repository_hygiene.py --ref HEAD`. |
| Security / delivery | Существующие dependency audit, secret scan, SBOM drift, image scan, CLI, Compose и browser checks запускаются локально по scope. Backup/restore-проверки требуют собственного поручения и окружения. |

Доступность команд не означает, что они выполнены для текущего кандидата.
Приёмка требует отдельных актуальных результатов, включая необходимые API,
данные и runtime. Включение Forge/Jenkins automation и branch protection этим
изменением не заявляется.

### Target approved

Планируемый PR gate дополняет, а не ослабляет current checks:

| Gate | Требуемое evidence |
|---|---|
| `migration-test` | isolated test PostgreSQL, `cicd-migrate up/verify`, owner/runtime role matrix, prior-schema upgrade evidence, unconditional cleanup |
| `openapi-contract` | current drift/codegen checks и OpenAPI validate/examples gate |
| Backend | workspace fmt/clippy/test/release build, domain/app/API contract tests |
| CLI | help/config/output/exit-code contracts против real API |
| Frontend | frozen lockfile, lint, Vitest, generated-client typecheck и production build |
| Container smoke | current compose smoke плюс retained logs/artifacts, release image matrix, read-only API scenario и restore-drill binding |
| E2E/accessibility/performance | Current critical-flow/all-route axe gate плюс full auth/RBAC/CLI journeys, all-route keyboard coverage, theme axe matrix, Lighthouse budgets и retained reports |
| Security | current dependency audit/secret/SBOM drift gate с SQLx optional false-positive guard и critical container image scan плюс target `cargo-deny`, broader image policy и deeper history/container secret scan по согласованной severity policy |

Полная целевая модель quality gates и CI artifacts приведена в [DELIVERY ARCHITECTURE](DELIVERY_ARCHITECTURE.md). Детали migration/test DB не дублируйте: они принадлежат [MIGRATION CONTRACT](contracts/MIGRATION_CONTRACT.md).

## Стиль, review и зависимости

Код и комментарии пишутся на английском; документация и пользовательские строки -- на русском. Rust форматируется `rustfmt`; production Rust не использует `unwrap()`/`expect()` и обращается к PostgreSQL только parameterized SQL. TypeScript не использует `any`; React использует function components, typed API boundary, Tailwind/shadcn UI и i18n. Полные правила именования, import order, errors, SQL и accessibility -- в [CODE STYLE](DEVELOPMENT_GUIDE.md).

Перед PR выполните self-review, добавьте tests для изменённого поведения и проверьте, что нет secrets в diff. Один PR содержит одну логическую задачу; обычный предел -- 400--500 строк без tests и generated files. Коммиты следуют Conventional Commits (`feat`, `fix`, `docs`, `refactor`, `test`, `chore`, `perf`). Процесс, роли, SLA и escalation принадлежат `docs/REVIEW.md`, а проверяемый checklist -- [CODE REVIEW](DEVELOPMENT_GUIDE.md).

PR, добавляющий или меняющий capability, NFR, публичный контракт или статус требования, не мержится без строки в [TRACEABILITY](TRACEABILITY.md): требование получает `REQ-ID` в [PRODUCT_REQUIREMENTS](PRODUCT_REQUIREMENTS.md) до реализации, а RTM-строка связывает его с контрактом, проверкой, evidence и фактическим статусом согласно [чек-листу PR](TRACEABILITY.md#4-чек-лист-pr).

Фактические версии зависимостей находятся в `backend/Cargo.toml`, `backend/Cargo.lock`, `frontend/package.json` и `frontend/pnpm-lock.yaml`. Не добавляйте crate/package без обоснования, license/security review и отдельного reviewable изменения. Выборы и разрешённые будущие crates (включая `utoipa`, auth, metrics и object storage) принадлежат `docs/TECH_CHOICES.md` и ADR: [ADR-0001](adr/0001-rust-axum-sqlx.md), [ADR-0002](adr/0002-react-vite-tailwind.md), [ADR-0004](adr/0004-postgresql-only.md), [ADR-0005](adr/0005-workspace-layered-architecture.md), [ADR-0008](adr/0008-versioned-sqlx-migrations.md) и [ADR-0009](adr/0009-canonical-registry.md). Текущая dependency policy и команды `cargo tree` / `pnpm why` описаны в `docs/LIBRARIES.md`.

Umbrella backend build использует `cargo build --locked`: lockfile обязан
соответствовать текущим sibling crates `services-base`, включая telemetry/OTLP.
После обновления Base разрешите зависимости штатным Cargo, выполните полный
backend/PG gate с `--locked`, обновите SBOM и сохраните новый `Cargo.lock` в PR.
Сборка не должна незаметно исправлять отставший lockfile.

## OpenAPI и generated types

OpenAPI-first artifact уже current: Rust `utoipa` annotations генерируют committed `openapi/openapi.yaml`, а committed frontend schema `frontend/src/api/schema.d.ts` регенерируется через `pnpm openapi:generate` и проверяется `pnpm openapi:check`. Отдельный `cicd-api` crate и generated transport boundary остаются target.

Текущий порядок при изменении API:

```bash
cd /opt/dev/CI-CD
cd backend
cargo run --bin openapi-dump -- ../openapi/openapi.yaml
cd frontend
pnpm openapi:generate       # bundled spec -> src/api/schema.d.ts
cd ..
git diff --exit-code
```

`openapi/openapi.yaml` — единственный committed bundled OpenAPI artifact и генерируется только из Rust annotations; ручное изменение YAML и generated frontend file запрещено. Handwritten frontend API wrapper остаётся тонким слоем для headers, structured errors, binary upload/download и SSE. Каждый API change включает annotations, implementation, generated client и tests в одном PR; breaking change в `/api/v1` не допускается без новой версии и compatibility evidence. Нормативные правила generation, route coverage, security, errors и compatibility находятся в [API CONTRACT](contracts/API_CONTRACT.md) и [UI API CONTRACT](contracts/UI_API_CONTRACT.md).

## Связанные документы

- [ARCHITECTURE](ARCHITECTURE.md) и [CURRENT STATE](CURRENT_STATE.md) -- runtime boundaries и verified capability inventory.
- `docs/TEST_PLAN.md` ([TEST PLAN](TEST_PLAN.md)) -- нормативный план тестирования: уровни, окружения, entry/exit criteria, SEV1--SEV4, coverage-политика, traceability и CI-гейты.
- [ENV](ENV.md), `docker-compose.yml`, `.env.example` и `justfile` -- local configuration and executable commands.
- [TESTING](DEVELOPMENT_GUIDE.md) и [CI/CD](DEVELOPMENT_GUIDE.md) -- historical/detail references; актуальные команды приведены в разделе «CI-гейты» выше.
- [DOCUMENTATION GOVERNANCE](DOCUMENTATION_GOVERNANCE.md) -- authority matrix, status taxonomy and documentation checks.

### Слой кеширования серверной сборки

Обе Docker-рецептуры backend создают временные исходники всех объявленных
исполняемых целей Cargo перед кешированием зависимостей, затем очищают продуктовые
пакеты и собирают настоящие исходники. При добавлении `[[bin]]` обновляйте этот
слой в обеих рецептурах и проверяйте реальные сборки. Compile-time delivery
script witnesses также копируются из того же закреплённого комплекта: продуктовый
postgres-delivery.py и три Base helper, сравниваемые через `include_bytes!`.
Текущая корректировка:
[план проверки](../plans/2026-10-10-production-backend-build.md).

## Защита ввода секретов

`frontend/src/pages/secrets/secrets.test.tsx` проверяет leave/reload guard,
отмену перехода с сохранением введённого значения, отсутствие значения в browser
storage, pristine replacement и снятие guard после подтверждённого сохранения
или явной отмены формы. Для route guard используется настоящий Data Router.
Component IAB на375/1920/2560 проверил настоящую SecretsPage и query hooks:
leave/cancel сохраняет ввод и возвращает фокус, synthetic save error сохраняет
форму, успешный retry очищает её и снимает guard. API/auth ports синтетические;
реальные credentials, HTTP/backend и installed runtime не проверялись.

## Восстановление замечаний PR

Текущий merge-ready кандидат использует UI `134016412d01083394839cfd04f6ae5578212bc9`.
На Node 22.22.2 прошли production build, 422 unit-теста в 52 файлах и lint.
IAB повторно подтвердил HTTP 408 после принятия замечания, remount исходной команды,
отказ readback HTTP 403 и последующее восстановление сохранённого результата:
один POST, два readback, исходный operation ID сохранён. API port синтетический;
проверка установленной страницы PR и backend permissions сюда не входит.
Приведённые ниже результаты UI7794 относятся к предыдущему кандидату.

Компонентные регрессии `frontend/src/pages/pull-request-detail/comments.test.tsx`
проверяют HTTP 408/5xx/network, remount с исходными текстом/anchor/operation ID,
readback принятого результата без второго POST, отказ чтения при неизвестной
записи и определённый отказ POST. Журналы разделены по actor/repository/PR;
соседний контекст не подхватывает незавершённую команду. Эти Vitest cases не
являются приёмкой установленного API или UI.

На UI7794 / Node22.22.2 прошли TypeScript и43 scoped tests в comments, API client,
secrets и repository-sync leave. Проверен справочник UI. Подготовленный frontend
совпадает с130 source inputs; у generated schema отличается только CRLF/LF.
Component IAB на375/1920/2560 проверил настоящий PullComments с реальным
usePullReviewContext и общим журналом Base: 408, remount, отказ GET403 и
успешный readback исходного ключа; текст/anchor сохранены, запись одна.
API/auth ports синтетические. Full PR page, backend permissions и installed
acceptance остаются отдельными gates.
