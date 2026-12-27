# Архитектура Forge CI/CD

Общий ESLint-блок @pdlc/ui/tooling/eslint-architecture проверяет публичные входы React. Быстрая проверка pnpm lint:architecture запускается из frontend. Композиция маршрутов — frontend/src/app/router.tsx.

Раздел «Архитектура» в контексте проекта показывает файлы `docs/architecture/*.drawio` доступных репозиториев и переходы к архитектурным отчётам CI-конфигураций. Forge фиксирует Git SHA перед чтением каталога и передаёт в Diagrams идентификатор репозитория, подтверждённую ветку, SHA и путь. Diagrams повторно проверяет доступ. Из раздела открываются сохранённые отчёты Forge. Чтение списка не инициирует сканирование и не создаёт копии схем.

Для схемы с исходным манифестом `*.sources.json` тот же раздел по запросу читает его из того же Git-коммита и показывает закреплённые SHA источников, наблюдавшиеся SHA зеркал Forge и границы покрытия. Формат версии 1 принадлежит [Base](https://github.com/FerrPOINT/services-base/blob/main/docs/platform/ARCHITECTURE.md#актуализация-карты-pdlc). Манифест остаётся Git-артефактом владельца схемы; чтение идёт через обычный Git API с проверкой доступа. Если манифест отсутствует, это явно видно в списке.

## Контекст и контейнеры

Forge владеет Git-хранилищем, CI-конфигурациями, запусками, рабочими окружениями, артефактами и сведениями о поставке. Tracker хранит задачу и читает относящиеся к ней связи. Целевая установка исполняет опубликованную конфигурацию выкладки.

### C4 Context

```mermaid
flowchart LR
    User[Разработчик или оператор] -->|Работает с Git, окружением и поставкой| Forge[Forge CI/CD]
    Tracker[Task Tracker] -->|Читает связи и доказательства поставки| Forge
    Forge -->|Синхронизирует исходники| Remote[Внешний Git]
    Forge -->|Применяет выпуск| Target[Целевая установка]
```

### C4 Container

```mermaid
flowchart LR
    subgraph System[Forge CI/CD]
        Web
        API
        DB
        Data
        Runner
    end
    User[Браузер и CLI] -->|HTTPS| Web[React — экран Forge]
    User -->|HTTP API и Git Smart HTTP| API[Rust API — Git, CI и поставка]
    Web -->|JSON HTTP| API
    API -->|SQL| DB[(PostgreSQL — конфигурации и результаты)]
    API -->|Файловый ввод-вывод| Data[(Тома Git и артефактов)]
    Runner[Runner — исполнитель заданий] -->|HTTP — получение и сдача работы| API
    Runner -->|Контракт executor| Target[Среда исполнения]
    API -->|HTTP и JWKS| Auth[Central Auth]
```


## Главный архитектурный закон

Обязательное решение владельца от 2026-11-16:
[одна актуальная модель Base](https://github.com/FerrPOINT/services-base/blob/a25aefd6381088aef3f1d7b2f30b8e4aa2fc5e0f/docs/REPO_STANDARDS.md#current-contract-and-modes).
У правила один владелец; замена контракта включает миграцию данных, обновление
всех consumers и удаление старого пути, включая read-only readers/verifiers.
Соседние версии, compatibility-слои и fallback на старое запрещены. Сохранность
бизнес-данных и аудита обеспечивается актуальной моделью по этому закону.
Описанные ниже прежние переходные механизмы — состояние реализации, которое
подлежит проверке; они не дают исключения из главного закона.

Открытый архитектурный долг и порядок устранения: [аудит Base](https://github.com/FerrPOINT/services-base/blob/4ac9fcebcb215ce5c7073d197c752a60e66e8cda/docs/plans/single-current-model-audit-20261116.md).

Технический configured-cli-v1 assignment Tracker — текущее владение, а не TTL.
Forge сверяет task/role/assignment/execution/run/fence перед эффектом; nullable
`lease.expires_at` и прежние timestamps не определяют допуск. Для подготовки
Developer в Ready требуется явный `workspace_preparation_authorized=true`
из registered namespace source. Реальные сроки Auth/child/Space proofs и
собственные CI `job_leases` сохраняются; искусственный долгий deadline не выдаётся.
Это source-контракт; совместная установка и живая приёмка учитываются отдельно.

Установленные native Kubernetes execution/image publication/Helm delivery включаются в main вместе с его актуальными admission и human-owner проверками. Развилка SQLx histories и транзакционная граница merge/CI: [ADR-0042](adr/0042-production-migration-chain.md). Общий binary не означает автоматическую установку или принятие workspace API.

Допуск синхронизаций, effective Space lifecycle, восстановление credentials и
сохранённый владелец CI: [ADR-0041](adr/0041-sync-admission-and-automation-owner.md).
Аддитивная 0107; HTTP DTO не меняются. Runtime отдельно от source-поставки.

Несколько подключений GitHub/GitLab на hosted-репозиторий: [ADR-0040](adr/0040-multiple-repository-sync-connections.md). Стабильный connection UUID, раздельные настройки/credentials/история и последовательная запись в Git. Query `connection_id` выбирает подключение, `repository_id` фильтрует общий список до пагинации. Миграция 0106 сохраняет существующие данные и original-key readback.

Source-кандидат [identity owner fences](adr/0039-identity-deletion-owner.md)
сохраняет границу Auth identity и локальных Forge profiles. Typed alias ledger
и общий DB writer guard охватывают также JIT, legacy ports и workers;
неоднозначная история остаётся unknown. Owner RPC отделён от human auth/JIT.
Это не внедрение runtime и не qualification полного deletion cohort.

Source candidate: [write admission PR](adr/0037-pull-request-write-admission.md)
сохраняет прежние DTO/URL, добавляет opaque request permit, atomic PR number
transaction и original proof до native publication. GET связанных задач PR
использует общий repository read. Task-link POST и replay используют тот же
write permit и исходный proof до SQL commit. [Durable merge recovery](adr/0038-durable-pull-merge-recovery.md) сохраняет intent
до публикации; повтор восстанавливает только metadata по точным refs, без
повторного native merge. Добавлена миграция 0098; runtime и исторические
migrations не изменены. Полный совместимый cohort остаётся отдельным gate.

Source candidate: [общий read admission Git-браузера и PR](adr/0036-repository-browse-read-admission.md)
использует decoded owner identity и original proof. Read adapters и PR write
покрываются scoped native HTTP/Git/SQL fixture; exact inputs и результаты находятся
в отчёте задачи. Это source candidate, не установленная политика и не готовность
всего serving cohort.

Admin-owned Space lifecycle использует общий SDK owner v2, необязательное ID-preserving group mapping, прежний Git lease и подтверждённый execution drain. [Границы source candidate](SPACE_LIFECYCLE_V2.md); полного admission/serving cohort этот participant не заменяет.

Opt-in central child для existing task pipeline отделён от legacy SAT identity
и хранится в прежнем journal с live reauthorization перед effects, без нового
issuer/controller. [ADR-0030](adr/0030-delegated-task-credential-custody.md).
Это source slice, не установленный credential/Git write capability.

Typed task image-build source использует existing embedded runner и backend
Docker/TLS authority без передачи её jobs/agents. Exact Git export и generated
OCI descriptor отделены от mutable job checkout. Source не заменяет actual
build/deployment qualification: [ADR-0027](adr/0027-task-backend-image-build.md).
51 unit-тест и atomic-terminal PG aggregate проверены отдельно от native
build/deployment: [границы evidence](IMAGE_BUILD_QUALIFICATION_20261016.md).

Owner-local OCI CLI поддерживает preloaded immutable image и read-only data
snapshot без migrations/restore. Actual container/mount/network, served manifest,
schema/bytes compatibility и application acceptance отделены от desired Compose
state. [ADR-0021](adr/0021-owner-local-oci-readonly-data.md) сохраняет local CLI scope.
Новый opt-in HTTP OCI source adapter использует текущую task authority и existing
executor: [ADR-0026](adr/0026-task-bound-oci-owner-target.md). Компиляция, actual
OCI qualification и установка ещё не подтверждены; Static остаётся default.
[Пространства и CI-конфигурации](adr/0024-workspace-projects-delivery-configurations.md) описывает границы владения. Admin подтверждает метаданные пространства. Forge хранит локальную проекцию, Git-группу, репозитории и выполнение. `project_id` идентифицирует CI-конфигурацию.

Target интеграция автономного SDLC: [delivery receipts v1](SDLC_DELIVERY_V1.md).
Она переиспользует текущий Forge, не ограничивает его хранением исходников и
не объявляет candidate/workspace/acceptance protocol уже реализованным.

Bounded source workspace operation ledger: [ADR-0018](adr/0018-blocked-workspace-operation-ledger.md).
Typed domain request/immutable blocked receipt → owner API с dedicated machine
authorization → infra transaction и existing lease/source/OwnedWorkspace readback.
Caller binding не authoritative: pending Tracker admission/workspace binding
оставляют effect закрытым. Нового scheduler, claim или writable resource нет.

Filesystem-only `runner_workspace::preparation` отдельно переиспользует
OwnedWorkspace: caller-persisted ID, local intent/active/final journals и exact
owner-local pinned checkout. Recovery не повторяет unknown Git effect. Это не
HTTP adapter или producer authority: blocked API не подключён, trusted Tracker
source binding/live lease проверка остаются prerequisite будущего adapter.
[Граница primitive](SDLC_DELIVERY_V1.md#source-slice-filesystem-preparation-primitive-2026-10-04),
[ADR-0019](adr/0019-local-pinned-workspace-preparation.md).

Центральный Git proof хранится в private request custody до завершения native
owner и body handoff. Lifecycle lease не освобождается по отмене HTTP caller;
reference-transaction guard сохраняет custom policy перед проверкой исходного
срока. [Контракт и границы](UNIFIED_SPACE_SURFACES.md#исходный-deadline-native-git-source-candidate).
Opt-in human Git Space admission реализован отдельно, default OFF:
[ADR-0034](adr/0034-git-common-space-admission.md). Полный REST/machine/runner/V3
cohort и установка ещё не завершены. Глобальный repository catalog read
сохраняет private verified REST context и фильтрует SQL до count/page:
[ADR0035](adr/0035-repository-catalog-read-admission.md). Detail и group list
используют тот же proof; typed metadata accessor отделён от HTTP ответа.
Это не квалификация sync или всего REST.

## 1. Контекст

Owner-local manifest delivery переиспользует existing candidate observer и
project machine ACL. `domain::task_delivery` задаёт strict commands/evidence;
server IO primitive `task_delivery` содержит isolated filesystem publication и
bounded HTTP probes. Privileged CLI выполняет явную owner-local verification; это не agent dispatch или HTTP deployment adapter.
Source candidate2026-10-13 подключает прежний static-manifest HTTP executor только
для опубликованного nonproduction target и fresh Tracker DevOps assignment/lease;
[границы](API.md#task-bound-nonproduction-delivery). Это не новый controller или
runtime qualification. GET читает history без effects. Existing platform deployments/approvals
не становятся admission и не переименовываются в verified deployment.
Процессный lock и durable filesystem journal не являются общей транзакцией с
DB или протоколом orchestration stop. [ADR-0020](adr/0020-owner-local-manifest-delivery.md).

Kubernetes source adapter и его ограниченные operator contracts описаны в
[Kubernetes runner](KUBERNETES_RUNNER.md). Source completion, native builder
feasibility и installed qualification проверяются отдельно.

Self-hosted CI/CD control plane: Git-хостинг (bare-репозитории + Smart HTTP + post-receive auto-trigger), пайплайны со стадиями и джобами, embedded runner (Docker/shell), внешний `forge-runner` shell MVP поверх runner protocol, платформенные ресурсы (runners, secrets, artifacts, environments, schedules, webhooks, notifications, reports, audit, users, tokens) и React Dashboard.

Human identity, браузерные сессии и личные API-токены принадлежат Central Auth
(ADR-0010). CI/CD хранит локальную проекцию пользователя по `central_sub` только
для FK/аудита. Service-account и runner credentials остаются самостоятельными
машинными границами и не наследуют human session semantics.

> **Переходный период.** Backend мигрирует с монолитного crate на Cargo workspace со слоями (ADR-0005). Ниже описана целевая архитектура; текущее состояние каждого среза отмечено в «Статус миграции». До завершения миграции старые пути (`cicd::domain`, `backend/src/*`) работают через re-export shim и остаются источником истины для ещё не перенесённых вертикалей.

## 2. Технологический стек

### Backend

| Компонент | Библиотека | Версия |
|---|---|---|
| Язык | Rust | 1.88 (edition 2024) |
| Web framework | axum | 0.8 |
| Async runtime | tokio | 1 |
| DB | sqlx (PostgreSQL) | 0.8 |
| Git | git2 | 0.20 |
| Шифрование секретов | aes-gcm + sha2 | 0.10 |
| Config | typed `RuntimeConfig` поверх env (`CICD_`) | — |
| CLI | clap + reqwest | 4 / 0.12 |
| Observability | tracing + tracing-subscriber | 0.1 / 0.3 |
| Ошибки | thiserror | 2 |

### Frontend

| Компонент | Библиотека | Версия |
|---|---|---|
| Framework | react + react-dom | 19 |
| Build | vite | 6 |
| Styling | tailwindcss + @tailwindcss/vite | 4 |
| Components | shadcn/ui | — |
| Router | react-router | 8 |
| Server state | @tanstack/react-query | 5 |
| Client state | zustand | 5 |
| i18n | i18next + react-i18next | 26 / 15 |
| Unit tests | vitest + @testing-library/react | 4 / 16 |
| Types | typescript | 5.9 |

### Infrastructure

Dashboard использует общий `PlatformHeader` из `@pdlc/ui`: он располагается
перед sidebar-offset и занимает всю ширину viewport. Leading принадлежит
продукту (drawer + PlatformMark), services общему UI (шесть UI из runtime),
actions содержит тему и аккаунт с central logout. Sidebar начинается под
Header и содержит только локальную навигацию. Полная identity не дублируется
в sidebar и не участвует в геометрии Header. Контекстные `PageFrame` режимы
рабочих страниц сохраняются; API-only не становятся UI-приложениями.
Приёмка и неизменяемые границы: [план Header](../plans/2026-10-01-platform-header.md).

- PostgreSQL 17, Docker Compose.
- Порты: API `22801`, Dashboard `22802`, PostgreSQL `22543`.
- Env-префикс `CICD_`.

## 3. Структура монорепозитория

### Навигация Forge

Контекст проекта хранится в URL. В пространстве раздел CI/CD объединяет
пайплайны, деплои, стенды и рабочие окружения. Ссылка CI/CD с репозитория задаёт
фильтр репозитория в том же разделе. Из реестра стендов открывается карточка
стенда с его историей деплоев.
[ADR-0050](adr/0050-forge-project-delivery-navigation.md).

### Синхронизация репозиториев

Настройка подключения и история запусков доступны во вкладке «Синхронизации»
репозитория. Служебный список ведёт к этому же редактору по ID подключения.

| Участок | Владелец |
| --- | --- |
| Список соединений и настройки репозитория | `frontend/src/features/repository-sync/index.ts`, маршруты в `frontend/src/app/router.tsx` |
| HTTP запросы и типы экрана | `frontend/src/features/repository-sync/index.ts` и `frontend/src/api/schema.d.ts` |
| Маршруты и DTO | `backend/src/api/repository_sync_routes.rs`, схема `openapi/openapi.yaml` |
| Допуск, чтение, сохранение и проверка подключения, запуск и расписание | `backend/src/execution/repository_sync.rs` |
| Прикладные операции и планирование ссылок | `backend/app/src/repository_sync.rs` и `backend/domain/src/repository_sync.rs` |
| Хранилище, Git-транспорт и управление worker | `backend/infra/src/repository_sync.rs`, `backend/infra/src/sync_git.rs`, `backend/src/repository_sync_worker.rs` |
| Основные проверки | `frontend/src/features/repository-sync/` и `backend/tests/support/repository_sync*.rs` |

HTTP собирает вход синхронизации и вызывает операции приложения. Список
сверяет подтверждённый набор репозиториев в том же снимке, в котором читаются
страница и счётчик. Для полученной страницы метаданные, проекции пространств
и права читаются пакетами, хранилище Git проверяется один раз на репозиторий.
История проверяет принадлежность репозитория выбранной
области в снимке вместе с чтением запусков. Карточка соединения использует
метаданные, полученные при допуске. Владелец проверки подключения держит
блокировку каталога и Git до завершения процесса. При истечении допуска он
отменяет проверку и дожидается выхода процесса перед освобождением блокировок.
Сохранение настроек и ручной запуск используют тот же допуск на запись.
Worker ведёт lease, журнал Git-действий и восстановление по данным хранилища.

### Ревью pull request

Единая страница Git — `/catalog/repositories/:id`. Параметр `tab` выбирает код,
коммиты, ветки, PR, сравнение, теги и релизы. `ref`, `file`, `line` и `commit`
задают ревизию, путь, строку и детальный коммит. Переходы к коду из diff и
копирование ссылки используют полный SHA. История и дерево имеют постраничное
чтение, просмотр кода и Markdown не исполняет содержимое репозитория.
Страница `/catalog/repositories/:id/pulls/:number` показывает обзор,
обсуждение, коммиты, изменённые файлы и проверки по параметру `view`.
`NamespaceLink` и `projectViewPath` сохраняют пространство и проект.

`frontend/src/features/pull-request/queries.ts` владеет запросом списка,
командами и контекстом ревью PR. У списка и карточки общий префикс кеша
UUID репозитория. После успешной команды он и контекст ревью обновляются. Детали и комментарии
используют общий запрос контекста по UUID репозитория и номеру PR.
Типы запросов и ответов опираются на OpenAPI. Сценарии кеша проверяет
`frontend/src/features/pull-request/queries.test.tsx`. `frontend/src/app/router.test.tsx` проверяет
переход к изменённым файлам, запрос сравнения по SHA и возврат с тем же выбором.

### Чтение pipeline

`backend/src/api/pipelines_routes.rs` обслуживает чтение pipeline по ID и
возвращает результат создания. Оба маршрута используют SQL-проекцию
`backend/infra/src/pipelines.rs` для плана, стадий и задач.
Делегированное чтение в `backend/src/execution/task_pipeline/detail.rs`
вызывает ту же проекцию внутри транзакции чтения исходного намерения
и сверяет проект, commit и срок допуска. Соседние случаи проверяет набор
`execution::task_pipeline::detail::tests`. HTTP сериализует результат
и выставляет заголовок `Cache-Control: no-store`.

### Создание pipeline

HTTP-маршрут извлекает ключ повтора, проверяет форму запроса и готовит
допуск. `backend/src/execution/pipeline_trigger.rs` обслуживает HTTP,
Git push, синхронизацию, расписание, деплой и рабочее окружение. Он
выбирает исходный рецепт, проверяет права и повтор команды, затем
управляет одной транзакцией. `repository_catalog.rs` проверяет namespace
для команд проекта и Git push и выдаёт проверенное имя локального хранилища
для запуска и подготовки рабочих копий. `pipeline_trigger/recipe.rs` строит
неизменяемый план из текущего DSL. Команда деплоя разбирает идентификатор
операции один раз. При откате окружение и рецепт читаются одним запросом
по одной предшествующей успешной операции.

Команда возвращает `PipelineTriggerError`. HTTP-статусы определяет
`backend/src/api/mod.rs`. Обработчик расписания использует это отображение
для сохранения безопасного сообщения и решения о повторе.

`backend/infra/src/pipelines/trigger.rs` записывает pipeline, план,
стадии, задания, первые попытки и квитанцию. Повтор и первичная запись
используют одну проверку связи с deployment. Постановка в очередь идёт
в той же транзакции, уведомление runner — после commit. Повтор по ключу
и конфликт при другом запросе покрывает `pipeline_trigger_replays_same_idempotency_key`
в `backend/tests/integration_db.rs`.

Для рабочего окружения `development_workspaces/machine.rs` выдаёт допуск,
связанный с текущей операцией и исходным сроком действия. Привязку pipeline
записывает `infra/src/development_workspace.rs` в той же транзакции.

### Допуск и подготовка SDLC pipeline

`backend/src/pipeline_authority.rs` определяет полномочия текущего владельца,
сохраняет его при запуске и сверяет при повторном обращении. Запланированные
запуски, CI-события и рабочие копии используют одно правило допуска владельца.
`backend/src/product_tokens.rs` читает актуальное решение Central Auth.
Прикладные `AuthorityError` и `OwnerReadError` преобразуются в HTTP в
`backend/src/api/mod.rs`.

Допуск запуска и доставка читают жизненный цикл Tracker через один клиент
в `task_delivery/tracker.rs`. Он владеет настройками запроса и проверкой
ответа и вычисляет хеш назначения для обоих сценариев.
`task_owner.rs` сверяет допуск владельца задачи с решением Central Auth.
Привязку задачи к проекту подтверждает `development_workspaces/tracker.rs`.
Проверка исходного делегированного токена принадлежит `central_auth.rs`,
проверка контекста и сохранённого токена — `delegated_credentials.rs`.

`backend/src/execution/task_pipeline.rs` проверяет исходный ключ, право
машинной учётной записи и допуск Tracker. HTTP передаёт проверенные учётные
данные. Embedded runner и Kubernetes проверяют lease, подготовку, запуск и
публикацию через `task_pipeline/attempt.rs`. Перед публикацией runner
получает допуск владельца пайплайна и передаёт его в проверку попытки.
Поиск исходной квитанции
принадлежит `task_pipeline/receipt.rs`. Эти операции возвращают
`TaskPipelineError`, а HTTP-ответ формируется в `api/mod.rs`.

`backend/infra/src/sdlc_workspace.rs` выполняет запросы в транзакции
вызывающей операции. Проверки машинного токена перед первым запуском
и при повторном допуске используют один запрос с блокировкой и точным
scope. `delegated_credentials/custody.rs` выбирает действующий токен,
удерживая блокировку через `infra/src/sdlc_workspace/credentials.rs`.
Чтение карточки, квитанции и допуск доставки используют проверенный токен,
прочитанный под этой блокировкой. Маршруты чтения и обновления credentials
находятся в `backend/src/api/sdlc_workspace/task_pipeline/`.
Проверки допуска и срока лежат в `backend/src/execution/task_pipeline/tests.rs`.

### Список запусков и отчёты

В React `pages/pipelines/queries.ts` связывает фильтры, пагинацию, чтение и
запуск pipeline. При отмене или повторе применяется тот же ключ списка из
`api/execution-cache.ts`. Проектная сводка загружается из
`pages/reports/query.ts`, отчёт задания из
`pages/pipeline-detail/test-report-query.ts`. Типы ответов берутся из OpenAPI.

`backend/src/api/pipelines_routes.rs` принимает параметры списка.
`backend/src/execution/pipeline_list.rs` определяет допустимые группы
и привязки репозиториев. `backend/infra/src/pipelines.rs` применяет
группы и пары группа–репозиторий до сортировки и пагинации. SQL-предикат
доступа из `backend/infra/src/project_access.rs` общий для списка, каталога
репозиториев и чтения пространства. Привязка проекта к репозиторию читается
через `backend/infra/src/projects.rs`. Срок подтверждённой видимости проверяется
при формировании HTTP-ответа после чтения списка.

`backend/src/api/report_routes.rs` принимает запрос сводки проекта и чтение
или загрузку отчёта задания. Сводка и строки JUnit читаются из
`backend/infra/src/reports.rs`. Разбор JUnit принадлежит
`backend/app/src/test_reports.rs`. При загрузке хранилище блокирует запись
задания, заменяет все строки отчёта и фиксирует их в одной транзакции.
Сценарии HTTP и PostgreSQL находятся в `backend/tests/support/pipeline_reports.rs`.

### Релизы и журнал аудита

В React форма и список релизов находятся в
`features/repository-browser/releases-panel.tsx`, запросы и обновление кеша
в `releases-query.ts`. Вкладки браузера используют существующие компоненты
Base и общую функцию форматирования дат. Запрос страницы аудита находится
в `pages/audit-log/query.ts`. Оба модуля используют типы из OpenAPI.

Реестр релизов репозитория принимает запросы через
`backend/src/api/release_routes.rs`. Проверка доступа находится в маршрутизаторе
и политике `backend/app/src/lib.rs`. `backend/infra/src/releases.rs` читает
и записывает метаданные по паре репозиторий–тег. Повторная запись сохраняет
идентификатор, исходного автора и время создания. Область токена и цикл записи
покрывает `scoped_api_tokens_limit_project_routes_and_soft_revoke`.

Маршруты аудита из `backend/src/api/audit_routes.rs` проверяют параметры запроса.
`backend/infra/src/audit_log.rs` владеет чтением и записью событий. Строки и
общее количество используют один буквальный фильтр. Запись, выполняемая в
транзакции команды, получает соединение этой транзакции. Проверки границ
параметров лежат рядом с HTTP, проверка фильтра и страниц находится в
`audit_log_page_reads_beyond_legacy_limit_and_applies_filters`.

### Delivery-конфигурации и push policy

`frontend/src/api/delivery-configurations.ts` владеет запросом конфигурации и
ключами кеша. Контекст, настройки и список запусков используют одну запись
при совпадении namespace и идентификатора. Список настроек репозитория и
выбор push-конфигурации делят запрос при одинаковой странице и фильтре.

`backend/src/api/delivery_config_routes.rs` разбирает параметры и проверяет
scope запроса. `backend/src/execution/delivery_config.rs` получает кандидатов
до подтверждения прав и сверяет их в снимке транзакции.
`backend/src/space_admission.rs` владеет подтверждением области видимости
и проверкой множества кандидатов. Связи проектов читает адаптер Tracker в
`backend/src/development_workspaces/tracker.rs`. Операция списка возвращает
`DeliveryError`, включая причины отказа каталога и смены области видимости.
`backend/infra/src/delivery_configs.rs` применяет один фильтр к списку и
счётчику в этом снимке. HTTP формирует ответ с подтверждённым сроком допуска.
Пагинацию и фильтр managed проверяет
`repository_and_configuration_catalogs_paginate_managed_records` из `integration_db`.

`GET /api/v1/delivery-configurations/{id}` читает карточку и проверяет её
видимость в одном запросе хранилища. Тот же предикат применяется при привязке
конфигурации к репозиторию. Ошибки чтения карточки и сохранённого результата
преобразуются в HTTP-ответы в `backend/src/api/delivery_config_routes.rs`.

`backend/src/execution/delivery_config.rs` владеет созданием, чтением
сохранённого результата, привязкой к репозиторию и изменением push policy.
Эти операции возвращают `DeliveryError`. Маршруты преобразуют его в HTTP.
Общий допуск каталога возвращает `CatalogWriteError`. Ошибки подтверждения
проекции пространства возвращаются как `ProjectionError`. Другие операции
каталога используют те же проверки и типы ошибок.
Привязка проверяет видимость конфигурации, берёт допуск на запись репозитория
и сохраняет связь вместе с ролями агентов. SQL привязки находится в
`backend/infra/src/delivery_configs.rs`. Повтор через штатный PUT и запрет для
соседней учётной записи проверяет
`configured_developer_is_fenced_by_assignment_and_keeps_humans_separate` из
`development_workspaces`.

Создание сначала блокирует
исходный идентификатор команды и проверяет сохранённый ответ. При новой
команде хранилище записывает конфигурацию, владельца и результат в транзакции
с проверкой допуска репозитория. Назначение default agents координирует
`backend/src/execution/project_membership.rs`. Создание конфигурации, привязка
репозитория и регистрация рабочей копии используют одну операцию назначения.
Git push, слияние и синхронизация используют один запрос решения по ключу
события. Сценарии повтора и архива покрывает
`delivery_configurations_replay_and_archive_preserve_identity_and_history`.

### Проекты и членство

`backend/src/api/projects_routes.rs` принимает команды и параметры списка,
преобразует `ProjectError` в HTTP-ответ. Чтение, создание, изменение и удаление
проекта принадлежат `backend/src/execution/projects.rs`. Этот модуль проверяет
настройки, выбирает область видимости списка и создаёт проект вместе с ролью
создателя в одной транзакции. `backend/infra/src/projects.rs` выполняет SQL.
При удалении ограничение базы защищает историю SDLC.
`project_crud_roundtrip` проверяет HTTP-операции и откат проекта при сбое
записи членства.

Маршруты списка, назначения и удаления участников находятся в
`backend/src/api/projects_routes.rs`. Этот модуль переводит `MembershipError`
в HTTP-ответы для операций с участниками и назначения агентов при привязке
конфигурации или регистрации рабочей копии. Правила ролей, допуск Central Auth и
общая запись аудита перед commit находятся в
`backend/src/execution/project_membership.rs`. Изменение роли и удаление
берут одну блокировку проекта перед чтением текущей роли. Проверка последнего
maintainer выполняется под этой блокировкой до записи и аудита.
`project_membership_writes_keep_a_maintainer_under_concurrent_changes`
проверяет обе команды через HTTP на изолированной PostgreSQL.
Назначение создателя использует
тот же запрос записи, что и ручное назначение.
`backend/infra/src/projects/memberships.rs` владеет запросами к PostgreSQL.
`configured_developer_is_fenced_by_assignment_and_keeps_humans_separate`
проверяет HTTP-допуск, список и атомарность назначения с записью аудита.

### Пересчёт статусов выполнения

`backend/src/execution/pipeline_status.rs` владеет пересчётом статусов
стадии и pipeline и записью события завершения. HTTP-команда изменения
job вызывает операцию в своей транзакции под блокировкой pipeline. Runner
и reconciliation используют ту же операцию со своей транзакцией. Запись
статусов и события происходит до commit. Пробуждение runner происходит после
commit. Ручной тест `external_runner_protocol_claims_acknowledges_renews_and_completes_job`
проверяет завершение job и повтор HTTP-запроса, при котором в хранилище
остаётся одна запись события и одна запись доставки webhook.

### Команды управления выполнением

HTTP-маршруты старта и изменения статуса из
`backend/src/api/jobs_routes.rs` вызывают `backend/src/execution/job_control.rs`.
Ручной старт использует одну транзакцию допуска и постановки в очередь.
При включённой проверке владельца новая попытка получает подтверждённого
инициатора. В отдельной установке используется ожидающая попытка.
`backend/infra/src/pipelines/job_control.rs` владеет блокировками и SQL.
Изменение статуса дважды проверяет подтверждение завершения, до блокировки
очереди и после неё. Пробуждение runner происходит после commit.
`manual_job_start_materializes_queue_row` проверяет конкурирующие команды HTTP.

Маршруты отмены pipeline и повтора job или pipeline вызывают тот же
`job_control.rs`. Повтор проверяет освобождение слота встроенного worker,
подтверждение остановки внешнего runner и состояние восстановления в Docker
или Kubernetes. SQL находится в `backend/infra/src/pipelines/job_control.rs`.
Создание попытки, запись инициатора и постановка в очередь идут в одной
транзакции. Runner получает уведомление после commit. Отмена из HTTP и
восстановление принятого запроса деплоя вызывают одну операцию в
`backend/infra/src/pipelines/job_control.rs`. Транзакция блокирует пайплайн,
затем связанные строки. Она одним commit записывает статус, закрывает очередь
и попытки и записывает `cancel_requested_at` в активные leases. Повтор отмены
возвращает результат принятой команды. При конкуренции за строки
PostgreSQL откатывает всю команду. HTTP делает короткие повторы и возвращает
`409`, если блокировка сохраняется. Фоновый обработчик возвращается к
принятому запросу на следующем проходе.
Внешний runner подтверждает остановку через свой протокол. Встроенный runner
наблюдает lease и доводит запрос до остановки в существующем адаптере
Docker или Kubernetes. После перезапуска адаптер сверяет сохранённые
идентификаторы ресурсов. Активный embedded lease сохраняется до подтверждения
остановки, в том числе после истечения его срока. Общий mutex защищает
короткую границу записи и запуска. Ожидание Docker или Kubernetes проходит
вне него.
`retry_waits_for_embedded_execution_reservation_release` проверяет обе
команды повтора, включая слот подготовки. `cancel_pipeline_signals_external_runner_until_confirmed`
проверяет прохождение сигнала до подтверждения остановки.
`cancel_pipeline_marks_open_attempts_canceled` проверяет откат при
конфликте блокировок и ошибке записи, безопасный повтор и сохранение lease
до подтверждённой остановки.

Восстановление отсутствующих строк очереди принадлежит
`enqueue_missing_ready_jobs` в `backend/infra/src/lib.rs`. Оно только вставляет
первую строку для готовой попытки и пропускает заблокированные пайплайны.
Повтор создаёт запись для новой попытки, а обработчик истечения срока
подтверждения аренды возвращает свою попытку в очередь.
`queue_repair_only_inserts_missing_rows_from_unlocked_active_pipelines`
проверяет восстановление, повторное чтение и сохранение закрытой строки.

Проверка владельца при создании, повторе и исполнении находится в
`backend/src/pipeline_authority.rs`. PostgreSQL-запросы к владельцу пайплайна и
попытки собраны в `backend/infra/src/pipelines/authority.rs`. Блокировка решения
по деплою и исходный допуск фиксируются один раз в транзакции повтора.
Все новые попытки получают подтверждённого инициатора повтора. Исходный
срок допуска проверяется при записи и на commit.
`JobControlError` возникает в прикладном модуле, а HTTP-статус и тело ответа
выбирает `backend/src/api/jobs_routes.rs`.
`current_owner_and_product_scopes_govern_real_git_and_direct_api`
проверяет участие исторического владельца пайплайна и текущего инициатора повтора
и ручного старта.

### Журнал выполнения и готовность

`frontend/src/pages/pipeline-detail` открывает `features/job-logs`.
Модуль журнала владеет выбором попытки, страницами и поиском, состоянием
прокрутки и обновлением кеша после записи строки. Он использует типы из
`frontend/src/api/schema.d.ts` и передаёт сигнал отмены HTTP-клиенту.
Тесты страницы проверяют чтение хвоста, переход к ранним строкам,
отмену устаревшего поиска и повтор после сбоя.

Маршруты `backend/src/api/jobs_routes.rs` разбирают HTTP-вход и
кодируют события SSE. `backend/src/execution/job_logs.rs` выбирает попытку
для чтения и записи, проверяет параметры страницы и дочитывает строки до
события завершения. Запросы списка попыток, страниц и хвоста принадлежат
`backend/infra/src/job_logs.rs`. Пространство доступа проверяет маршрутный
middleware. `job_log_page_is_bounded_and_searchable` покрывает оба курсора,
буквальный поиск и чужую попытку. `log_stream_drains_terminal_tail_stops_on_disconnect_and_exposes_db_error`
проверяет выдачу всех строк перед завершением, отключение клиента и сбой хранения.

Маршрут `/api/v1/readiness` получает отчёт из `backend/src/database_readiness.rs`.
Модуль сопоставляет историю SQLx с каноническим каталогом миграций и задаёт
таймауты проверок. Сопоставление и ответ HTTP при недоступной БД покрыты
unit-тестами.

### Проектный доступ и список проектов

`backend/src/api/authz_mw.rs` распознаёт ресурс по маршруту и применяет
ограничения учётных данных. `backend/infra/src/project_access.rs` связывает
ресурс с проектом и читает его роли и связь с репозиторием. Проверку
доступа человека к репозиторию в `backend/src/repository_catalog.rs`
используют HTTP API, Git Smart HTTP и worker рабочих окружений. Git
проверяет Git scopes и срок действия учётных данных на своей границе.

В `GET /api/v1/projects` маршрут из `backend/src/api/projects_routes.rs`
определяет видимость по типу учётных данных и привязке к проекту.
`backend/infra/src/projects.rs` применяет это ограничение до пагинации.
Для пользовательского токена с привязкой действуют членство в проекте
или общий каталог. Видимость через активное членство в tenant применяется
к пользовательскому списку без привязки. Режимы проверяет unit-тест
`project_list_respects_credential_binding_and_principal_kind`.
Целевые PostgreSQL-сценарии в `backend/tests/integration_db.rs` —
`scoped_api_tokens_limit_project_routes_and_soft_revoke` и
`service_account_tokens_authenticate_as_machine_principal`.

### Сводка пространств и снимок каталога

`backend/src/workspace_spaces.rs` подтверждает область чтения общей сводки
и сводки пространства, списка и карточки. Запросы принадлежат
`backend/infra/src/workspace_spaces.rs`. Страница и счётчик используют один
фильтр. Список с метриками повторно сверяет кандидатов внутри снимка.
Проверка вхождения репозитория в выбранную область находится
рядом с предикатом доступа в `backend/infra/src/project_access.rs`.

Каталоги, журнал синхронизаций, delivery-конфигурации и список рабочих окружений
открывают снимок через `cicd_infra::read_snapshot` с `REPEATABLE READ, READ ONLY`.
Пагинацию, режимы метрик, чужое пространство и фильтр сводки покрывает
интеграционный сценарий `current_owner_and_product_scopes_govern_real_git_and_direct_api`.

### История запусков и деплоев

Пять входов в `backend/src/workspace_spaces.rs` используют одну операцию
истории. Она разбирает фильтры, подтверждает область чтения, проверяет
связь ресурсов и возвращает ответ со сроком допуска.
`backend/infra/src/workspace_spaces/executions.rs` владеет фильтром
кандидатов, проверкой репозитория, конфигурации и окружения, выборкой
страницы и счётчика. Проверки связи ресурсов и страница читаются в одном
снимке. Карточка деплоя и история используют проекцию статуса согласования
из `backend/infra/src/deployments.rs`.

Пагинация, чужой репозиторий и фильтры согласования проверяются через
`current_owner_and_product_scopes_govern_real_git_and_direct_api` и
`deployment_approval_states_match_environment_history`.

### Квитанция рабочего окружения и свидетельства кандидата

`backend/src/api/sdlc_workspace.rs` разбирает HTTP и передаёт запрос
в `backend/src/execution/workspace_operations.rs`. Прикладной модуль
проверяет исходный ключ, полномочия и наблюдение lease. Подготовка, чтение
и наблюдение кандидата возвращают `WorkspaceOperationError`. HTTP-адаптер
преобразует её в статус и сообщение. Привязку квитанции
к исходному хешу, задаче, назначению, исполнению и fencing token проверяет
`WorkspaceOperationLookup::verify` в `backend/domain/src/sdlc_workspace.rs`.
Чтение, доставка и DevOps используют этот метод. HTTP сохраняет `409`
при несовпадении. Чтение и делегированная доставка используют одну
проверку необходимости восстановления. SQL и начало снимка с repeatable read принадлежат
`backend/infra/src/sdlc_workspace.rs`.

`backend/src/candidate_evidence.rs` проверяет поколение lease, точный
commit, рецепт, подтверждения jobs и байты артефактов. HTTP, доставка и
DevOps вызывают этот модуль после проверки исходной квитанции. Доставка
сохраняет собственную финальную проверку полномочий перед выдачей ответа.

`backend/app/src/workspace_receipt.rs` вычисляет сохранённый хеш запроса
и сверяет запрос квитанции с оригиналом. Подготовка, чтение квитанции,
делегированная доставка и DevOps используют этот контракт. Проверки манифестов
публикации используют тот же хеш.

### Реестр runner-ов

Страница реестра `frontend/src/pages/runners` и сводка Dashboard используют
публичный вход `frontend/src/features/runner-inventory`. Модуль владеет
запросами к `/runners` и общей инвалидацией их кеша. На сервере маршруты
`/api/v1/runners` находятся в `backend/src/api/runner_inventory_routes.rs`.
Применимость статуса и транзакции регистрации и удаления принадлежат
`backend/src/execution/runner_inventory.rs`. Запросы к PostgreSQL находятся
в `backend/infra/src/runner_inventory.rs`. Изменение реестра и запись аудита
фиксируются одной транзакцией. Выдача учётных данных и heartbeat агента
принадлежат протоколу в `backend/src/runner_protocol.rs`.

`backend/tests/integration_db.rs` проверяет регистрацию, поиск и фильтрацию,
отказ heartbeat для ручной записи, удаление, повторное удаление и аудит.
`backend/tests/rust_audit_regressions.rs` проверяет откат удаления при ошибке аудита.

### Учётные данные Forge

`backend/src/api/auth_routes.rs` извлекает данные входа и выставляет cookies.
Вход по паролю и проверка учётных данных Forge из Bearer-заголовка находятся
в `backend/src/local_auth.rs`. Запросы профиля для входа, токенов пользователей
standalone и токенов service account принадлежат `backend/infra/src/local_auth.rs`.
Оба непрозрачных токена используют общее формирование claims с областью проекта
и точными scopes. Актуальность браузерной сессии проверяет `cicd_app::auth`.
`backend/src/authentication.rs` выбирает проверку Bearer-токена для HTTP,
Git и доставки. HTTP разбирает заголовок и сохраняет отдельные правила
маршрутов для делегированных и машинных субъектов. Уже проведённая
проверка Central Auth повторно используется для того же значения токена.
Форматы `cicd_` и `forge_sat_` ведут к проверке в Forge. Для подтверждённого
Central PAT действуют scopes `ci-cd:read` и `ci-cd:write`. Product PAT и
service-account токены используют свои API/Git scopes и привязку к проекту.
При подключённом Central Auth подтверждение центральной личности и владельца
пользовательского PAT выполняют `central_auth` и `product_tokens`.
`backend/src/request_identity.rs` владеет исходным подтверждением, сроком и
сопоставлением scopes. HTTP, Git, проекты и сценарии исполнения используют
этот тип. Ограничения ролей и маршрутов определяет `cicd_app`. HTTP-слой
преобразует ошибки идентичности и допуска к пространствам в ответы.
Ротацию сессии, отзыв и допуск по токенам проверяет `backend/tests/integration_db.rs`.

```text
CI-CD/
├── backend/
│   ├── Cargo.toml            # workspace + unified deps (ADR-0005)
│   ├── domain/               # чистые бизнес-типы, port-trait'ы        [готово]
│   ├── cli/                  # cicd-cli: HTTP-клиент control plane     [готово]
│   ├── src/                  # серверный crate (мигрирует в app/infra/api/server)
│   │   ├── bin/forge-runner.rs # external shell runner process MVP
│   │   ├── api/              # HTTP-роуты проектов/пайплайнов/джобов
│   │   ├── platform.rs       # HTTP-роуты платформенных ресурсов
│   │   ├── git_host.rs       # bare-репо + Smart HTTP + post-receive
│   │   ├── pulls.rs          # refs/commits/compare/pull requests
│   │   ├── runner.rs         # embedded runner: Docker/shell, supervisor
│   │   ├── runner_protocol.rs # external runner protocol MVP
│   │   ├── runner_workspace.rs # fresh checkout и guarded terminal retention
│   │   ├── runner_docker.rs   # Compose attempts, immutable sources и cleanup journal
│   │   ├── store.rs          # shared DB helpers + next_log_sequence
│   │   └── domain.rs         # re-export shim → cicd-domain
│   ├── tests/                # integration: api_contract, domain, real-DB
│   └── target/               # build artifacts (gitignored)
├── frontend/                 # React SPA (pages, widgets, typed hooks)
│   └── src/{api,app,pages,shared,widgets}
├── docs/                     # guides, contracts, adr/ + screenshots/
├── plans/                    # committed working plans; non-normative
├── docker-compose.yml        # postgres + backend + frontend
└── justfile                  # unified commands
```

Целевая структура backend (полностью — в ADR-0005 и `plans/architecture-rebuild-plan.md`):

```text
backend/
├── domain/        # без axum/sqlx/fs
├── app/           # use-case'ы, границы транзакций
├── infra/         # PostgreSQL-репозитории, git/artifact/runner-адаптеры, миграции
├── api/           # DTO, роуты, middleware, OpenAPI
├── server/        # composition root
├── cli/           # отдельный HTTP-клиент
├── migration/     # версионные SQLx-миграции
├── tests/         # black-box real-DB тесты
└── scripts/       # test DB, backup/restore
```

## 4. Backend: слоистая архитектура (целевая)

### 4.1 Presentation (`api/`)

Тонкий HTTP-адаптер: извлечение path/query/body, валидация DTO, вызов use-case'ов из `app/`, маппинг `AppError` → HTTP. Не содержит SQL.

### 4.2 Application (`app/`)

Use-case'ы и политики: проект/пайплайн-оркестрация, lifecycle джобов и логов, git-операции, платформенные операции, RBAC-проверки, границы транзакций. Импортирует `domain`, не знает про HTTP и SQL.

### 4.3 Domain (`domain/`)

`JobStatus` + переходы (`transition_to()` — единственный источник правил), ID/newtype'ы, port-trait'ы для репозиторей. Без I/O.

### 4.4 Infrastructure (`infra/`)

PostgreSQL-реализации портов (sqlx), Git-хранилище (git2 + bare-репо), artifact storage (локальная ФС, далее S3), runner-адаптер (Docker/shell), шифрование секретов (AES-256-GCM), миграции.

### 4.5 Server (`server/`)

Composition root: чтение конфига, создание `PgPool`, репозиториев, адаптеров, запуск supervisor/scheduler, привязка роутера. Единственная точка, где собираются зависимости.

### 4.6 CLI (`cli/`)

`cicd-cli` — отдельный workspace-пакет: clap-команды для runtime и platform операций (`project`, `pipeline`, `job`, `runner`, `secret`, `artifact`, `environment`, `deployment`, `schedule`, `webhook`, `notification`, `outbox`, `report`, `audit`, `user`, `member`, `token`), общается с API по HTTP (`CICD_API_URL`, `CICD_API_TOKEN`) и не линкует серверный код.

## 5. Конфигурация

| Переменная | Назначение |
|---|---|
| `CICD_DATABASE_URL` | PostgreSQL connection string |
| `CICD_MIGRATIONS_DIR` | каталог committed SQLx migrations (`/app/migrations` в compose image) |
| `CICD_BIND` | адрес API (по умолчанию `0.0.0.0:22801`) |
| `CICD_GIT_ROOT` | путь к bare-репозиториям |
| `CICD_GIT_INTERNAL_TOKEN` | токен post-receive → pipeline hook |
| `CICD_CORS_ALLOWED_ORIGINS` | comma-separated allowlist browser origins для shared Dashboard/API; пусто = permissive isolated dev |
| `CICD_AUTH_SECRET` | JWT/PAT auth boundary; пусто = trusted-network режим |
| `CICD_AUTH_COOKIE_SECURE` | `Secure` flag для browser refresh/CSRF cookies за TLS/reverse proxy |
| `CICD_SECRETS_KEY` | base64 32-byte ключ AES-256-GCM |
| `CICD_ARTIFACTS_DIR` | локальное хранилище артефактов |
| `CICD_ARTIFACT_RETENTION_DAYS` | TTL новых артефактов; default 30, диапазон `1..3650` |
| `CICD_EMBEDDED_RUNNER_ENABLED` | `true` по умолчанию; `false` отключает embedded execution в backend |
| `CICD_RUNNER_MODE` | `host` в local compose; `docker`/`host`/`kubernetes` в backend binary |
| `CICD_RUNNER_DOCKER_NETWORK` | Docker network для embedded job-контейнеров; default сохраняет standalone Compose, umbrella deployment передаёт своё имя сети |
| `CICD_RUNNER_SHARED_SOURCES_VOLUME` | Опциональный read-only volume, монтируемый в job как `/runner-sources`; отделён от writable workspace и Cargo cache |
| `CICD_RUNNER_QUEUE_TIMEOUT_SECONDS` | safety timeout queued job без compatible runner-а; default 86400, `0` отключает |
| `CICD_RUNNER_REGISTRATION_TOKEN` | bootstrap token для `/api/v1/runner/register`; пусто отключает external registration |
| `CICD_RUNNER_CREDENTIAL` | bearer credential для уже зарегистрированного `forge-runner` |
| `CICD_RUNNER_NAME` / `CICD_RUNNER_TAGS` / `CICD_RUNNER_TOTAL_SLOTS` | identity/capacity внешнего `forge-runner` |
| `CICD_RUNNER_POLL_INTERVAL_SECONDS` / `CICD_RUNNER_NO_CHECKOUT` | empty-poll cadence с server `waitSeconds` cap 30s и dev/debug режим без Git checkout для внешнего `forge-runner` |
| `CICD_RUNNER_WORK_DIR` | workspace root внешнего `forge-runner` |
| `CICD_RUNNER_KEEP_WORKSPACE` | `false` по умолчанию; `true`/`1` сохраняет fresh attempt/lease/generation workspace после подтверждённого completion. Без terminal ACK/readback workspace сохраняется независимо от флага; неизвестное завершение требует owner/process reconciliation. Logs и declared artifacts остаются в managed stores. |

Текущий server composition root читает `backend/src/config.rs::RuntimeConfig` один раз при старте и передаёт typed-группы Database/Http/Git/Artifacts/Runner/Auth/Secrets в HTTP state, Git-trigger config lookup, scheduler/outbox, artifact/secret handlers, runner protocol и embedded runner. Метрика embedded runner читает тот же проверенный Runner config. Невалидные bool, runner mode, artifact TTL, queue timeout, legacy internal Git token и base64 secrets key падают в parser-е config; CORS wildcard/empty allowlist валидируется при router construction до binding API. `cicd-cli` и отдельный `forge-runner` остаются process-boundary tools на `clap`/env.

## 6. Ключевые механизмы

### 6.1 Pipeline lifecycle

`projects → pipelines → pipeline_plans` и `projects → pipelines → stages → jobs → execution_attempts → job_logs` (CASCADE). Статусы `queued → running → success/failed/canceled`; правила — `JobStatus::transition_to()`. Агрегация job → stage → pipeline (`refresh_statuses`). Ручной trigger pipeline поддерживает `Idempotency-Key`, а `pipeline_triggers` хранит replay/fingerprint для защиты от duplicate run при повторе запроса. Таблица `pipeline_plans` хранит один неизменяемый `v1-dag` snapshot с исходным рецептом, parser version, config/plan SHA-256 и dependency edges. Runner использует топологические стадии `dag-*`. Очередь, claim и retry требуют сохранённый план. Перенос прежних snapshots описан в [ADR-0048](adr/0048-current-pipeline-plans.md).

### 6.2 Git-хостинг

Bare-репозитории в `CICD_GIT_ROOT`, Smart HTTP (`/git/<name>.git`), public read для public repo, JWT/PAT identity с проектными правами и Git scopes при `CICD_AUTH_SECRET`, auto-generated `post-receive` hook → internal endpoint → pipeline по pushed ref. Новый hook передаёт `old_rev/new_rev`; повтор same `repository/ref/new_rev` дедуплицируется. `.forge-ci.yml` читается по точному commit SHA. Для нового запуска обязателен текущий рецепт, отсутствие файла явно отклоняет команду. Повтор принятого trigger использует сохранённую квитанцию.

### 6.3 Embedded runner

Supervisor проверяет queued jobs и атомарно закрепляет active `execution_attempt`/`job_leases`. Fresh checkout принадлежит exact attempt/lease/generation; full commit pin и clean detached HEAD проверяются до команд. Docker attempt выполняется настоящим Compose-проектом `sdlc-build-job-<attempt UUID>` с immutable sources, собственными volumes/network и recovery journal; host shell остаётся отдельным режимом. Preparation leases учитываются в project cap. Перед spawn supervisor повторно проверяет active ownership под блокировкой резерва попытки. Logs и declared artifacts сохраняются в managed stores. Terminal lease/attempt readback и повторный filesystem owner guard разрешают workspace cleanup; unknown result сохраняет файлы независимо от `CICD_RUNNER_KEEP_WORKSPACE`. Recovery Compose-ресурсов не повторяет неизвестную job. Контракт и ограничения — [Compose runner](COMPOSE_RUNNER.md) и [ADR-0017](adr/0017-owned-attempt-workspaces.md).

### 6.4 External runner protocol MVP

`/api/v1/runner/*` реализует control-plane protocol slice для внешних runner-ов: register через `CICD_RUNNER_REGISTRATION_TOKEN`, heartbeat с tags/capacity/capabilities, immediate или bounded `work:poll`, lease `ack`, `renew`, `control`, `secrets:resolve`, artifact upload, `logs` и `complete`. Сервер хранит только hash runner credential и lease token, а mutating lease endpoints проверяют runner identity, token, `job_leases.generation` и expiry. `work:poll` claim-ит compatible durable `job_queue` row с `required_tags ⊆ runner.tags` и текущим executor `shell`, если `capabilities.executorKinds` отсутствует или явно содержит `shell`; long-poll просыпается по process-local signal и PostgreSQL `LISTEN/NOTIFY` после enqueue/unblock; затем отдаёт `workspace.checkoutUrl`, declared `attempt.secrets` и `attempt.artifacts`. `forge-runner` умеет зарегистрироваться, heartbeat-ить, подтвердить lease, получить только declared secrets после ack, продлевать lease, держать active-lease heartbeat во время выполнения, poll-ить cancel control signal, выполнить команды в shell workspace, загрузить declared artifact files, отправить stdout/stderr в attempt-owned `job_logs` с masking и отправить terminal result. Terminal GET receipt проверяет exact runner/lease/attempt/generation и признак принятого completion `completion_received_at`; expiry cancellation не является ACK. `forge-runner --inspect-workspaces` читает local inventory, `--reconcile-workspaces` требует свежий server readback без повторного completion POST. Unknown result блокирует cleanup и новое polling; process-tree safe-stop и installed acceptance остаются отдельными gates. Runtime reconciliation requeue-ит unacknowledged offer после `ackDeadline`, закрывает expired/missing leases и переводит stale online runner без unexpired active lease в `offline`; при отключённом embedded runner этот maintenance loop всё равно запускается. Richer log chunks, Kubernetes sandbox isolation and advanced pool/protected-tag/capability policy remain target. Resumable artifact sessions, per-project dispatch cap and Docker seccomp/resource classes are current.

### 6.5 Платформенные ресурсы (MVP)

Runners (registry + heartbeat), execution attempts/retry history, secrets (AES-256-GCM at rest + job-declared embedded/external env injection/masking), artifacts (upload/download + локальное хранилище, 50 MiB лимит, SHA-256, `expires_at` и retention purge worker), environments/deployments, schedules MVP (strict 5-field UTC cron, `next_fire_at`, unique fire slots), outgoing webhooks MVP (terminal pipeline events через outbox/basic retry/HMAC), `in_app`/`sse` notifications MVP (local outbox history + Dashboard stream), reports (агрегаты success rate/duration), append-only audit log с legacy recent-array и полным server-paged/search endpoint, users/roles, project memberships, argon2id credentials, session-bound access JWT, refresh sessions с rotate/logout и session-family reuse revocation, project-scoped PAT enforcement и Git Smart HTTP project checks при `CICD_AUTH_SECRET`.

## 7. Frontend архитектура

- **pages/** — рабочие экраны и login. Просмотр Git и PR сосредоточен в `catalog-repository` и `catalog-pull`, предметные компоненты — в `features/repository-browser` и `features/pull-request`.
- **shared/** — ui-kit (shadcn), i18n (ru/en), theme (dark/gray/light).
- **widgets/** — AppShell (responsive sidebar/rail + header + Outlet); контракт геометрии и доступности описан в `docs/UI_SHELL.md`.
- **api/** — типизированный клиент/wrappers + generated OpenAPI schema `schema.d.ts`.
- Целевое: generated transport boundary после стабилизации API-слоя; текущие DTO уже генерируются из `openapi/openapi.yaml`.

## 8. Testing

- Domain: unit-тесты переходов статусов (`domain/src/lib.rs`, `tests/domain_transitions.rs`).
- API contract: no-DB тесты health/readiness/503/валидации (`tests/api_contract.rs`).
- CLI: contract-тест help-групп (`cli/tests/cli_contract.rs`) и real HTTP/API/PostgreSQL smoke (`cli/tests/cli_real_api.rs`).
- Real-PostgreSQL integration tests уже есть для migrations/readiness/project/auth paths, trigger idempotency, immutable `pipeline_plans`, v1 DAG config из bare repo с `required_tags`/`required_secrets`/`artifact_paths`, runner protocol register/heartbeat/poll/ack/control/`secrets:resolve`/artifact upload/renew/logs/complete с basic tag + executor capability matching, scoped secret delivery, attempt-owned artifacts, artifact expiry/purge и PostgreSQL `LISTEN/NOTIFY` long-poll wakeup. Playwright current MVP покрывает critical browser journeys, all-route axe smoke и performance smoke на собранном Compose stack; target остаётся для full auth/RBAC/CLI E2E, coverage gate и широких failure/protocol tests.

## 9. Статус миграции (ADR-0005)

| Срез | Статус |
|---|---|
| Workspace + `domain` пакет | ✅ готово |
| `cli` отдельный пакет | ✅ готово |
| typed config + `AppError` | ✅ current: `RuntimeConfig` покрывает server startup/AppState/supervisors; `AppError`/error envelope current, package split остаётся Phase C |
| SQLx версионные миграции | ✅ current: `backend/migrations/*.sql` + runtime `sqlx::migrate::Migrator`/`cicd-migrate` |
| app/infra/api/server пакеты | ⬜ Phase C (strangler по вертикалям) |
| OpenAPI + генерация клиента | ✅ current: `openapi/openapi.yaml` + `frontend/src/api/schema.d.ts` |
| Auth/RBAC/token middleware | ◩ current conditional: JWT/scoped PAT/global roles + project memberships + session-bound access invalidation + browser refresh cookie + CSRF + refresh rotate/logout/revoke + session-family reuse revocation при `CICD_AUTH_SECRET`; tenant scope и service-account/scoped Git credentials target |
| Distributed runner protocol | ◩ current MVP: `/api/v1/runner/*` register/heartbeat/poll/ack/control/`secrets:resolve`/artifact upload/renew/logs/complete + durable `job_queue` + ack-timeout requeue + basic tag/executor capability matching + hashed credentials/lease tokens + fencing generation + scoped secret delivery + long-poll + active runner heartbeat + stale offline reconciliation + `forge-runner` shell process; richer log chunks, advanced runner policy and production runner-zone boundary remain target; resumable artifact sessions, dispatch cap and Docker seccomp/resource classes are current |

## 10. Dev workflow

```bash
just up             # docker compose up --build -d
just health         # curl /api/v1/health
just readiness      # curl /api/v1/readiness
just test-backend   # cargo test --workspace (в rust:1.88-bookworm)
just test-frontend  # pnpm test
just build-frontend # pnpm build
```

Backend-проверки без cargo на хосте описаны в `docs/DEVELOPMENT_GUIDE.md`; полный gate: fmt + clippy `--workspace --all-targets -D warnings` + test workspace + release build.

## 11. Deployment

Docker Compose: postgres + backend + frontend (nginx static + `/api`,`/git` proxy). Current MVP включает local backup/verify/restore helper для PostgreSQL, Git storage и artifacts. Restart-policy, monitoring, off-site/PITR backups и full restore drill — Phase E (см. `docs/ROADMAP.md`, `docs/DEPLOYMENT.md`).

## References

- `docs/adr/0005-workspace-layered-architecture.md` — workspace и слои
- `docs/adr/0003-manual-job-transitions.md` — история эволюции исполнения
- `plans/architecture-rebuild-plan.md` — поэтапный план миграции
- `docs/DATA_MODEL.md`, `docs/API.md`, `docs/GIT_HOSTING.md`

## Общая база

Подключение версий, границы контрактов и проверки описаны в [BASE_INTEGRATION](BASE_INTEGRATION.md).

## Человеческие роли и приложения

[Контракт и текущие gates](HUMAN_APPLICATION_ACCESS.md) описывают feature-исходники.
До установки полного совместимого cohort политика не активируется.
Единое пространство: [поверхности доступа](UNIFIED_SPACE_SURFACES.md) и [центральный профиль/роли](CENTRAL_PROFILE_ROLES.md).

## Архивные проекты в рабочей навигации

Боковое меню, выбор проекта и обычные рабочие списки исключают проекты со
статусом `archived`. Полные owner-каталоги, записи и адресное чтение сохраняются
для управления архивом через Admin. Отбор выполняется в UI-проекции после
полной загрузки страниц каталога, по статусу и immutable resource identity;
имя проекта не влияет на видимость. Неподключённые и локальные проекты
не считаются архивными по отсутствию связи.

Приостановка producers и source-owned writer closure перед backup описаны в
[FORGE_QUIESCENCE](FORGE_QUIESCENCE.md) и [ADR-0033](adr/0033-product-local-quiescence.md).

## Публикация файлов артефактов

Payload/hash/fsync выполняются в принадлежащей upload blocking-операции до
SQL-locks. Её guard удаляет только неопубликованный файл; отмена HTTP не теряет
владение продолжающейся записью. Публикация берёт pipeline, job, attempt и затем
upload session в существующем порядке retry/cancel. После отправки COMMIT файл
сохраняется до разрешения исхода. Отрицательный readback разрешает очистку только
после повторного получения того же владельческого барьера на новом соединении.
Недоступная сверка сохраняет bytes; новый upload автоматически не запускается.
Скачивание сохраняет containment и checksum, а filesystem/hash выполняет вне
async executor. Прежний HTTP DTO и оригинальный admission deadline сохранены.

## Минимальный Reviewer

[ADR-0047](adr/0047-task-bound-reviewer.md) использует существующие Task links,
каталог, Git, CI и RepositoryWrite. Forge владеет обязательной основной Task PR,
полным чтением diff и неизменяемыми замечаниями. Workflow владеет инструкциями,
Tracker — результатом/назначением, Fleet — фактическим завершением native run.
Новый сервис, очередь ревью, workspace или исполнитель проверок не добавляются.

## Актуальные модули и маршруты конфигураций

Auth/session primitives импортируются из `cicd_app::auth`, предметные типы —
из `cicd_domain`. Сервер не предоставляет прежние `cicd::auth`, `cicd::domain`
и `domain_types` re-export поверхности. Схема хранения и signed credentials этим
переносом импортов не меняются.

Конфигурации открываются по `/delivery-configs/:projectId/...`; предметные
project/workspace страницы сохраняют собственный смысл. Старые пути конфигураций
`/projects/:projectId/{pipelines,secrets,environments,schedules,webhooks,reports}`
не преобразуются в новые; неизвестный UI route показывает отсутствие страницы.
Текущие API `/api/v1/projects/...` этим переносом UI URL не заменяются.

## SCM-19: общий протокол identity deletion

Source cutover 2026-11-17: [Base владеет admission/window и owner transitions](https://github.com/FerrPOINT/services-base/blob/fix/react-ui-plan-20261114/docs/contracts/IDENTITY_DELETION_V1.md#code-owner).
Продукт сохраняет SQL transactions, locks, inventory и deferred commit guards;
общая policy не дублируется в adapter. SDK types импортируются напрямую.
Stored rows, оригинальные receipts и runtime не менялись. Source refactor,
SDK adoption и actual SQL/HTTP qualification — отдельные gates; новые native
проверки и финальный pin пока открыты. Ранние receipts не подтверждают этот diff.
