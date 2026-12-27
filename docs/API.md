# API v1 Specification — Forge CI/CD

В чтении пуллреквестов `creator_avatar_subject` содержит UUID Central Auth из
подтверждённой привязки автора. В журнале `actor_avatar_subject` указывает на
подтверждённую привязку исполнителя записи. При отсутствии привязки поле равно
`null`, подпись сохраняется. Base читает фото по этому UUID.

Human Maintainer может принять опубликованную редакцию профиля существующей
workspace через `command:{action:"adopt_profile",catalog_target_id}` в обычном
`POST /api/v1/development-workspaces/{id}/operations`, с исходным operation UUID
и `expected_version`. Это атомарное metadata-действие при неизменной физической
identity; новые агенты/окружения не создаются, старые операции не переписываются.
Подробности и отказы описаны в [контракте workspace](DEVELOPMENT_WORKSPACES.md#принятие-новой-редакции-профиля).

После принятия профиля configured Developer повторно использует существующий
`Prepare { sources, local }`. Для checkpoint sources и локальный отчёт содержат
его реальный SHA. Forge сверяет закрытую сессию этой же задачи, текущее назначение,
точный опубликованный candidate HEAD и Git ancestry от неизменяемого начального
commit Tracker. Нового действия или альтернативного протокола подготовки нет.

Для явно опубликованного Base-native delivery recipe исходный workspace Check
возвращает `result.baseOperationObservation` (`forge/base-operation-observation/v1`):
workspace operation/workspace IDs, `sourcePipelineId`, `sourceCommit`, bounded
`target` и `{receipt,sha256}` в `deliveryReceipt`. Check не создаёт pipeline:
`pipeline_id` остаётся null; source pipeline — настоящая успешная публикация.
Trust и точная identity проверяются владельцем Forge по замороженному recipe и
оригинальным Base/artifact bytes. Формат и owner publication описаны в
[рабочих окружениях](DEVELOPMENT_WORKSPACES.md#check-для-приложения-под-управлением-base).

Tracker consumer использует текущее техническое владение независимо от
исторического `lease.expires_at`; current wire возвращает null. Подготовка
configured Developer в Ready требует `execution.workspace_preparation_authorized=true`
и точного commit из registered source. Допуск определяется полем Tracker
`execution.workspace_role` и снимком подтверждённого назначения. Auth/child
expiry и собственные runner leases сохраняют прежние проверки.

В configured Check Forge сверяет `source_commit` с HEAD назначенной ветки.
Точный HEAD должен происходить от commit, подтверждённого подготовкой workspace.
Проверка и публикация используют один SHA кандидата. Для вручную запущенного
Check действует SHA подготовленного исходника.

Configured DevOps использует существующий registered-workspace Check:
`command:{action:"check",recipe,source_commit,source_pipeline_id}`. Своя machine
session допускается в Ready со связанным воркфлоу DevOps; delivery effect — только InProgress с
текущей immutable assignment authority. GET точной machine delivery operation добавляет в
`result` typed `deploymentObservation` с вложенной `receipt`; envelope request,
workspace/pipeline IDs и исторические GET сохраняются. Неизвестная deployment
receipt возвращается как `result.state:"unknown"` с
`reason:"workspace_deployment_receipt_unconfirmed"` и
`requiresReconciliation:true`. [Поля и границы](DEVELOPMENT_WORKSPACES.md).

`GET /api/v1/development-workspaces/{workspace_id}/operations/{operation_id}?wait_for_terminal=true`
возвращает исходную операцию сразу для `succeeded`, `failed` или `unknown`.
Для `queued` и `running` запрос ждёт сообщения PostgreSQL о фиксации результата.
После обрыва соединения клиент открывает запрос с тем же ID операции.
`GET /api/v1/development-workspaces/{workspace_id}?wait_for_session={session_id}`
возвращает карточку, когда указанный владелец освободил workspace. Проверка
прав и форма ответа совпадают с обычным GET карточки.

В карточке `current_session_checks` для владельца активной сессии содержит
`session_id` и `operations`: последние оригинальные check-операции для каждой
пары «рецепт + точный commit» с текущим принятым планом. Поддерживаются рецепты
`forge` и `forge-build` без runtime-зависимости. Forge сверяет actor, owner,
workspace, границы сессии, каталог, профиль, рецепт и среду. Операции другой
сессии и delivery-рецепты в эту выдачу не входят. При невозможности подтвердить
конфигурацию `configuration_error` содержит причину и `operations` пуст;
без собственной активной сессии поле равно `null`.

Получив успешную операцию, клиент читает её исходный UUID, pipeline и артефакты
без нового POST. Для ожидающего или неизвестного исхода сохраняется исходный
UUID до сверки. Новый UUID check означает отдельное исполнение, например для
нового commit, изменённого рецепта, явной диагностики или после подтверждённого
отказа. Повтор исходного UUID с исходным телом идемпотентен.

Опубликованный Helm delivery Check с `requiresRuntime:false` может выбирать
другое существующее окружение того же Forge-проекта через имеющееся
`helm_deploy.environment_id`. Source workspace и её environment/hash сохраняются;
выбранная цель и hash фиксируются в исходном плане, сверяются перед Helm и
используются при чтении точной квитанции. Новых полей запроса нет.

Отдельное семейство `/development-workspaces`: реестр, сессии, именованные
проверки и original-key async lifecycle. [Контракт и recovery](DEVELOPMENT_WORKSPACES.md).
`GET /api/v1/projects/{project_id}/development-workspace-tracker-projects`
возвращает страницы проектов Tracker для регистрации в пространстве репозитория.
`GET /api/v1/projects/{project_id}/development-workspaces` возвращает окружения
CI-конфигурации. Оба списка применяют `view_projects` до подсчёта и пагинации.
Фильтр принимает пары UUID экземпляра Tracker и проекта через `/`, разделённые
запятыми, или `none`. При отсутствии фильтра действуют обычные права на ресурс.
`POST /api/v1/projects/{project_id}/development-workspaces` требует точный
`tracker_project` (`tracker_instance_id`, `project_id`). Повтор регистрации
проверяет ту же привязку и исходный идентификатор операции.
Существующие project/task workspace routes и identifiers сохраняются.
Постоянная configured-cli-v1 machine identity Developer получает только scoped
read/session/prepare/check adapter; регистрация, recovery, lifecycle и runtime
deployment им не разрешаются. Явный owner-published Check `forge-build`
(`kind: build`, non-runtime, без commands) запускает pipeline из typed
`image_publish` jobs через собственный Central PAT и текущее назначение Developer.
Новые actions/поля API и native SAT fallback не добавляются. Карточка сессии аддитивно возвращает optional
`machine_assignment` без credentials. [Назначение, Git и границы роли](DEVELOPMENT_WORKSPACES.md#developer-configured-cli-v1).
Существующие POST/DELETE `/projects/{project_id}/memberships` в central mode
разрешают human owner с текущими правами проекта выдавать и отзывать членство
ранее проверенной central machine identity. Human grants остаются в Auth;
self-enrollment машиной запрещён. Membership и audit коммитятся атомарно.
Ответ карточки содержит вычисляемый `busy: boolean`: сессия, операция либо
незавершённая проверка/сборка/delivery удерживают окружение. Новое поле не
добавляет сохранённого состояния; разрешения действий возвращаются отдельно.
В `workspace.profile` поле `requiredDeveloperChecks` содержит список обязательных
проверок Developer, если его задал владелец профиля. Forge принимает такой
профиль только вместе с опубликованными рецептами проверки той же редакции.
Токен с правом чтения конкретного проекта может прочитать отдельный PR через
`GET /api/v1/catalog/repositories/{id}/pulls/{number}` в репозитории этого проекта.

Допуск синхронизаций, effective Space lifecycle, восстановление credentials и
сохранённый владелец CI: [ADR-0041](adr/0041-sync-admission-and-automation-owner.md).
Аддитивная 0107; HTTP DTO не меняются. Runtime отдельно от source-поставки.

Несколько подключений GitHub/GitLab на hosted-репозиторий: [ADR-0040](adr/0040-multiple-repository-sync-connections.md). Стабильный connection UUID, раздельные настройки/credentials/история и последовательная запись в Git. Query `connection_id` выбирает подключение, `repository_id` фильтрует общий список до пагинации. Миграция 0106 сохраняет существующие данные и original-key readback.

Source-кандидат identity owner v1: отдельный POST transport
`/api/internal/v1/user-deletions/{operation_id}/{check|freeze|release}` со строгим
Base DeletionRequest и no-store на всех ответах. Только fresh registered Auth
service account с ci-cd:identity-lifecycle; human/PAT role этого не заменяет.
200 — typed owner receipt; 401 — invalid/expired proof, 403 — kind/scope/
registration/issuer mismatch, 409 — conflicting/cancelled operation, 422 —
invalid request, 503 — source/storage/unbound/unresolved legacy references.
JSON/path/body-limit отказы сохраняют штатные HTTP статусы. Секреты и значения
legacy actor не возвращаются. [Inventory, deployment и gates](plans/2026-10-22-identity-deletion-owner.md).

Base `identity_deletion_http` владеет допуском, пределом тела 16 KiB и
девятисекундным deadline запроса. Forge передаёт ограниченное окно полномочий
в собственную транзакцию и проверку COMMIT.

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

Forge принимает жизненный цикл общего пространства и явную привязку Git-группы
через [owner API пространства](SPACE_LIFECYCLE_V2.md).

Source candidate `/api/v1/runner/leases/{lease_id}/complete` принимает optional
`terminationProof` {`clusterCaSha256`, `namespaceUid`, `workspaceClaimUid`, `podUid`}.
Legacy omission не меняет поведение. Только failure/canceled completion после
expiry может использовать исключение: original runner/token/attempt/current
generation и matching terminal DB projection. Forge сверяет остановленный Pod
по точному UID. При пустом `podUid` Forge сверяет сохранённое доказательство
отсутствия допуска исходной попытки и подтверждает отсутствие Pod. В этом случае
exit code и квитанция установки не передаются. Success, чужие/старые identities и новый lease
закрыты. Статусы/очередь не переоткрываются; duplicate termination ACK идемпотентен.
[Полный контракт](KUBERNETES_RUNNER.md).

Source candidate task-child delivery использует existing v1 `variablesSha256`
commitment с closed kind-tagged payload; old/unbound credentials остаются закрытыми.
Existing exact workspace/candidate/delivery routes и DTO не меняются, SAT не
подставляется: [binding и qualification scope](contracts/DEVOPS_TASK_CHILD_AUTHORITY.md).
Новый issuer/scope prefix/migration не добавлены; Rust/PG/native gate ещё не выполнен.

Source-only owner-P credential renewal сохраняет original pipeline/intent и
добавляет отдельный acknowledged successor без dispatch. Два dedicated owner
routes зарегистрированы вне legacy user middleware. OpenAPI и затронутые
Rust/PostgreSQL source gates проверены; установка и совместная live-приёмка
учитываются отдельно: [контракт и квалификация](TASK_CREDENTIAL_RENEWAL.md).

Зарегистрированный сервисный аккаунт с `ci-cd:read` и действующим PAT
получает каталог через `GET /api/v2/spaces/{registry}/{space}/repositories`.
Forge подтверждает тип субъекта и срок PAT через центральный Auth. Ответ содержит
`SpaceRef` и до 50 записей Forge. `offset` применяется к одному
пространству. Пустая страница подтверждает тот же активный scope.
Неизвестное или архивированное пространство недоступно для каталога.

Свидетельства задачи читаются через
`GET /api/v2/spaces/{registry}/{space}/task-evidence/{tracker}/{task}`.
Запрос требует зарегистрированного читателя и известное пространство.
Каждая запись подтверждает тот же `SpaceRef` и содержит ссылку на репозиторий,
его актуальное публичное имя `repository_name`, PR, коммиты и проверки.
Смена адреса сохраняет архивные связи.

Ответ содержит `items` и `total` по зарегистрированному читателю, точной задаче и пространству. Строки и итог относятся к одному снимку данных. При смещении за пределы выборки возвращается пустой массив с тем же итогом.

`GET /api/v2/spaces/{registry}/{space}/task-deployments/{tracker}/{task}`
возвращает подтверждённые выкладки, которые покрывают коммиты задачи на стенде.
`stand_url` содержит опубликованный адрес проверяемого Helm-стенда, когда
адрес задан в его конфигурации. Для поставки без зарегистрированного адреса
значение равно `null`.
Forge сверяет проверенный коммит задачи с последней квитанцией выбранного
компонента. Последующий коммит в том же репозитории покрывает задачу, если
содержит её проверенный коммит в истории Git. После отката без коммита задачи
выкладка больше не подтверждает её. Остановленный или деградировавший стенд
также не подтверждает актуальность Helm-выкладки. `operation_id`, `source_commit` и
`confirmed_at` относятся к квитанции проверяемой выкладки.

Зарегистрированный читатель проходит все страницы по `next_offset`.
`uncovered_namespace_uids` содержит стенды, на которых хотя бы один компонент
из текущей страницы не покрывает задачу. Читатель исключает такие стенды
из результатов задачи после обхода всех страниц.

Registered-reader `GET /api/v1/namespace-repositories/{id}/source` возвращает
exact source readback и optional delivery configuration того же repository.
Прежний GET без `/source` сохраняет catalog object с обязательным `kind`.
Human catalogs не меняются. [Контракт reader](NAMESPACE_DELIVERY_CONFIGURATION_READER.md).

Source-only registered-R slice для first-publication candidate/target CAS facts:
[Namespace DevOps owner evidence](NAMESPACE_DEVOPS_EVIDENCE.md). Existing GET
`/api/v1/namespace-repositories/{id}/devops-evidence` добавляет optional
`target.selection`, только если защищённая owner policy задаёт точный deploy
selector stage/job/stored artifact name. Selection сохраняет sourcePipelineId,
config/plan SHA и полный artifact tuple; caller не выбирает первый artifact и
не получает writer permit. Slash/backslash paths кодируются обоими runner и
observer одинаково в `__`; duplicate/alias/stale-attempt evidence запрещено.
[Контракт selection](DEVOPS_OWNER_SELECTION.md).
Historical 15-case compile/Clippy/OpenAPI результат относится только к source26b,
PG-selected0. Merged baseline дополнительно имеет два actual PostgreSQL/HTTP
cases и hosted gates на0c8572a. Отдельный actual source57bb gate проходит 13/13:
9 unit, два SQL-projection PG и два R HTTP/PG. Старый failed PG не переписан.
Штатный Rust OpenAPI export и generated client опубликованы; старые paths
неизменны, добавлены только optional selection и две schemas, 189 operation IDs
уникальны. [Точечная квалификация](evidence/2026-10-19-owner-selection.md#focused-local-gate)
не является production ELF/image, installed/live R-readback или deployment proof.
Readback не выдаёт dispatch и не доказывает принятие результата в Tracker.

Developer Git uses the assigned development workspace and its current machine
identity. The private workspace callback rechecks the assignment before the
candidate ref is committed; see [development workspaces](DEVELOPMENT_WORKSPACES.md).

`workspace_deploy` source candidate связывает exact Git Compose, retained upstream
`image_build` и existing RemoteJob temporary app/DB lifecycle с repo commands.
Common wiring включает task-only planning/runner path. Receipt исторический
`stopped-after-validation`, не current
healthy или business acceptance. Rust/PG/native qualification pending; обычные
jobs и readonly OCI сохраняются. [Контракт](contracts/WORKSPACE_DEPLOY_ADMISSION.md).

Source-only opt-in delegated task credential добавляет optional
`TaskTriggerPipeline.credential_context` и отдельную child identity только для
task-trigger/task-workspace readback. Legacy SAT и default auth не меняются;
Git/delivery/admin права child закрыты. Exact scope/wire и private async custody:
[delegated task credential](FORGE_DELEGATED_CREDENTIAL_CONTRACT.md).
Async effect permit ограничен минимумом authoritative child expiry из additive
Base introspection metadata и current Tracker authority; отсутствие metadata
закрывает delegated effects без продления исходного child.
Rust/PG qualification и installation этого slice не заявлены.

Отдельная source-проверка сохраняет обычный catalog GET/JSON и использует тот же
registered reader auth: [контракт](REGISTERED_SOURCE_READER.md).
Модуль — source candidate; общий wiring/qualification выполняет Main.

PR `action=merge` использует только branch refs и фиксированные SHA для pipeline
gate и native merge. Короткие и `refs/heads/...` имена эквивалентны; tag/HEAD/revision
expressions не заменяют отсутствующую ветку. Stale source/target возвращает 409,
не закрывая PR; неизвестный результат публикации — 503 с readback до повтора.
Публичные DTO/routes сохраняются. [ADR-0029](adr/0029-pr-merge-branch-snapshots.md).

Git Smart HTTP source fix: project-bound SAT проверяет существующую UUID связь
repository/project и отдельные `git:read`/`git:write` scopes. Native pre-receive
отклоняет весь push, обновляющий configured default/protected branch, до
изменения refs; ответ сохраняет стандартный Git report-status, не новый JSON DTO.
Центральный proof сохраняет исходный срок до native IO/ref preparation и body
handoff. Unknown/expired execution возвращает503 с требованием exact ref readback,
без автоматического retry; authentication до запуска сохраняет401/403.
Подробности: [исходный deadline](UNIFIED_SPACE_SURFACES.md#исходный-deadline-native-git-source-candidate).
Custom hooks и human ACL сохраняются. Ограниченный initial bootstrap для
admin/operator описан ниже; SAT его не получает. [Git hosting](GIT_HOSTING.md#8-аутентификация).
Новые routes/credentials/scopes не вводятся; Rust/PG и installed-image qualification pending.

## Current human authority: source candidate

Сохранённый product PAT пересекается с текущими ролью и приложениями владельца
из Auth, исходными scopes и project binding. Git scopes не открывают API.
Тот же owner proof может пройти независимый space admission, без синтетического
центрального bearer. Отзыв приложения проверяется до чтения namespace cache.
Отсутствующий или неоднозначный central_sub закрывает запрос.

PR close/reopen с истёкшим proof возвращают403; SQL COMMIT защищён исходным
clock. Accepted merge с возможной native публикацией возвращает503
operation_outcome_unknown и требует exact operation/ref readback. HTTP guard
может дождаться bounded cleanup, но не продлевает разрешение или effect window.
Ни timeout, ни503 не являются доказательством Git rollback; автоматический
повтор публикации запрещён. Оба PR action URL передают один исходный clock.

## Общий Space owner v2

| Метод | Путь | Контракт |
| --- | --- | --- |
| GET, PUT | `/api/v2/spaces/{registry}/{space}/owner-state` | [Source candidate и ограничения lifecycle](SPACE_LIFECYCLE_V2.md) |
| PUT | `/api/v2/spaces/{registry}/{space}/git-group` | Привязать Git-группу по UUID и slug к активному пространству с указанной ревизией |

## Typed Image Build In Task Pipeline

Cross-engine candidate67fe990: 51 unit-тест, atomic-terminal PG, HTTP shell
regression, OCI integration compile и strict all-target Clippy проходят.
Настоящий task TLS build/deployment ещё не подтверждён;
[точные границы проверки](IMAGE_BUILD_QUALIFICATION_20261016.md).
В repository `.forge-ci.yml` v1 job может использовать `image_build` вместо
`commands`:

```yaml
version: 1
jobs:
  application:
    image_build:
      context: .
      dockerfile: Dockerfile
      target: runtime
      descriptor_artifact: delivery/candidate.json
      readable_schema_versions: [1]
```

`target` необязателен. Пути portable relative; Dockerfile разрешается внутри
context. `commands`, job image/tags/secrets/artifacts/allow_failure и default tags
не смешиваются с `image_build`. Неизвестные поля отклоняются. Ручной pipeline без
authenticated `task_intent` это действие не запускает.

Новых HTTP routes нет: используется существующий pipeline API, exact repository
SHA, project SAT, Tracker authority и embedded queue/lease. В immutable v1 plan
добавляется optional `image_build`; обычные jobs сохраняют прежний JSON/hash.
Backend собирает sealed Git context через existing configured Docker daemon и
возвращает artifact `forge/oci-candidate/v1` с immutable image ID/source commit.
Unknown/timeout удерживает original attempt без автоматического rebuild.
Artifact не означает deployment или SDLC acceptance. Подробности:
[ADR-0027](adr/0027-task-backend-image-build.md).

## Репозитории рабочего места Developer

Для служебной учётной записи Developer `GET /api/v1/projects/{project_id}/development-workspace-profiles`
возвращает в `repositories` состав активной Git-группы проекта. Каждый элемент
содержит `key`, `repository_id`, `checkout_path` и `clone_url` Forge. Профиль
задаёт пути настроенных копий. Для остальных Forge использует slug группы и
репозитория. Допускается до 16 готовых hosted-репозиториев.

`Prepare` требует полный SHA каждого репозитория и сохраняет состав группы в
плане операции. Повтор с тем же ключом возвращает исходную операцию. UUID
основного репозитория берётся из назначения Tracker. Запись через Git разрешена
в ветку задачи каждого подготовленного репозитория с действующим правом записи.
При merge Forge сверяет точный PR и его head SHA с принятым списком Tracker.

## Task Pipeline Workspace (Source Candidate)

Optional `task_intent` у прежнего `POST /api/v1/projects/{project_id}/pipelines`
принимает typed `TaskWorkspaceIntent`: `operationKey`, `binding` (прежний
`WorkspaceTaskBinding`), `repositoryId`, exact `sourceCommit`, technical `role`,
`agentId`, `trackerLeaseId`, `holderSubject`, `expectedLeaseVersion`.
Поля intent используют camelCase; прежние `git_ref` и `variables` не меняются.
Runner lease/attempt/generation/workspace ID и готовый receipt не принимаются.
Legacy без intent сохраняет прежний trigger/fingerprint/response.

Task branch требует явный original UUID `Idempotency-Key`, dedicated project SAT
и совпадение опубликованного Tracker project/namespace/repository mapping.
Свежий серверный Tracker reader проверяет текущий role assignment, native binding
и live lease; monotonic heartbeat version допустим только при том же tuple/fence.
Нужен exact SHA с repository `.forge-ci.yml`, без legacy template/manual/tagged
external jobs. Embedded runner обязателен. External poll не получает task jobs.

Embedded runner сохраняет настоящий preparation request до Git IO; повторное
наблюдение не клонирует заново. Receipt записывается до job command и cleanup.
Перед spawn ещё раз проверяются authority и оригинальный submission CAS.
Повторная/неопределённая submission удерживается, не запускается и не становится
фиктивным terminal. Это не новая queue, Tracker claim или writable admission.

`GET /api/v1/projects/{project_id}/pipelines/{pipeline_id}/task-workspace`
с `api:read` того же dedicated service-account subject возвращает `null`, если
original receipt ещё не записан, иначе exact `WorkspaceOperationReceipt`.
Readback исторический: не требует живого Tracker lease, не повторяет Git/command
и не выдаёт runner credential. Чужой project/subject отвергается.
Прежние workspace/candidate/delivery endpoints принимают полученный original
key/hash/binding; receipt остаётся blocked, `dispatchAllowed=false`.
Candidate требует реальные completion ACKs, repository plan и artifact bytes;
task delivery отдельно проверяет current DevOps fence/owner policy/health.

CLI source candidate:

```sh
cicd-cli pipeline run --project "$FORGE_PROJECT" --git-ref "$SOURCE_SHA" \
  --idempotency-key "$ORIGINAL_PIPELINE_KEY" --task-intent intent.json
cicd-cli pipeline task-workspace --project "$FORGE_PROJECT" --id "$PIPELINE_ID"
```

Не выбирать новый key после unknown; не заимствовать runner lease credentials.
Additive journal migration, route policy и OpenAPI registration подключены в
исходниках. Генерация спецификации и квалификация CLI/server ещё не выполнены;
это не утверждение о доступности установленного image.
Source checks не заменяют реальные PostgreSQL/runner/artifact tests.

## Task-bound Nonproduction Delivery

**Source candidate2026-10-13, runtime/PG ещё не квалифицированы.** Existing delivery
Серверный `CICD_LOCAL_DELIVERY_KIND` выбирает `static` (также default при отсутствии)
или `oci`; пустое, неизвестное значение, пробелы и другой регистр отклоняются.
Selector не принимается от агента. `DeliveryCommand` и original hashes не меняются.
Те же POST/GET возвращают untagged server-local `TaskDeliveryReadback`: прежний
`DeliveryReadback` либо OCI readback; static JSON shape сохраняется без wrapper.

OCI HTTP использует существующие `CICD_LOCAL_DELIVERY_ROOT/POLICY`, где policy имеет
прежний OCI формат и `checks.taskExecution`. Target должен быть заранее enrolled
owner-операцией с тем же project/policy hash; HTTP не создаёт target. Local CLI
продолжает использовать `CICD_LOCAL_OCI_ROOT/POLICY`, local-verification и отвергать
taskFence. Его historical receipts остаются owner_local_verification/dispatchAllowed=false.

Task OCI повторно проверяет SAT/project/environment/Tracker перед pointer publication,
Compose и reconciliation publication. Receipt schema `forge/local-oci-operation/v1`,
scope `task_nonproduction_delivery`, dispatchAllowed=true, sdlcAcceptanceVerified=false.
Это не business stage completion. Сохраняются exact daemon/Compose ownership,
immutable image+commit, original-key CAS/unknown hold/no-redispatch и confirmed rollback.
GET читает только оригинальный task receipt и ничего не запускает/renew-ит.

OCI ограничения не расширены: Linux, approved temporary owned Compose project,
одна application, port8000, readonly manifest/data snapshot, no migrations,
реальные version/health/acceptance/compatibility и container/mount/image readbacks.
Это source candidate; compile/PG/actual OCI qualification и generated OpenAPI pending.

Static POST подключён к прежнему static-manifest executor только для заранее опубликованного
owner target: `taskExecution.environment=nonproduction`, exact environment/repository,
Tracker instance/project и lease holder. Окружение должно принадлежать Forge project,
иметь `protected=false` и `required_approvals=0`. Generic Maintainer approval/rollback
не меняются. HTTP не enroll-ит target и не принимает URL, commands или готовый receipt.
Новых queue/controller, agent-side `forge-delivery` или Hermes hooks нет.

В `DeliveryCommand` добавлен optional `taskFence`: `developmentResultId`, `assignmentId`,
`executionId`, `agentId`, `leaseId`, `fencingToken`, `expectedLeaseVersion`, `assignmentHash`.
Для effect он обязателен; legacy без него сохраняет503. Отсутствующие optional поля
не сериализуются, прежние command/policy hashes и immutable blocked receipts сохраняются.
Completed build с genuine completion ACK можно записать только как readonly DevOps
source observation, не как active/writable workspace или текущую Tracker authority.

Сервер читает существующие Tracker `GET /api/v1/issues/{task}/sdlc/lifecycle` и
`GET .../lifecycle/results/{developmentResultId}`: `CICD_TASK_TRACKER_URL` и
`CICD_TASK_TRACKER_READ_TOKEN` с единственным scope `task-tracker:read`.
Accepted Developer result должен совпасть по task/cycle/commit с pipeline snapshot;
текущий assignment — DevOps/Deployment с exact active lease. Scheduler holder и
bound agent machine subject остаются разными identity. Forge не claim/renew/release-ит
Tracker lease и не завершает business stage. Проверяется outer `runtime_state=running`
вместе с lease clock, без переписывания `receipt`. Transport/readback time входит в lease budget.

POST200 возвращает прежний `DeliveryReadback`; новый scope — `task_nonproduction_delivery`,
`dispatchAllowed=true`, но `sdlcAcceptanceVerified=false`: окончательное завершение
принадлежит Tracker. Verified требует actual served manifest/artifact, health и
acceptance probes. Failed/unknown не доказывают отсутствия effect. Original-key replay
не публикует повторно; unknown reconciliation только наблюдает существующий intent.
Для этой read-only reconciliation допустим monotonic heartbeat version при неизменных
assignment/holder/lease/fence. GET остаётся read-only. Expired/foreign/changed/protected
удерживаются. Local CLI/OCI/PostgreSQL adapters отвергают task-fenced команды.
Следующие старые разделы описывают legacy local-verification и отсутствие counterpart.

## Owner-local PostgreSQL CLI

Если current/confirmed manifest pointer повреждён или недоступен, CLI возвращает
JSON `forge/local-postgres-rejection/v1` со статусом `blocked` и reason
`manifest_pointer_unavailable`. Оба SHA в таком ответе отсутствуют: неизвестное
состояние не выдаётся за отсутствие manifest или подтверждённую пару. При
доступных pointers исходная причина отказа и оба значения сохраняются.

`forge-delivery --postgres` — отдельный privileged isolated executor, не новый
HTTP endpoint. Он использует тот же strict `DeliveryCommand`/original lookup,
machine ACL и sealed retained artifact. Policy/credentials/SQL/backup не принимаются
через API. HTTP delivery POST сохраняет503, а GET static history не читает PostgreSQL
или OCI history. OpenAPI не меняется.

CLI stdout: `forge/local-postgres-readback/v1` с immutable original `receipt`,
отдельным optional `reconciledReceipt`, current/confirmed manifest SHA и
reconciliationNeeded. Receipt `forge/local-postgres-operation/v1`, scope
`owner_local_isolated_verification`, содержит generation, database fingerprint,
actual image/container и отдельные probes version/database/health/acceptance/endVersion.
`dispatchAllowed`/`sdlcAcceptanceVerified` false. Typed pre-effect rejection:
`forge/local-postgres-rejection/v1`, status blocked, fixed reason, exit1. Verified
latest receipt exit0, остальные outcomes exit2. Ошибки privileged configuration/auth
не являются proof отсутствия effect; required original-key readback сохраняется.

Validation rejection до accepted intent не создаёт operation. После intent replay
не повторяет dangerous commands. Partial Unknown не разрешает новый key.
[Contract](contracts/MUTABLE_POSTGRES_DELIVERY.md), [операции](OPERATIONS.md#owner-local-postgresql-delivery).

## Owner-local manifest delivery

`POST /api/v1/projects/{project_id}/sdlc/workspace-operations/{operation_key}/delivery-operations`
принимает strict `DeliveryCommand`: `operationKey`, `workspaceOperationKey`,
`original` lookup (original requestHash/task/root/assignment/execution/fence),
`action: deploy|rollback`, `artifactId`, nullable `expectedManifestSha256`.
Deploy требует exact artifact UUID; rollback запрещает artifact selector и требует
exact current SHA256. Null current означает пустой target, не wildcard.
Dedicated machine/project `api:write`, original owner binding/hash проверяются;
legacy запрос без taskFence получает503: authoritative Tracker admission/source binding
недоступны, **deployment effect отсутствует**. Caller receipts/accepted/status/
URLs/commands и неизвестные поля отклоняются422; malformed command400,
credential401/403, owner operation404, changed binding409.

`GET /api/v1/projects/{project_id}/sdlc/workspace-operations/{operation_key}/delivery-operations/{delivery_key}`
с прежним exact lookup и project machine `api:read` читает durable local operation
history. Ответ `DeliveryReadback`: immutable `receipt`, опциональный отдельный
`reconciledReceipt`, `currentManifestSha256`, `confirmedManifestSha256`,
`reconciliationNeeded`. Не создаёт directory/journal, не вызывает probes,
publication, renewal или reconciliation. Нет configured target/policy503,
нет operation404, inconsistent/torn/changed original journal409. `no-store`.

Effect доступен только privileged owner CLI `forge-delivery` с отдельным explicit
local-verification mode, existing machine token и owner root/policy. Receipt scope
`owner_local_verification`, statuses `unavailable|failed|unknown|verified`; version,
servedArtifact, health и acceptance содержат HTTP status/body SHA256/time.
Original workspace receipt остаётся blocked; `dispatchAllowed=false` и
`sdlcAcceptanceVerified=false`. Verified означает эти конкретные owner checks,
не trusted SDLC admission или полную requirements acceptance.
Команды, replay и recovery — [Operations](OPERATIONS.md#owner-local-manifest-delivery).

## Overview

Каталог backend включает ранее применённые версии 1–38. Migration 38 сохраняет
историческую outbox-схему, но не меняет API, DTO, роли и runner protocol.
CLI не применяет migrations; несовместимый ledger/checksum остаётся ошибкой.

Opt-in common Space Git authentication и source-only migration0097 описаны
в [матрице](UNIFIED_SPACE_SURFACES.md#opt-in-human-git-space-admission-source-candidate).
Публичные DTO/URL не меняются, partial activation запрещена.
Opt-in GET /api/v1/catalog/repositories применяет тот же допуск до count/page;
пустой selected даёт items=[]/total=0, включая local admin. Срок SDK proof
сохраняется после SQL ожиданий. Detail /{id} и GET /api/v1/git-groups/{id}/repositories используют тот же proof.
Недоступный detail404 и пустой hidden group не раскрывают metadata/count;
protected404 также private/no-store. Percent-encoded IDs проверяются после
framework decoding, без raw-URI исключений. Другие поверхности отдельно:
[ADR0035](adr/0035-repository-catalog-read-admission.md).

REST API первой версии Forge CI/CD. Контрольная плоскость использует JSON; Git Smart HTTP, artifact download, SSE logs и `/metrics` имеют собственные content types. Основные группы: проекты, запуск пайплайнов, переходы статусов задач, append-only логи, platform resources, auth и Git hosting.

> **Source of truth:** актуальная реализация и OpenAPI-аннотации в `backend/src/api.rs`, `backend/src/platform.rs`, `backend/src/runner_protocol.rs`, `backend/src/git_host.rs`, `backend/src/pulls.rs`; committed contract — `openapi/openapi.yaml`.

## Базовая информация

## Сквозной каталог и выполнение

Каталоги репозиториев (`/catalog/repositories`, `/git-groups/{id}/repositories`,
`/catalog/available-repositories`) возвращают `items` и серверный `total`;
поиск и `limit`/`offset` применяются до выдачи страницы. `managed=true` в общем
каталоге ограничивает выбор подтверждёнными Namespace bindings. Каталог
доступных репозиториев ищет среди unbound записей, не подключает их автоматически.

Для согласованного создания проекта `POST /api/v1/git-groups/{id}/repositories`
поддерживает `import_source` (RepositoryRef, исходное пространство, полный ref и
commit) и `initial_document` (Markdown и время согласования). Эти параметры
доступны подтверждённому человеку-администратору с `ci-cd:write` в активном
целевом пространстве; импорт дополнительно проверяет доступ к исходному
репозиторию. Приватный источник не может стать публичным. Повтор исходного
UUID создаваемого репозитория с тем же payload возвращает готовый результат.

`PUT /api/v1/catalog/repositories/{id}/group` при наличии `expected_source`
сверяет полный ref, commit и видимость перед подключением существующего
hosted-репозитория к целевой группе. Конфликт принятой идентичности или
ревизии отклоняется. Правила сохранения Git-истории описаны в [Git Hosting](GIT_HOSTING.md).
В `/delivery-configurations` `managed=true` ограничивает выдачу конфигурациями
репозиториев сквозных проектов; без флага legacy/unbound semantics сохраняются.
`DeliveryConfig.repository_name` — nullable display metadata, не идентичность.
Старые сохранённые operation readbacks допускают отсутствие этого поля.

Списки деплоев поддерживают `environment_id` и `approval_state` (`pending`,
`approved`, `rejected`, `not_required`). Окружение проверяется на принадлежность
проекту, репозиторию и выбранной конфигурации. Counters и страницы используют
одинаковый фильтр. Эти параметры недопустимы для списка пайплайнов.
`ExecutionRow.started_at`/`finished_at` nullable и описывают pipeline execution;
для deployment timestamps не синтезируются из связанного пайплайна.

UI применяет draft-фильтры после «Применить»/Enter, записывает одно состояние URL
и сбрасывает offset. Deep link деплоя содержит `environment_id` и `deployment_id`
в `/delivery-configs/{id}/environments`; он раскрывает и выделяет конкретную
запись, не выполняя approval/rollback автоматически. Ни эти ссылки, ни managed
catalog flags не расширяют права, lifecycle admission или service scopes.

Каталог репозиториев, карточка и список группы читают эффективные Space ID/state:
подтверждённый owner v2 имеет приоритет над сохранённой v1 binding. Фильтр
sync_available и его total используют тот же lifecycle до pagination.
[Контракт и сохранение прежней истории](SPACE_LIFECYCLE_V2.md).

Новые human endpoints используют прежние scopes/roles и trusted-shared policy.
Machine reader не получает доступа к human routes. Проект Tracker, репозиторий
и CI-конфигурация имеют отдельные DTO; строгие SDLC owner envelopes не меняются.

Project-bound service account с `api:read` может прочитать точный
`GET /api/v1/catalog/repositories/{id}` для связанного с его проектом репозитория.
Этот UUID route проходит существующую проверку project scope; коллекция каталога,
чужой репозиторий и изменения метаданных не получают такого разрешения.
CLI: `cicd-cli repository get --id <uuid>`; возвращённый `public_name` используется
как единое значение `--repo` в Tree/Blob вместе с закреплённым commit.
Central machine credential с `ci-cd:read` использует для этого же точного GET
существующее членство в проекте, как чтение PR и исходников; чужая metadata,
коллекция каталога и запись по этому пути остаются закрыты.

| Endpoint | Назначение |
| --- | --- |
| `GET /api/v1/workspace-spaces` | Допущенные пространства, поиск и пагинация. `include_metrics=false` возвращает метаданные, поля `repositories` и `latest_status` равны `null`. По умолчанию метрики рассчитываются для возвращаемой страницы. Выбор проектов оставляет пространства их подтверждённых связей внутри выбранного набора. Явный пустой набор пространств или проектов возвращает пустую страницу. |
| `GET /api/v1/workspace-spaces/{registry}/{space}` | Точные метаданные пространства и его Git-группа, если она привязана. Необязательный параметр `project` задаёт точную пару `tracker_instance_id/project_id`. Недоступная пара проекта и пространства возвращает 404. |
| `GET .../summary` | Счётчики пространства |
| `GET .../pipelines`, `GET .../deployments` | Пайплайны и деплои пространства. `latest=true` выбирает последний пайплайн каждой CI-конфигурации до применения фильтров запуска. Пайплайны включают имена первых пяти этапов. |
| Задачи в `GET .../pipelines` | `tasks` содержит прямую привязку запуска и задачи PR, чей исходный или merge SHA точно совпадает с коммитом запуска в том же репозитории и пространстве. Элемент содержит UUID задачи и инстанса Tracker, а также сохранённый ключ, когда он известен. |
| `GET /api/v1/workspace-spaces/{registry}/{space}/stands` | Стенды допущенных репозиториев и общее количество. Поддерживает `view_spaces`, `view_projects`, `repository_id`, `limit` (1–100) и `offset`. Возвращает время запуска, Git ref и статус последней попытки, а также commit и время запуска последней выкладки с подтверждённым receipt. |
| `GET /api/v1/workspace-spaces/{registry}/{space}/development-workspaces` | Рабочие окружения пространства или выбранного Tracker-проекта. Применяет допуск к репозиторию и точную привязку окружения к Tracker-проекту. Поддерживает `view_spaces`, `view_projects`, `repository_id`, `workspace_id`, `limit` (1–100) и `offset`. Возвращает состояние, готовность и занятость окружения. |
| `GET /api/v1/workspace-summary`, `GET /api/v1/workspace-pipelines` | Общая сводка и список для дашборда |
| `GET /api/v1/catalog/repositories` | UUID-каталог hosted/external, `search`, `group_id`, `limit`, `offset` |
| `GET /api/v1/catalog/repositories/{id}` | Метаданные точного UUID; ограниченное чтение service account по связи с проектом |
| `GET /api/v1/catalog/repositories/{id}/pipelines`, `.../deployments` | Отдельные списки репозитория |
| `GET/POST /api/v1/catalog/repositories/{id}/delivery-configs` | Конфигурации и атомарное создание с `operation_id` |
| `GET /api/v1/catalog/repositories/{id}/delivery-config-operations/{operation}` | Readback исходной операции, только её actor |
| `GET/PUT /api/v1/catalog/repositories/{id}/push-config` | Явный выбор nullable `configuration_id` для push |
| `GET /api/v1/delivery-configurations`, `GET .../{id}` | Настройки конфигураций; `unbound=true` для диагностики legacy |

Execution lists возвращают `{items,total}` после серверных фильтров:
`repository_id`, `configuration_id`, `status`, `git_ref`, ISO `since`/`until`,
`limit` (1–100), `offset`. Чужая repository/config identity относительно route
возвращает 409. Counts используют тот же фильтр, страницы не размножаются joins.
При недоступном подтверждении допуска каталог отвечает 503. Подтверждённый
пустой допуск возвращает 200 с пустым списком. Архивированное пространство
убрано из списка, его история читается по точному адресу при наличии прав.

Legacy `/api/v1/projects` и `project_id` продолжают обозначать CI-конфигурацию.
`PUT .../delivery-configs/{project_id}` сохраняет явное immutable attach.
Bound `repository_url` нельзя заменить, удаление конфигурации с history или
managed binding возвращает 409. Новые starts/mutations проходят archive guards.

## Базовые параметры

- Base URL: `http://{host}:22801/api/v1`
- Content-Type: `application/json`
- Auth: conditional. Без непустого `CICD_AUTH_SECRET` API работает в trusted-network режиме; с секретом большинство endpoint-ов требует `Authorization: Bearer <JWT-or-PAT>`.
- Версионирование: path-based `/api/v1`.
- Сериализация: `serde_json`, `snake_case` для enum-значений статусов.
- Ошибки: `{"error":{"code":"...","message":"...","request_id":"..."}}` с соответствующим HTTP статусом и header `x-request-id`.

## SDLC Workspace Operation

OCI continuation реализуется только privileged local CLI `forge-delivery --oci`.
Existing HTTP delivery POST остаётся503; HTTP GET ниже читает static history,
не OCI target. OCI readback/reconcile — CLI flags и отдельный owner root/policy;
mutable data/migrations заблокированы. [ADR-0021](adr/0021-owner-local-oci-readonly-data.md).

Filesystem preparation helper существует только как внутренний Rust primitive.
HTTP routes ниже его не вызывают: producer source binding отсутствует, ответы
остаются blocked. Они переиспользуют только общий read-only verifier, не `prepare`
или создание workspace. DTO/OpenAPI соответствуют source-срезу. Local preparation journals не
принимаются как authority или trusted receipt.

Source-срез: [delivery contract](SDLC_DELIVERY_V1.md#source-slice-task-bound-workspace-operation-2026-10-04),
[ADR-0018](adr/0018-blocked-workspace-operation-ledger.md). DTO и пути экспортируются
Rust exporter в `openapi/openapi.yaml`; request использует camelCase.

- POST `/api/v1/projects/{project_id}/sdlc/workspace-operations`: strict
  `WorkspaceOperationRequest`, максимум 16 KiB. Dedicated project-bound Forge
  service account, `api:write`. 200 — immutable **blocked operation receipt**,
  не workspace preparation/admission.
- GET `/api/v1/projects/{project_id}/sdlc/workspace-operations/{operation_key}`:
  тот же subject, `api:read`; обязательные query `requestHash`, `taskId`,
  `rootTaskId`, `assignmentId`, `executionId`, `fencingToken` должны совпасть
  с original receipt. Ответ содержит original receipt и fresh lease observation.

Configured auth и `CICD_SDLC_WORKSPACE_SUBJECT` (non-nil service-account UUID)
обязательны. Human/admin, Central PAT и runner credentials не имеют prepare/lookup
rights. Не настроенный subject — 503; чужие project/subject/scopes — 403;
revoked token — 401; нет owned original key — 404; changed payload/key, stale
binding/hash, wrong lease/attempt/generation/repository/SHA — 409. Неизвестные
request fields, включая receipt/readiness/stopped, отклоняются (422);
oversized body — 413; invalid typed values/readonly-write request — 400.

`operationKey` — 1–128 ASCII букв/цифр/`_.:-`; SHA-256 — 64 lowercase hex,
source SHA — 40 lowercase hex. `workspaceId` — existing inventory ID
`attempt-{attempt UUID}-{generation}-{nonce UUID simple}`, не путь/URL.
`workspaceGeneration` и Tracker `binding.fencingToken` независимы.
`binding.trackerInstanceId` — exact строковый namespace (не UUID), 1–256 bytes,
без control/краевого whitespace; Tracker revision/fence — `1..9007199254740991`,
как actual owner reservation DTO. Поля только declared, не admitted authority.
PM отсутствует; write request допускается только для Developer, но не выдаёт
write capability, branch или credentials.

Новая операция требует явного repository UUID в delivery configuration: совпадение
хвоста clone URL не подтверждает связь. Несвязанный или чужой repository даёт 409
без ledger row; original-key replay сохраняет прежний immutable receipt.

Receipt `schema=forge/workspace-operation-receipt/v1`, `status=blocked`,
`dispatchAllowed=false` содержит owner-issued UUID, время, hash и exact original
request. Admission/workspace authority blockers обязательны. Optional owner-local
physical pin/clean checks не заменяют Tracker authority. POST replay не сверяет
заново resource и не renew-ит head; fresh expiry/reconciliation доступны отдельным
GET. Expiry и terminal без accepted completion не дают stop/cleanup proof.

При заданном observation root новый POST использует общий read-only verifier:
owner-local bare config и checkout config проходят закрытый allowlist;
detached HEAD/origin, index manifest/flags и реальные blob bytes/types/Git modes
сверяются с pinned tree. `git status` и stat cache не дают
`physicalSourceObserved=true`. Dirty/unsupported state — 409 без новой ledger row;
timeout/истёкший scan budget — 503, также без receipt. Общий deadline HTTP preflight
остаётся 3 секунды, включая ожидание scan slot. Максимум два physical worker-а на
процесс; cancellation/deadline проверяются между entries и 64 KiB chunks. Slot
ограничивает только filesystem IO, не Tracker business capacity или assignments.
Он удерживается самим worker-ом до выхода, даже если request уже отменён. Блокирующий
OS IO нельзя принудительно остановить cooperative flag; после возвращения IO scan
не продолжается, slot не освобождается преждевременно. Это не OS sandbox.
`physicalSourceObserved` в original receipt исторический; GET/replay не обновляют
его и не выполняют новый physical scan. Fresh GET относится только к lease state.

## Candidate evidence readback

GET `/api/v1/projects/{project_id}/sdlc/workspace-operations/{operation_key}/candidate-evidence`
использует тот же dedicated subject, `api:read` и original lookup query, что
workspace operation GET. Нет caller-selected pipeline: он выводится из original
lease. Чужой key/subject не раскрывается; changed hash/binding или superseded
attempt/generation/source возвращают409. Ответ200/no-store содержит immutable
`operationReceipt` и отдельное текущее `forge/candidate-evidence-readback/v1`.
Этот readback не записывает новый receipt, не запускает job/clone/push/deployment
и не повторяет effect после unknown outcome.

`candidateObserved=true` требует exact repository `.forge-ci.yml` bytes из
bare Git/full source SHA, совпадения persisted pipeline pin, config/plan SHA256,
успешного законченного pipeline и всех его jobs/latest attempts. Каждый latest
runner lease обязан иметь accepted terminal completion discriminator migration39;
expiry/manual success не заменяют ACK. Required artifact paths должны быть
загружены тем же attempt; metadata SHA/size дополнительно сверяются с реальными
retained regular file bytes внутри owner artifact root. Symlinks/reparse points,
неподходящий attempt, missing/expired/purged/tampered artifact закрывают gate.
Raw config, команды, storage paths, credentials и task titles не возвращаются.

Лимиты:1000 jobs,32 artifacts,32MiB на artifact,128MiB суммарно; Git output
256KiB/3s, общий IO observation budget5s. Artifact hashing потоковое, максимум
два blocking workers на процесс с cooperative deadline и slot до actual exit.
Это bounded owner-local observation по DB snapshot, не атомарный filesystem
snapshot, не OS sandbox и не отдельная бизнес-очередь.

Даже при verified local candidate остаются обязательные blockers: Tracker
admission/source binding, candidate write authority, served deployment identity,
health, acceptance и confirmed rollback version. `dispatchAllowed`,
`deploymentVerified`, `acceptanceVerified` всегда false. Legacy template,
unresolved SHA, process health или metadata deployment success не проходят SDLC.
Authoritative producer counterpart пока отсутствует; этот API не выдаёт trusted
`base-sdlc/candidate-receipt/v1` и не разрешает mutation в других сервисах.

```bash
curl -fsS -H "Authorization: Bearer $CICD_SDLC_TOKEN" \
  "$CICD_API_URL/api/v1/projects/$PROJECT_ID/sdlc/workspace-operations/$OPERATION_KEY/candidate-evidence?requestHash=$REQUEST_HASH&taskId=$TASK_ID&rootTaskId=$ROOT_TASK_ID&assignmentId=$ASSIGNMENT_ID&executionId=$EXECUTION_ID&fencingToken=$FENCING_TOKEN"
```

## Runner Terminal Readback

`GET /api/v1/runner/leases/{lease_id}/receipt` требует актуальную runner credential,
даже в trusted-network режиме. Human/admin PAT или credential другого runner её
не заменяет; чужой/несуществующий lease — одинаковый `404`, revoked/expired
runner credential — `401`. Ответ `200`, `Cache-Control: no-store` содержит:
`protocolVersion`, `leaseId`, `attemptId`, `fencingToken`, `leaseStatus`,
`terminalStatus`, `completedAt`, `terminalAcknowledged`. Нет lease token,
diagnostic, task titles или команд.

`terminalAcknowledged=true` требует persisted terminal completed/canceled lease,
совпадения terminal attempt status и времени окончания, а также ненулевого
`job_leases.completion_received_at`: его пишет только принятый authenticated
completion. Cancel-on-expiry и исторические terminal rows без такого признака
возвращают `false`, как active/expired/mismatched attempt; это не разрешение
cleanup/retry. Новая попытка job не подменяет
identity прежнего receipt. Это runner completion readback, **не** SDLC delivery
receipt. POST completion остаётся прежней мутацией; unknown POST сверяется GET,
а не повторной отправкой. Client требует exact version/lease/attempt/generation/
outcome и terminal lease status; bounded body, без redirect/automatic retry.

После истечения lease подготовленная Kubernetes-попытка может подтвердить
неуспех без Pod UID. Forge проверяет исходный attempt, generation и владельца,
запечатанную квитанцию об отсутствии отправки либо об отказе admission и повторно
читает Kubernetes. Истечение lease без такой сверки не освобождает задание для
retry. Runner сохраняет custody до получения authenticated completion receipt. Для
Helm-выкладки подтверждённое отсутствие запуска сохраняется сервером как
`no-effect` в исходной попытке. Результат закрывает неуспешную выкладку без
квитанции релиза и изменения состояния стенда. То же правило применяется к
неуспеху до истечения lease.

```bash
curl -fsS -H "Authorization: Bearer $CICD_RUNNER_CREDENTIAL" \
  "$CICD_API_URL/api/v1/runner/leases/$LEASE_ID/receipt"
```

## Коды ответов

| Код | Назначение |
|---|---|
| 200 OK | Успешный GET, успешный POST с результатом |
| 400 Bad Request | Невалидный ввод, невалидный transition |
| 401 Unauthorized | Отсутствует или невалиден Bearer token при включённом `CICD_AUTH_SECRET` |
| 403 Forbidden | Роль principal не допускает route |
| 404 Not Found | Ресурс не найден |
| 409 Conflict | Недопустимое состояние операции |
| 410 Gone | Lease или protocol resource истёк |
| 429 Too Many Requests | In-process rate limit по client key |
| 500 Internal Server Error | Внутренняя ошибка; детали логируются server-side, клиент получает безопасное сообщение |
| 503 Service Unavailable | БД недоступна |

---

## Реализованные эндпоинты

### Health

| Метод | Путь | Назначение |
|---|---|---|
| GET | `/health` | Liveness-check процесса backend |
| GET | `/readiness` | Readiness-check PostgreSQL и SQLx migrations |
| GET | `/openapi.json` | OpenAPI JSON document |
| GET | `/metrics` | Prometheus text exposition, полный путь без `/api/v1` |

#### GET /api/v1/health

Liveness-проверка процесса backend. Не требует БД и не подтверждает готовность PostgreSQL или migrations.

**Response 200:**
```json
{
  "status": "ok",
  "service": "cicd"
}
```

**curl:**
```bash
curl -sS http://127.0.0.1:22801/api/v1/health
```

#### GET /api/v1/readiness

Readiness-проверка backend dependency boundary. Endpoint требует подключённый PostgreSQL pool, выполняет короткий `SELECT 1` и сверяет `_sqlx_migrations` с configured SQLx migrations (`CICD_MIGRATIONS_DIR` или `backend/migrations`) по version/checksum.

**Response 200:**
```json
{
  "status": "ready",
  "service": "cicd",
  "database": "ok",
  "migrations": {
    "status": "ok",
    "latest_applied_version": 118,
    "latest_required_version": 118,
    "pending_versions": [],
    "checksum_mismatches": [],
    "unknown_applied_versions": [],
    "error": null
  }
}
```

**Response 503:** та же JSON-форма со `status: "not_ready"`; `database` становится `unavailable` при недоступной БД, а `migrations.status` показывает `pending`, `mismatch` или `unknown`.

**curl:**
```bash
curl -sS http://127.0.0.1:22801/api/v1/readiness
```

#### GET /api/v1/openapi.json

Возвращает текущий OpenAPI document в JSON-формате. Не требует БД.

#### GET /metrics

Возвращает Prometheus text exposition. В MVP endpoint не имеет отдельной production-grade protection; используйте общую сетевую/auth boundary.

---

### Auth

В платформенном режиме Forge проверяет тип субъекта по Central Auth.
Обычные пользовательские маршруты требуют `human`. Выполнение по
назначению и делегированные токены допускают профиль `agent` с действующими
привязками и полномочиями. Чтение данных namespace и команды его владельца
требуют зарегистрированный субъект `service` с соответствующим scope.

| Метод | Путь | Назначение |
|---|---|---|
| POST | `/auth/login` | Выдать access token и refresh session |
| POST | `/auth/refresh` | Обновить пару токенов |
| POST | `/auth/logout` | Отозвать refresh session |

Auth enforcement включается только если задан непустой `CICD_AUTH_SECRET`. Access token — JWT HS256 на 15 минут, содержит `sessions.id` и `users.token_version`, а protected API на каждом запросе проверяет активную session, enabled user, текущую роль и token version из БД. Refresh token хранится hash-ом в `sessions`, rotate-ится через `/auth/refresh` и отзывается через `/auth/logout`. Browser flow получает refresh token в `HttpOnly; SameSite=Lax` cookie `forge_refresh` и CSRF companion cookie `forge_csrf`; `/auth/refresh` и `/auth/logout` с cookie требуют совпадающий `X-CSRF-Token`. Rotation/reuse сериализуются по session family; повторное использование уже заменённого refresh token отзывает всю family и один раз инвалидирует ранее выданные access JWT через `users.token_version`. Body `refresh_token` остаётся совместимым для CLI/API clients и legacy dashboard migration. PAT `cicd_...` принимается как Bearer token при включённом enforcement; новые PAT в auth-mode требуют `project_id`, имеют явные scopes и срок действия.

#### POST /api/v1/auth/login

Маршрут принимает локальные учётные данные Forge в режиме standalone.
При настроенном `CICD_AUTH__CENTRAL_JWKS_URI` он возвращает 403.
Платформенный браузерный вход выполняет Central Auth.

**Request body:**
```json
{"username":"admin","password":"..."}
```

**Response 200:** backend также выставляет `Set-Cookie: forge_refresh=...; Path=/api/v1/auth; HttpOnly; SameSite=Lax` и `Set-Cookie: forge_csrf=...; Path=/; SameSite=Lax`.
```json
{"access_token":"...","expires_at":1787859000,"refresh_token":"..."}
```

**Errors:** `400` — пустой username/password; `401` — credential invalid или user disabled; `429` — login rate limit.

#### POST /api/v1/auth/refresh

**Request body (CLI/API clients):**
```json
{"refresh_token":"..."}
```

**Browser request:** отправляет cookie `forge_refresh`/`forge_csrf`, body `{"refresh_token":""}` и header `X-CSRF-Token: <forge_csrf>`.

**Response 200:** структура `TokenPair`, как у login; refresh cookie и CSRF cookie rotate-ятся.

#### POST /api/v1/auth/logout

Идемпотентно отзывает refresh session по переданному refresh token или по cookie `forge_refresh` + `X-CSRF-Token`. Session-bound access JWT с тем же `sessions.id` после logout перестаёт проходить protected API сразу; повторное использование уже заменённого refresh token приводит к `401`, отзывает всю `family_id` и один раз повышает `users.token_version`.

**Request body:**
```json
{"refresh_token":"..."}
```

**Response 200:**
```json
{"revoked": true}
```

---

### Rate Limits

In-process fixed-window limiter выполняется до auth/handler и возвращает стандартный error envelope с code `rate_limited`. Client key — IP реального TCP peer, без порта. Недоверенные `X-Forwarded-For` и `X-Real-IP` игнорируются; при отсутствии socket metadata используется общий `unknown` bucket. За reverse proxy клиенты разделяют его бюджет. Отдельная trusted-proxy policy пока не реализована: передача заголовка не включает доверие к нему.

| Класс | Routes | Лимит |
|---|---|---:|
| `auth-login` | `POST /api/v1/auth/login` | 30/min |
| `auth-refresh` | `POST /api/v1/auth/refresh` | 120/min |
| `auth-logout` | `POST /api/v1/auth/logout` | 120/min |
| `internal-git-push` | `POST /api/v1/internal/git-push`, `POST /api/v1/internal/development-workspace-git-check` | общий лимит 120/min |
| `git-read` / `git-push` | `/git/*` Smart HTTP | 240/min |
| `artifact-upload` | `POST /api/v1/jobs/{job_id}/artifacts` | 60/min |
| `api-read` / `api-write` | прочие `/api/*` routes | 1200/min read, 600/min write |

`/api/v1/health`, `/api/v1/readiness`, `/api/v1/openapi.json` и `/metrics` не ограничиваются этим middleware. Distributed limiter, per-account lockout, proxy-level request body/time/concurrency policy остаются target.

---

### Request Body Limits

Axum extractor limit настроен явно для routes, где payload может быть больше общего JSON control-plane профиля. Превышение лимита отклоняется до handler-а с HTTP `413 Payload Too Large`; для Git gzip RPC сервер дополнительно проверяет размер тела после распаковки.

| Route | Content type | Лимит |
|---|---|---:|
| `POST /api/v1/jobs/{job_id}/artifacts` | raw artifact body | 50 MiB |
| `POST /api/v1/runner/leases/{lease_id}/artifacts` | raw declared artifact body | 50 MiB |
| `POST /git/{repo}/git-upload-pack` | Git Smart HTTP RPC | 100 MiB |
| `POST /git/{repo}/git-receive-pack` | Git Smart HTTP RPC | 100 MiB |
| `POST /api/v1/jobs/{job_id}/test-report` | JSON string with JUnit XML | 10 MiB |
| `POST /api/v1/jobs/{job_id}/logs` | JSON log append | 1 MiB |
| `POST /api/v1/runner/leases/{lease_id}/logs` | JSON log batch | 1 MiB |

Остальные JSON mutation endpoints остаются в стандартном малом профиле Axum для control-plane команд. Reverse-proxy body/time/concurrency policy и quota-aware artifact reservations остаются target.

---

### Projects

| Метод | Путь | Назначение |
|---|---|---|
| GET | `/projects` | Список проектов |
| POST | `/projects` | Создание проекта |
| GET | `/projects/{project_id}` | Получить проект |
| PATCH | `/projects/{project_id}` | Частичное обновление проекта |
| DELETE | `/projects/{project_id}` | Удалить проект (каскадно с пайплайнами) |

#### GET /api/v1/projects

Возвращает список проектов, отсортированных по `created_at DESC`. Query params: `limit` и `offset`, лимит capped до 200.

**Response 200:**
```json
[
  {
    "id": "550e8400-e29b-41d4-a716-446655440000",
    "name": "my-service",
    "repository_url": "git@github.com:org/my-service.git",
    "default_branch": "main",
    "created_at": "2026-08-26T10:00:00Z"
  }
]
```

**curl:**
```bash
curl -sS 'http://127.0.0.1:22801/api/v1/projects?limit=50&offset=0'
```

#### POST /api/v1/projects

Создаёт новый проект. `id` генерируется сервером (`Uuid::new_v4()`).

**Request body:**
```json
{
  "name": "my-service",
  "repository_url": "git@github.com:org/my-service.git",
  "default_branch": "main"
}
```

| Поле | Тип | Required | Описание |
|---|---|---|---|
| `name` | string | yes | Уникальное имя проекта (non-empty) |
| `repository_url` | string | yes | HTTP(S), SSH, Git URL с host и путём репозитория либо SSH `user@host:path` |
| `default_branch` | string | no | Ветка по умолчанию, default `"main"` |

Одна доменная проверка `repository_url` применяется к POST и PATCH до записи
в БД. Внешние пробелы удаляются; внутри адреса whitespace/control-символы и
обратный слэш запрещены. URL должен явно содержать разрешённую схему,
непустые host и repository path; SCP-форма поддерживает `user@host:path`,
включая bracketed IPv6. Host проходит network-host parsing; SSH/SCP host с
некорректным percent encoding или ведущим дефисом отклоняется до записи.
SSH/SCP username с ведущим дефисом, включая SSH `%2D`/`%2d`, также отклоняется;
для HTTP(S) это ограничение username не применяется.
Local/file paths, passwords, query и fragment
не принимаются. Расширение `.git` необязательно. Проверка синтаксическая:
она не обращается к сети и не обещает доступность репозитория или SSH runner.

**Response 200:**
```json
{
  "id": "550e8400-e29b-41d4-a716-446655440000",
  "name": "my-service",
  "repository_url": "git@github.com:org/my-service.git",
  "default_branch": "main",
  "created_at": "2026-08-26T10:00:00Z"
}
```

**Errors:**
- `400` — `name` или `repository_url` пустые либо формат URL репозитория непригоден.
- `500` — duplicate name (unique constraint violation) или ошибка БД.

**curl:**
```bash
curl -sS -X POST http://127.0.0.1:22801/api/v1/projects \
  -H 'content-type: application/json' \
  -d '{"name":"my-service","repository_url":"git@github.com:org/my-service.git"}'
```

#### GET /api/v1/projects/{project_id}

Возвращает один проект по UUID.

**Response 200:** объект проекта (см. POST).

**Errors:** `404` — проект не найден.

**curl:**
```bash
curl -sS http://127.0.0.1:22801/api/v1/projects/$PROJECT_ID
```

#### PATCH /api/v1/projects/{project_id}

Частичное обновление: достаточно передать только изменяемые поля, остальные сохраняются (`COALESCE`).

**Request body (все поля опциональны, минимум одно):**
```json
{
  "default_branch": "release"
}
```

| Поле | Тип | Required | Описание |
|---|---|---|---|
| `name` | string | no | Новое имя (non-empty при передаче) |
| `repository_url` | string | no | Новый URL репозитория; проверяется по тем же правилам, что при создании |
| `default_branch` | string | no | Новая ветка по умолчанию |
| `max_running_jobs` | integer or null | no | Максимум одновременно active lease для проекта: `1..4096`; `null` снимает cap, отсутствие поля сохраняет текущее значение |

**Response 200:** обновлённый объект проекта.

**Errors:**
- `400` — тело пустое (`{}`), переданное поле пустое либо формат URL репозитория непригоден.
- `404` — проект не найден.
- `500` — duplicate name.

**curl:**
```bash
curl -sS -X PATCH http://127.0.0.1:22801/api/v1/projects/$PROJECT_ID \
  -H 'content-type: application/json' \
  -d '{"default_branch":"release"}'
```

#### DELETE /api/v1/projects/{project_id}

Удаляет проект. Все связанные пайплайны, стадии, джобы и логи удаляются каскадно (`ON DELETE CASCADE`).

**Response 200:**
```json
{"deleted": "550e8400-e29b-41d4-a716-446655440000"}
```

**Errors:** `404` — проект не найден.

**curl:**
```bash
curl -sS -X DELETE http://127.0.0.1:22801/api/v1/projects/$PROJECT_ID
```

---

### Pipelines

| Метод | Путь | Назначение |
|---|---|---|
| GET | `/projects/{project_id}/pipelines` | Список пайплайнов проекта |
| POST | `/projects/{project_id}/pipelines` | Запуск пайплайна |
| GET | `/pipelines/{pipeline_id}` | Детали пайплайна (stages + jobs) |

#### GET /api/v1/projects/{project_id}/pipelines

Возвращает страницу пайплайнов проекта и точный итог по текущей области доступа
и выбранному представлению. Порядок `created_at DESC, id DESC`. Параметры `limit` и
`offset` определяют порцию, предел `limit` равен 200. При смещении за концом
списка `items` пуст, `total` сохраняет полный итог.

**Path params:**

| Параметр | Тип | Описание |
|---|---|---|
| `project_id` | UUID | ID проекта |

**Response 200:**
```json
{
  "items": [
    {
      "id": "a1b2c3d4-...",
      "project_id": "550e8400-...",
      "git_ref": "main",
      "status": "queued",
      "created_at": "2026-08-26T10:05:00Z",
      "started_at": null,
      "finished_at": null
    }
  ],
  "total": 1
}
```

**Errors:**
- `503` — БД недоступна.
- `500` — ошибка БД.

**curl:**
```bash
curl -sS http://127.0.0.1:22801/api/v1/projects/$PROJECT_ID/pipelines
```

#### POST /api/v1/projects/{project_id}/pipelines

Новый запуск получает обязательный `.forge-ci.yml` выбранного локального
commit. Единственный формат планирования описан в
[Pipeline DSL](contracts/PIPELINE_DSL.md). Отсутствующий рецепт даёт 409,
некорректный документ — 400. Отказ оставляет pipeline, plan и очередь без записи.
Повтор принятого запроса возвращает сохранённый результат без планирования.

Для исторического запуска после миграции `0121` детали возвращают
`plan: null` и сохраняют stages и jobs. Команды retry и ручного старта
требуют исполняемый план. При его отсутствии API возвращает 409.

**Path params:**

| Параметр | Тип | Описание |
|---|---|---|
| `project_id` | UUID | ID проекта |

**Headers:**

| Header | Required | Описание |
|---|---|---|
| `Idempotency-Key` | no | UUID на одно намерение запуска. Повтор с тем же key и тем же body возвращает первоначальный pipeline и header `Idempotency-Replayed: true`; тот же key с другим `git_ref`/`variables` возвращает `409`. |

**Request body:**
```json
{
  "git_ref": "main",
  "variables": {
    "deploy_env": "staging"
  }
}
```

| Поле | Тип | Required | Описание |
|---|---|---|---|
| `git_ref` | string | no | Git-реф, default `"main"` |
| `variables` | object<string,string> | no | Переменные ручного запуска; runner экспортирует только `CICD_VAR_<UPPER_SNAKE_KEY>` |

**Response 200** — `PipelineDetail` с pipeline, runtime-стадиями и jobs.
Поле `plan` содержит immutable `v1-dag` snapshot, исходный рецепт,
SHA-256 рецепта и плана, parser version, выбранный commit и DAG edges.
Сведения о полях хранилища приведены в [модели данных](DATA_MODEL.md#22-pipeline_plans).

Для v1 `.forge-ci.yml` plan имеет `format: "v1-dag"`, `version: 1`, `parser_version: "forge-dsl/1.0.0"`, массив `jobs[]` с `key`, исходными `commands[]`, runtime `command` (`set -e` script), `needs[]`, `required_tags[]`, `required_secrets[]`, `artifact_paths[]`, resolved runtime stage/position и массив `dependencies[]` вида `{from,to}`. `defaults.tags` наследуется job-ами, `jobs.*.tags` заменяет defaults; tags сохраняются в `jobs.required_tags`/`job_queue.required_tags` и учитываются external runner claim. `jobs.*.secrets` сохраняется в `jobs.required_secrets`, попадает в `LeaseOffer.attempt.secrets` и ограничивает lease-scoped `secrets:resolve`. `jobs.*.artifacts.paths` сохраняется в `jobs.artifact_paths`, попадает в `LeaseOffer.attempt.artifacts`, embedded runner и external `forge-runner` собирают эти relative file paths и сохраняют metadata в `artifacts`. Unsupported v1 ключи (`on`, `retry`, `artifacts.expire_in`) пока отклоняются `400`, а не игнорируются.

**Errors:**
- `400` — некорректный `Idempotency-Key` или pipeline config.
- `409` — тот же `Idempotency-Key` использован с другим fingerprint запроса.
- `404` — проект не найден.
- `503` — БД недоступна.
- `500` — ошибка БД.

**curl:**
```bash
curl -sS -X POST http://127.0.0.1:22801/api/v1/projects/$PROJECT_ID/pipelines \
  -H 'content-type: application/json' \
  -H "Idempotency-Key: $(uuidgen)" \
  -d '{"git_ref":"main"}'
```

#### GET /api/v1/pipelines/{pipeline_id}

Возвращает детали пайплайна: метаданные + массив стадий с задачами. Стадии отсортированы по `position`, jobs внутри стадии — по `position`.

Task child может читать только свой exact original pipeline после проверки current
credential/context и live Auth/Tracker authority. Для него успешный ответ имеет
`Cache-Control: no-store`; чужой project/task и superseded child получают отказ.
Response DTO и legacy SAT/User authorization сохранены. Этот доступ не открывает
pipeline list, retry/cancel, delivery или rollback; CI status остаётся фактическим,
включая queued/failed. [Credential binding](TASK_CREDENTIAL_RENEWAL.md#exact-task-owned-pipelinedetail).

**Path params:**

| Параметр | Тип | Описание |
|---|---|---|
| `pipeline_id` | UUID | ID пайплайна |

**Response 200** — `PipelineDetail` (структура аналогична POST above).

Stage в ответе использует `#[serde(flatten)]`: поля stage (`id`, `pipeline_id`, `name`, `position`, `status`) и `jobs` находятся на одном уровне в каждом элементе массива `stages`.

**Errors:**
- `404` — пайплайн не найден.
- `503` — БД недоступна.
- `500` — ошибка БД.

**curl:**
```bash
curl -sS http://127.0.0.1:22801/api/v1/pipelines/$PIPELINE_ID
```

---


### Git-код, теги и релизы

Git Smart HTTP discovery и RPC отвечают на отсутствие/неверный credential
статусом `401` с `WWW-Authenticate: Basic realm="Forge Git"`, чтобы обычный
Git-клиент мог вызвать credential helper. Запрет по правам остаётся `403`.

| Метод | Путь | Назначение |
|---|---|---|
| GET | `/repos/{repo}/tree?ref=&path=&limit=&offset=&search=` | Порция `items` и итог `total` по содержимому выбранной папки |
| GET | `/repos/{repo}/blob?ref=&path=` | Текст файла, до 512 KiB с bounded чтением Git stdout; полный `size` сохраняется, binary возвращает флаг без content |
| GET | `/repos/{repo}/tags?limit=&offset=&search=` | Git tags, отсортированные по дате; optional bounded page/search |
| GET/POST | `/repos/{repo}/releases` | Порция релизов / создание релиза |
| GET/PUT/DELETE | `/repos/{repo}/releases/{tag}` | Один релиз / изменение метаданных / удаление метаданных |

Список возвращает `items` и точный `total` релизов доступного репозитория. `limit` принимает 1–100, по умолчанию 50. `offset` по умолчанию 0. Пустая порция за пределами списка сохраняет итог.

Создание релиза для занятого тега возвращает HTTP 409 с сообщением `release_tag_already_exists`. Для изменения существующего релиза передайте `name`, `description` и `prerelease` в PUT по адресу тега. PUT возвращает HTTP 404, если релиз удалён. Удаление релиза сохраняет Git-тег.

Чтение файлов, дерева и истории передаёт в Git выбранный `ref`/`branch`.
Tree/blob возвращают HTTP 404, если репозиторий, ref или объект не найден;
эти ответы описаны в OpenAPI и используют общий формат ошибки API.
Если параметр отсутствует, используется `HEAD` самого bare-репозитория.
Неразрешимый `HEAD` возвращает ошибку; подстановки `main` или `master` нет.
Явный ref остаётся доступен независимо от настройки `HEAD`.
Правила Smart HTTP описаны в [Git hosting](GIT_HOSTING.md#4-smart-http).

`GET /repos/{repo}/refs` и `GET /repos/{repo}/tags` возвращают
`{"items":[...],"total":N}`. `limit` по умолчанию равен 100 и ограничен
диапазоном `1..200`. `offset` по умолчанию равен 0. `search` проверяет
короткое имя без учёта регистра. Для `/refs` фильтр `kind` принимает
`branch`, `tag` или `other`. Итог учитывает фильтры и сохраняется, если
`offset` вышел за конец списка. Ссылки упорядочены по полному имени.
Теги упорядочены от новых к старым с сортировкой по имени при совпадении даты.
Экран передаёт рассчитанный размер порции, подсказки форм запрашивают до 50
совпадений и уточняют поиск по мере ввода.

`GET /repos/{repo}/tree` возвращает `{"items":[...],"total":N}` для
непосредственного содержимого папки `path` на выбранной ревизии `ref`.
Каталоги предшествуют файлам. `total` учитывает поиск без учёта регистра,
а `offset` применяется к уже отфильтрованным записям. Значение `limit`
по умолчанию равно 100, диапазон `1..200`. Пустая порция за концом
сохраняет итог.

`GET /repos/{repo}/commits` возвращает `{"items":[...],"total":N}` для
истории, достижимой из одного коммита, на который указывает `branch`.
Подсчёт и выборка используют одну разрешённую ревизию. По умолчанию
`branch=HEAD`, `limit=50` (диапазон `1..200`) и `offset=0`.

### Дополнительные CI-результаты

| Метод | Путь | Назначение |
|---|---|---|
| GET | `/pipelines/{pipeline_id}/badge.svg` | Public read-only SVG status badge |
| GET | `/pipelines/{pipeline_id}/variables` | Сохранённые variables запуска |
| GET/POST | `/jobs/{job_id}/test-report` | JUnit suite summaries / загрузка XML JSON-строкой |

`GET /jobs/{job_id}/test-report` поддерживает `limit`, `offset` и поиск `q` по имени набора. Ответ содержит `items`, точное число наборов `total` и `summary` со счётчиками тестов по всей выборке. Запись JUnit заменяет наборы одного задания в одной транзакции.

`POST /projects/{project_id}/pipelines` дополнительно принимает `{ "variables": { "deploy_env": "staging" } }`. Runner преобразует только в `CICD_VAR_DEPLOY_ENV`; исходные ключи не становятся произвольными process env. JUnit endpoint принимает JSON string с XML и сохраняет только имя suite, счётчики и длительность.


### Jobs

| Метод | Путь | Назначение |
|---|---|---|
| POST | `/jobs/{job_id}/status` | Смена статуса задачи |
| POST | `/jobs/{job_id}/start` | Старт manual job |
| GET | `/jobs/{job_id}/attempts` | История execution attempts задачи |
| GET | `/jobs/{job_id}/attempts/{attempt_id}/logs/page` | Ограниченная страница логов конкретной attempt |
| GET | `/jobs/{job_id}/logs/page` | Ограниченная страница логов текущей или последней attempt |
| GET | `/jobs/{job_id}/logs/stream` | SSE stream логов текущей/последней attempt |
| POST | `/jobs/{job_id}/logs` | Добавление строки лога в текущую/последнюю attempt |

#### POST /api/v1/jobs/{job_id}/status

Переводит задачу в новый статус. Валидирует переход через `JobStatus::transition_to()`. После обновления статуса задачи каскадно пересчитываются статусы stage и pipeline (см. `refresh_statuses`).

**Path params:**

| Параметр | Тип | Описание |
|---|---|---|
| `job_id` | UUID | ID задачи |

**Request body:**
```json
{
  "status": "running"
}
```

| Поле | Тип | Required | Описание |
|---|---|---|---|
| `status` | JobStatus | yes | Новый статус: `queued` / `running` / `success` / `failed` / `canceled` |

**Response 200** — обновлённый `Job`:
```json
{
  "id": "job-uuid-1",
  "stage_id": "stage-uuid-1",
  "name": "checkout",
  "image": "alpine/git:latest",
  "command": "git fetch --all",
  "position": 0,
  "status": "running",
  "started_at": "2026-08-26T10:06:00Z",
  "finished_at": null
}
```

**Side effects:**
- При `status = "running"`: `started_at = now()` (если ещё не проставлено для stage/pipeline).
- При терминальном статусе (`success` / `failed` / `canceled`): `finished_at = now()`.
- Одновременно обновляется open `execution_attempts` запись job; terminal attempt не переиспользуется.
- Если у job есть active embedded `job_leases`, terminal transition закрывает lease с тем же `terminal_status`.
- Каскадная агрегация: `refresh_statuses()` обновляет `stages.status` и `pipelines.status` + timestamps.

**Errors:**
- `400` — невалидный статус (unknown value) или невалидный transition:
  - `{"error": "terminal status cannot change"}` — попытка изменить терминальный статус.
  - `{"error": "invalid status transition from Queued to Success"}` — переход невозможен.
- `404` — задача не найдена.
- `503` — БД недоступна.
- `500` — ошибка БД.

**curl:**
```bash
# Start job
curl -sS -X POST http://127.0.0.1:22801/api/v1/jobs/$JOB_ID/status \
  -H 'content-type: application/json' \
  -d '{"status":"running"}'

# Pass job
curl -sS -X POST http://127.0.0.1:22801/api/v1/jobs/$JOB_ID/status \
  -H 'content-type: application/json' \
  -d '{"status":"success"}'

# Fail job
curl -sS -X POST http://127.0.0.1:22801/api/v1/jobs/$JOB_ID/status \
  -H 'content-type: application/json' \
  -d '{"status":"failed"}'
```

#### GET /api/v1/jobs/{job_id}/attempts

Возвращает попытки задания от последней к первой. Параметры `limit` и `offset` задают порцию, `q` ищет по номеру попытки. Ответ содержит `items`, точный итог поиска `total`, последнюю попытку `latest` и последнюю доступную диагностику `latest_diagnostic`. Последние два поля относятся ко всему заданию. Каждая попытка сохраняет свои даты и результат.

```bash
curl -sS 'http://127.0.0.1:22801/api/v1/jobs/'"$JOB_ID"'/attempts?limit=20&offset=0'
```

#### GET /api/v1/jobs/{job_id}/attempts/{attempt_id}/logs/page

Страница журнала указанной попытки. Строки и точное количество записей в окне читаются из одного снимка базы. Для попытки другого задания ответ содержит HTTP 404.

**Query params:**

| Параметр | Тип | Default | Описание |
|---|---|---:|---|
| `after` | integer | `0` | Вернуть строки с `sequence > after` |
| `before` | integer | — | Вернуть последние строки с `sequence < before` в порядке возрастания. Используется отдельно от `after`. |
| `limit` | integer | `200` | Размер страницы, `1..200` |
| `q` | string | — | Case-insensitive substring search по `message`, максимум 128 символов |

**Response 200:**
```json
{
  "items": [
    {
      "id": 2,
      "job_id": "job-uuid-1",
      "attempt_id": "attempt-uuid-1",
      "sequence": 2,
      "message": "Fetching remotes",
      "created_at": "2026-08-26T10:06:02Z"
    }
  ],
  "next_after": null,
  "total": 1,
  "has_more_before": false
}
```

При чтении вперёд следующий запрос передаёт `next_after` в `after`. При чтении назад `has_more_before` сообщает о более ранних строках, а следующий запрос передаёт номер первой строки в `before`. Невалидные параметры возвращают `400`.

**curl:**
```bash
curl -sS 'http://127.0.0.1:22801/api/v1/jobs/'"$JOB_ID"'/attempts/'"$ATTEMPT_ID"'/logs/page?limit=200&after=0&q=error'
```

#### GET /api/v1/jobs/{job_id}/logs/page

Shortcut для ограниченной страницы логов текущей open attempt или последней attempt. Query/response совпадают с `/attempts/{attempt_id}/logs/page`.

**curl:**
```bash
curl -sS 'http://127.0.0.1:22801/api/v1/jobs/'"$JOB_ID"'/logs/page?limit=200&after=0'
```

#### GET /api/v1/jobs/{job_id}/logs/stream

Возвращает `text/event-stream` для текущей/последней attempt: сначала существующие строки с `sequence > after`, затем новые строки при polling backend. Query param `after` опционален; default `-1`. При terminal status job отправляется event `done`.

**curl:**
```bash
curl -N 'http://127.0.0.1:22801/api/v1/jobs/'"$JOB_ID"'/logs/stream?after=0'
```

#### POST /api/v1/jobs/{job_id}/logs

Добавляет строку лога в текущую open attempt, а если её нет — в последнюю attempt. `sequence` вычисляется сервером внутри attempt под advisory lock, поэтому конкурирующие append-запросы получают монотонные номера.

**Path params:**

| Параметр | Тип | Описание |
|---|---|---|
| `job_id` | UUID | ID задачи |

**Request body:**
```json
{
  "message": "Build completed successfully"
}
```

| Поле | Тип | Required | Описание |
|---|---|---|---|
| `message` | string | yes | Текст лога (non-empty, trim) |

**Response 200:**
```json
{
  "id": 3,
  "job_id": "job-uuid-1",
  "attempt_id": "attempt-uuid-2",
  "sequence": 3,
  "message": "Build completed successfully",
  "created_at": "2026-08-26T10:06:03Z"
}
```

**Errors:**
- `400` — `message` пустое.
- `503` — БД недоступна.
- `500` — ошибка БД.

**curl:**
```bash
curl -sS -X POST http://127.0.0.1:22801/api/v1/jobs/$JOB_ID/logs \
  -H 'content-type: application/json' \
  -d '{"message":"Build step completed"}'
```

#### POST /api/v1/jobs/{job_id}/start

Стартует manual job (`manual = true`) и возвращает:

```json
{"started": true}
```

Снятие manual-признака и постановка в существующую очередь выполняются одной
транзакцией под блокировкой pipeline. Ошибка публикации откатывает оба изменения;
успешный legacy-запуск сохраняет исходный ID попытки. Два конкурентных запроса
не создают повторную постановку. Ответ подтверждает допуск к dispatch, а не
фактический старт процесса. Принятая отмена выкладки запрещает новый запуск.

**Errors:** `404` — job не найден; `409` — job не manual, уже стартовал,
родительский pipeline завершён либо отсутствует ожидающая попытка.

---

## DTO Reference

### Project

| Поле | Тип | Описание |
|---|---|---|
| `id` | UUID | PK |
| `name` | string | Уникальное имя |
| `repository_url` | string | URL репозитория |
| `default_branch` | string | Ветка по умолчанию |
| `created_at` | datetime | Время создания (ISO 8601 UTC) |

### Pipeline

| Поле | Тип | Описание |
|---|---|---|
| `id` | UUID | PK |
| `project_id` | UUID | FK → projects |
| `git_ref` | string | Git-реф |
| `status` | string | `queued` / `running` / `success` / `failed` / `canceled` |
| `created_at` | datetime | Время создания |
| `started_at` | datetime\|null | Время начала |
| `finished_at` | datetime\|null | Время завершения |

### Stage

| Поле | Тип | Описание |
|---|---|---|
| `id` | UUID | PK |
| `pipeline_id` | UUID | FK → pipelines |
| `name` | string | Название стадии |
| `position` | integer | Порядок |
| `status` | string | Агрегированный статус |

### Job

| Поле | Тип | Описание |
|---|---|---|
| `id` | UUID | PK |
| `stage_id` | UUID | FK → stages |
| `name` | string | Название задачи |
| `image` | string | Docker-образ |
| `command` | string | Команда |
| `position` | integer | Порядок |
| `status` | string | Статус |
| `started_at` | datetime\|null | Время начала |
| `finished_at` | datetime\|null | Время завершения |

### PipelineDetail

| Поле | Тип | Описание |
|---|---|---|
| `pipeline` | Pipeline | Метаданные пайплайна |
| `stages` | StageDetail[] | Массив стадий с задачами |

### StageDetail

Поля `Stage` (flatten) + `jobs: Job[]`.

### JobLog

| Поле | Тип | Описание |
|---|---|---|
| `id` | integer | BIGSERIAL PK |
| `job_id` | UUID | FK → jobs |
| `attempt_id` | UUID | FK → execution_attempts |
| `sequence` | integer | Порядковый номер внутри attempt |
| `message` | string | Текст лога |
| `created_at` | datetime | Время записи |

### JobLogPage

| Поле | Тип | Описание |
|---|---|---|
| `items` | JobLog[] | Строки страницы в порядке `sequence ASC` |
| `next_after` | integer\|null | Значение для следующего query `after`; `null`, если следующей страницы нет |

### JobAttempt

| Поле | Тип | Описание |
|---|---|---|
| `id` | UUID | PK |
| `job_id` | UUID | FK → jobs |
| `attempt_no` | integer | Номер попытки внутри job |
| `status` | JobStatus | Текущий или terminal status attempt |
| `trigger` | string | `initial`, `job_retry`, `pipeline_retry`, `runner`, `manual_status`, `compat` |
| `exit_code` | integer/null | Код процесса embedded runner, если известен |
| `error_tail` | string/null | Краткая terminal diagnostics |
| `created_at` / `started_at` / `finished_at` | datetime/null | Timestamps attempt |

---

## CLI

`cicd-cli` — отдельный бинарник, работает через публичный API. Глобальные настройки: `CICD_API_URL`/`--api-url`, `CICD_API_TOKEN`/`--token`, `CICD_TIMEOUT_SECONDS`/`--timeout-seconds`, `CICD_OUTPUT`/`--output json|table`.

```bash
# Project
cicd-cli project list
cicd-cli project list --limit 50 --offset 0
cicd-cli project create --name "my-service" --repository-url "git@..." --branch main

# Pipeline
cicd-cli pipeline list --project <uuid> --limit 50 --offset 0
cicd-cli pipeline run --project <uuid> --git-ref main
cicd-cli pipeline show --id <uuid>

# Job
cicd-cli job start --id <uuid>     # POST status=running
cicd-cli job pass --id <uuid>      # POST status=success
cicd-cli job fail --id <uuid>      # POST status=failed
cicd-cli job logs --id <uuid>      # GET logs
cicd-cli job attempts --id <uuid>  # GET attempts
cicd-cli job logs --id <uuid> --attempt <attempt-uuid>
cicd-cli job log --id <uuid> --message "..."  # POST log

# Platform resources
cicd-cli runner list
cicd-cli secret list --project <uuid>
cicd-cli artifact list --job <uuid>
cicd-cli environment list --project <uuid>
cicd-cli environment create --project <uuid> --name production --protected --required-approvals 1
cicd-cli deployment list --environment <uuid>
cicd-cli deployment approvals --id <deployment-uuid>
cicd-cli deployment approve --id <deployment-uuid>
cicd-cli deployment rollback --id <deployment-uuid>
cicd-cli schedule list --project <uuid>
cicd-cli webhook list --project <uuid>
cicd-cli notification events --project <uuid> --limit 50
cicd-cli outbox list --project <uuid> --limit 50
cicd-cli report summary --project <uuid>
cicd-cli audit list
cicd-cli user list
cicd-cli member list --project <uuid>
cicd-cli token list
```

Полный набор CLI-команд и MVP-ограничения описаны в [CLI](CLI.md).

---

## End-to-end workflow

```bash
# 1. Create project
PROJECT=$(curl -sS -X POST http://127.0.0.1:22801/api/v1/projects \
  -H 'content-type: application/json' \
  -d '{"name":"my-service","repository_url":"git@github.com:org/my-service.git"}')
PROJECT_ID=$(printf '%s' "$PROJECT" | jq -r .id)

# 2. Trigger pipeline
PIPELINE=$(curl -sS -X POST "http://127.0.0.1:22801/api/v1/projects/$PROJECT_ID/pipelines" \
  -H 'content-type: application/json' -d '{"git_ref":"main"}')

# 3. Get first job ID
JOB_ID=$(printf '%s' "$PIPELINE" | jq -r '.stages[0].jobs[0].id')

# 4. Start job
curl -sS -X POST "http://127.0.0.1:22801/api/v1/jobs/$JOB_ID/status" \
  -H 'content-type: application/json' -d '{"status":"running"}'

# 5. Append log
curl -sS -X POST "http://127.0.0.1:22801/api/v1/jobs/$JOB_ID/logs" \
  -H 'content-type: application/json' -d '{"message":"Starting checkout..."}'

# 6. Complete job
curl -sS -X POST "http://127.0.0.1:22801/api/v1/jobs/$JOB_ID/status" \
  -H 'content-type: application/json' -d '{"status":"success"}'

# 7. View pipeline status (aggregated)
curl -sS "http://127.0.0.1:22801/api/v1/pipelines/$(printf '%s' "$PIPELINE" | jq -r .pipeline.id)"
```

---

## Platform endpoints (MVP)

> **Security note:** auth/RBAC enforcement включается только при непустом `CICD_AUTH_SECRET`. Без него все endpoints ниже работают в trusted-network режиме; с ним применяются JWT/PAT, scoped PAT, session-bound access invalidation, refresh cookie + CSRF для browser flow, session-family reuse revocation, route roles и project memberships для project-owned ресурсов. Tenant isolation, service-account tokens и scoped Git credentials ещё target.

### Страницы ресурсов

GET списков раннеров, секретов, артефактов, окружений, деплоев окружения
и расписаний возвращает объект `{items, total}`. Параметры `limit` и `offset`
задают порцию, `q` задаёт поиск. `total` содержит число записей в области
текущего маршрута с учётом всех фильтров. Итог сохраняется для смещения за
границей выдачи. Порция и итог читаются из одного снимка PostgreSQL.

| Список | Дополнительные фильтры |
| --- | --- |
| Раннеры | `status` |
| Секреты | `exact_key` |
| Артефакты | `status` |
| Окружения | `status`, `id`, `exclude_workspace_targets` |
| Деплои окружения | `confirmed` |
| Расписания | Поиск по выражению cron и Git ref через `q` |

### Runners

| Метод | Путь | Назначение |
|---|---|---|
| GET | `/runners` | Список зарегистрированных runner-ов |
| POST | `/runners` | Ручная инвентарная запись (`name`, `tags[]`); начальный статус offline, heartbeat отсутствует |
| DELETE | `/runners/{runner_id}` | Удалить runner |
| GET, PUT, DELETE | `/runners/{runner_id}/dispatch-grant` | Прочитать, назначить или отозвать один проектный допуск раннера. GET и DELETE требуют `project_id` в query; PUT принимает его в теле. Требуется администратор Forge. |

### Project Secrets

| Метод | Путь | Назначение |
|---|---|---|
| GET | `/projects/{project_id}/secrets` | Метаданные секретов (без значений) |
| POST | `/projects/{project_id}/secrets` | Создать/обновить секрет (key, value) |
| DELETE | `/secrets/{secret_id}` | Удалить секрет |

> Секреты шифруются at-rest (AES-256-GCM, `CICD_SECRETS_KEY`). Значения **никогда** не возвращаются через API — только метаданные (id, key, timestamps).

### Project Memberships

| Метод | Путь | Назначение |
|---|---|---|
| GET | `/projects/{project_id}/memberships` | Список участников проекта: user, enabled, role |
| POST | `/projects/{project_id}/memberships` | Создать или обновить роль участника (`maintainer`, `developer`, `viewer`) |
| DELETE | `/projects/{project_id}/memberships/{user_id}` | Удалить участника |

Понижение роли или удаление последнего `maintainer` возвращает `409` с кодом
`conflict`. Обе команды проверяют состав под одной блокировкой проекта.

> При включённом `CICD_AUTH_SECRET` `admin` видит все проекты; остальные пользователи видят только проекты из `project_memberships`. Эффективный доступ ограничен и глобальной ролью, и project role. Mutation секретов и membership требуют maintainer+.

### Artifacts

| Метод | Путь | Назначение |
|---|---|---|
| GET | `/jobs/{job_id}/artifacts` | Метаданные артефактов задачи |
| POST | `/jobs/{job_id}/artifacts` | Загрузить артефакт (raw body, `X-Artifact-Name`) |
| GET | `/artifacts/{artifact_id}/download` | Скачать артефакт |

> Артефакты хранятся в локальной ФС (`CICD_ARTIFACTS_DIR`, default `/var/lib/forge/artifacts`). Лимит — 50 MiB на файл. Метаданные новых uploads содержат `sha256`, `expires_at` и `purged_at`; TTL задаётся `CICD_ARTIFACT_RETENTION_DAYS` (default 30, диапазон `1..3650`). Download перед чтением canonicalize-ит `storage_path` и возвращает `404`, если файл не находится внутри artifact root, истёк или уже очищен retention worker-ом, либо `409`, если bytes не совпадают с сохранённым checksum.

### Environments & Deployments

| Метод | Путь | Назначение |
|---|---|---|
| GET | `/projects/{project_id}/environments` | Список окружений проекта |
| POST | `/projects/{project_id}/environments` | Создать окружение (name, url, optional `protected`, `required_approvals`) |
| PATCH | `/environments/{environment_id}` | Обновить окружение |
| DELETE | `/environments/{environment_id}` | Удалить окружение |
| GET | `/environments/{environment_id}/deployments` | Список деплоев |
| POST | `/environments/{environment_id}/deployments` | Создать деплой (git_ref, status) |
| GET | `/deployments/{deployment_id}/approvals` | Append-only решения по protected deployment |
| POST | `/deployments/{deployment_id}/approvals` | Записать approval decision (`approved`/`rejected`, optional actor/comment) |
| POST | `/deployments/{deployment_id}/rollback` | Создать отдельную rollback delivery запись |

Сервисная учётка центрального Auth с `ci-cd:read` и действующим членством в проекте читает список его окружений через `GET /projects/{project_id}/environments`. Forge проверяет принадлежность к проекту по тому же правилу, что и при чтении workspace.

`Environment` содержит `protected` и `required_approvals`. Для protected environment deployment нельзя сразу создать как terminal `success`/`failed` или связать с уже запущенным pipeline: запись стартует как `pending`, а `POST /deployments/{deployment_id}/approvals` сохраняет immutable decision. При включённой auth-схеме actor берётся из JWT/PAT subject; body `actor` используется только в trusted-network режиме. Когда набрано `required_approvals`, backend запускает pipeline через тот же idempotent trigger helper и связывает его с deployment. Rollback не переписывает исходный deployment: создаётся новая запись с `rollback_of_id`; для обычного окружения pipeline стартует сразу, для protected окружения rollback также ждёт approval.

Общий runner reconcile обновляет только незавершённые автоматические деплои,
для которых сохранены owner trigger receipt, `deployment_id` и связь с pipeline
той же CI-конфигурации. Обработка ограничена 100 изменениями за проход и работает
после restart, включая гонку завершения pipeline до сохранения связи. Ручные
записи, чужие конфигурации и terminal history не изменяются при последующих retry.

### Schedules

| Метод | Путь | Назначение |
|---|---|---|
| GET | `/projects/{project_id}/schedules` | Список расписаний |
| POST | `/projects/{project_id}/schedules` | Создать (cron, git_ref, enabled); ответ содержит `next_fire_at` |
| PATCH | `/schedules/{schedule_id}` | Обновить и пересчитать `next_fire_at` |
| DELETE | `/schedules/{schedule_id}` | Удалить |

> Cron — строгая 5-польная UTC-строка (`*/5 * * * *`) с поддержкой `*`, списков, диапазонов, шагов, month/weekday names и стандартной OR-семантики для day-of-month/day-of-week. Scheduler хранит `next_fire_at`, материализует уникальный `schedule_fires` slot и запускает pipeline через idempotency key. Если legacy schedule получает `last_fire_error`, он ждёт явного `PATCH`, который пересчитает `next_fire_at`. IANA timezone, DST/misfire policy и multi-replica lease остаются target.

### Webhooks

| Метод | Путь | Назначение |
|---|---|---|
| GET | `/projects/{project_id}/webhooks?limit=&offset=` | Подписки проекта с общим количеством, ответ `{items, total}` |
| POST | `/projects/{project_id}/webhooks` | Создать (url, events[], enabled) |
| DELETE | `/webhooks/{webhook_id}` | Удалить |

> Outgoing webhook delivery реализована для terminal pipeline events через `domain_events`/`outbox_messages`, basic retry/backoff и optional HMAC secret. Bounded delivery history и requeue failed-доставки описаны ниже; production lease/reconciliation и full dead-letter policy остаются target.

### Outbox deliveries

| Метод | Путь | Назначение |
|---|---|---|
| GET | `/projects/{project_id}/outbox-deliveries?limit=&offset=&status=&channel=` | Страница доставок проекта с общим количеством |
| GET | `/outbox-deliveries/{delivery_id}` | Delivery detail + попытки |
| POST | `/outbox-deliveries/{delivery_id}/requeue` | Явно поставить failed delivery в повтор новой generation |

Список принимает `limit` от 1 до 200 (по умолчанию 50) и `offset` от 0 (по умолчанию 0). Сортировка по `created_at DESC, id DESC`. Допустимые фильтры перечислены в `status=pending|retry_scheduled|delivered|failed` и `channel=webhook|notification|sse`. Поле `total` содержит число доставок с этими фильтрами.

**Paged response 200:**
```json
{
  "items": [
    {
      "id": "delivery-uuid",
      "project_id": "project-uuid",
      "event_id": "event-uuid",
      "replay_of_id": null,
      "generation": 0,
      "subscription_id": "webhook:...",
      "channel": "webhook",
      "destination": "https://example.invalid/hook",
      "event_type": "pipeline.failed",
      "aggregate_type": "pipeline",
      "aggregate_id": "pipeline-uuid",
      "status": "failed",
      "attempts": 8,
      "next_attempt_at": "2026-08-31T12:00:00Z",
      "delivered_at": null,
      "failed_at": "2026-08-31T12:00:00Z",
      "last_error": "http status 500",
      "created_at": "2026-08-31T11:58:00Z"
    }
  ],
  "total": 43
}
```

`GET /outbox-deliveries/{delivery_id}` возвращает тот же delivery object и attempts в порядке `attempt_number DESC`. Attempts сохраняют номер, timestamps, outcome, optional HTTP status, safe error message и duration. Secret, request headers и response body не возвращаются.

`POST /outbox-deliveries/{delivery_id}/requeue` доступен только для failed delivery (`delivered_at IS NULL`, `failed_at IS NOT NULL`) и требует maintainer-level policy при включённом auth. Backend создаёт новую строку `outbox_messages` с новым `id`, тем же `event_id`/subscription snapshot, `generation + 1`, `replay_of_id = исходный delivery_id` и `next_attempt_at = now()`. Нефейловая delivery возвращает `400`, отсутствующая — `404`.

**Response 200:**
```json
{
  "id": "new-delivery-uuid",
  "replay_of_id": "failed-delivery-uuid"
}
```

### Notifications

### Rules, preferences, templates (stage 4)

- `GET/PUT /api/v1/projects/{project_id}/notification-rules` — правила фильтрации fan-out: `{event_types[], statuses[], channels[], enabled}` (пустой массив = «все»); хотя бы одно правило должно пропустить событие, иначе доставка канала пропускается. Без правил — прежнее поведение (всё фанáутится).
- `GET/PUT /api/v1/projects/{project_id}/notification-preferences` — per-user предпочтения: `muted_channels[]`, `verbosity` (`all` | `failures_only`); upsert по (user, project).
- `GET/PUT /api/v1/projects/{project_id}/notification-templates` — каталог шаблонов `{channel, subject_template, body_template, enabled}`; переменные `{{event}} {{pipeline_id}} {{project_id}} {{status}}`, неизвестные плейсхолдеры вырезаются; используется последний обновлённый enabled-шаблон канала (email — subject+body, in_app/sse — body как message), рендеринг чистый → воспроизводим по delivery history.
- Миграция `0032_notification_rules_templates.sql`
- Миграция `0033_aggregation_quiet_hours.sql`.

### Aggregation, quiet hours, destination alerts (stage 4 items 3+5)

- `aggregation_window_secs` (0–3600) в notification-config: повторы того же статуса в окне схлопываются в одно pending-сообщение со счётчиком `payload.agg_count` вместо N доставок.
- Quiet hours per-config: `quiet_start_min`/`quiet_end_min` (минуты от полуночи `0..1439`, оба `-1` = выкл, окно может переходить через полночь), `quiet_action`: `hold` (по умолчанию — доставка откладывается) или `drop` (сообщение отбрасывается при доставке); `quiet_bypass_statuses` (default `['failed']`) — статусы, которые всегда доставляются.
- Destination alerts: `GET /api/v1/projects/{project_id}/destination-alerts` — открытые/acknowledged алерты по каналам; `POST /api/v1/destination-alerts/{alert_id}/acknowledge` (Developer+). Алерт открывается автоматически при dead-letter (исчерпаны MAX_ATTEMPTS=8), автозакрывается (`resolved`) при следующей успешной доставке того же destination — «muted success не скрывает failed deployment». (таблицы `notification_rules`, `notification_preferences`, `notification_templates`).

| Метод | Путь | Назначение |
|---|---|---|
| GET | `/projects/{project_id}/notifications` | Список каналов уведомлений |
| PUT | `/projects/{project_id}/notifications` | Предварительно проверить весь массив и атомарно заменить каналы: невалидный элемент даёт 400, при любой ошибке прежняя конфигурация сохраняется |
| GET | `/projects/{project_id}/notification-events?limit=&offset=` | Локальные события уведомлений проекта, ответ `{items, total}` |
| GET | `/projects/{project_id}/notifications/stream` | SSE-сигнал об изменении доставки проекта. Состояние читается через API проекта. |

`in_app` и `sse` каналы — локальные: terminal pipeline events создают durable записи в `outbox_messages`, worker помечает их delivered локально, а Dashboard читает историю через `notification-events`. `limit` принимает `1..200`, default `50`.

`email` канал — SMTP-доставка (lettre, STARTTLS/credentials через `CICD_SMTP_*`; при `CICD_SMTP_ENABLED=false` письма не отправляются, но сообщение помечается delivered — dev/staging режим).

`slack_webhook` и `generic_webhook` каналы (AUTOMATION_ARCHITECTURE §9, этап 4) — внешняя доставка: terminal pipeline events фанаутятся в те же `outbox_messages` (channel `webhook`), доставляются общим delivery subsystem (retry/backoff/dead-letter ledger, `X-Forge-Signature` не подписывается — Slack/generic endpoints не имеют секрета). `slack_webhook` получает Slack incoming-webhook контракт (`{"text": ...}`), `generic_webhook` — сырой envelope события (`event/project_id/pipeline_id/status`). Target обязан быть `https://`-URL; неизвестные каналы отклоняются 400 (fail-closed). Telegram adapter, rules/preferences/templates и quiet hours остаются target.

### Reports

| Метод | Путь | Назначение |
|---|---|---|
| GET | `/projects/{project_id}/reports/summary` | Агрегаты: total/successful/failed, success_rate, avg_duration |
| POST | `/projects/{project_id}/reports/architecture/scans` | Поставить ручное сканирование в очередь |
| GET | `/projects/{project_id}/reports/architecture` | Получить дату, входы и декларации C4 последнего успешного снимка или снимка по `scan_id` |
| GET | `/projects/{project_id}/reports/architecture/configurations` | Получить идентификаторы и названия конфигураций выбранного `repository_id` |
| GET | `/projects/{project_id}/reports/architecture/scans/{scan_id}` | Прочитать ход ручного сканирования |
| GET | `/projects/{project_id}/reports/architecture/scans/{scan_id}/repositories/{repository_id}` | Прочитать отчёт одного входного репозитория в сохранённом снимке |

Список конфигураций поддерживает `limit`, `offset` и поиск по названию через
`q`. Forge проверяет доступ к проекту отчёта и выбранному репозиторию.

Тело ручного запроса содержит `sources` c парами `project_id` конфигурации
репозитория и полным `commit`. Заголовок `Idempotency-Key` содержит UUID.
Ответ 202 возвращает `id` и признак `replayed`. Forge проверяет доступ к
проекту и всем входам, затем в одной транзакции сохраняет запрос и ставит
штатное задание для каждого входа. Приложение использует заданный оператором
`CICD_ARCHITECTURE_SCANNER_IMAGE` по digest. В Docker задание исполняет
встроенный runner с отключённой сетью контейнера. В Kubernetes оператор
разворачивает отдельный процесс `CICD_ROLES=architecture-runner` при
`CICD_EMBEDDED_RUNNER_ENABLED=false`. Процесс берёт по одному заданию сканирования
при действующем допуске из `CICD_KUBERNETES_ADMISSION_CONFIG_MAP`. Пока допуск
закрыт, новые задания ждут в очереди. Сканирование запускается в Pod с
выделенной учётной записью и запретом входящего и исходящего
трафика. Политика допуска ограничивает Pod образом сканера и рабочим каталогом
попытки. Процессу нужны доступ на чтение к bare-хранилищу Git, хранилище
артефактов Forge и отдельное хранилище рабочих каталогов. Pod получает только
рабочий каталог своего задания с Git-объектами выбранного коммита.
Опубликованный снимок формирует штатный цикл обслуживания Forge.
Перед исполнением Forge повторно проверяет права инициатора на проект
и все репозитории запроса. Для запуска их области должны быть активны.

Обзор возвращает квитанцию, входы и `c4_inputs` с декларациями выбранного
снимка. У каждого входного репозитория есть одна запись C4. Значение
`declaration: null` означает, что снимок был сформирован до появления этой
части отчёта. Если анализ выполнялся и файл декларации отсутствовал, сканер
передаёт состояние `missing`. Пустой текущий снимок возвращается как JSON
`null`. При выборе репозитория Forge возвращает его полный отчёт. Оба запроса
проверяют актуальный доступ ко всем входным репозиториям снимка.
Ссылка на конкретное сканирование показывает его статус и загружает его снимок
после публикации. Последний успешный снимок доступен по отдельной ссылке.
Интерфейс использует карточку репозитория из контекста CI-конфигурации, когда
этот же репозиторий входит в снимок. Для остальных входов карточки читаются
из каталога. Отчёт выбранного репозитория всегда запрашивается отдельно.
Артефакты сканера читаются через снимок. Новый запрос создаётся только
через POST.
Статусы запроса: `queued`, `running`, `publishing`, `published`, `failed`.

### Audit Log

| Метод | Путь | Назначение |
|---|---|---|
| GET | `/audit-log` | Legacy-массив последних 200 событий аудита |
| GET | `/audit-log/page` | Полный журнал с серверной пагинацией, поиском и action-фильтром |

`GET /audit-log/page` сортирует события стабильно по `created_at DESC, id DESC`.
Без курсора строки страницы, итог по фильтру и список действий читаются одним SQL-запросом.
`action` сравнивается точно, а `q` выполняет case-insensitive literal substring
search по raw-полям `action`, `resource_type`, `actor` и `resource_id`. Символы
`%`, `_` и `\` в `q` не являются SQL wildcard. Endpoint требует maintainer role
в текущей route-policy, как и legacy endpoint.

| Параметр | Тип | Default | Ограничение |
|---|---|---:|---|
| `limit` | integer | `20` | `1..200` |
| `offset` | integer | `0` | `0..2147483647` |
| `cursor` | string | — | непрозрачный `next_cursor` из предыдущего ответа, без `offset` |
| `action` | string | — | точное значение, не более 128 символов |
| `q` | string | — | literal substring, не более 128 символов |

**Response 200:**
```json
{
  "items": [
    {
      "id": 2401,
      "action": "auth.login_failed",
      "resource_type": "user",
      "resource_id": "550e8400-e29b-41d4-a716-446655440000",
      "actor": "alice@example.com",
      "created_at": "2026-09-22T18:00:00Z"
    }
  ],
  "total": 2417,
  "limit": 20,
  "offset": 20,
  "actions": ["auth.login_failed", "auth.login_success"],
  "next_cursor": "1790099999999999:1790100000000000:2401:AAAAAAAAAAAAAAAMAAAAAAAAAA0"
}
```

`next_cursor` продолжает чтение после последней строки по паре `(created_at, id)`
и учитывает видимость транзакций вставки на момент первого запроса. Записи,
чьи транзакции завершились позднее, появляются после обновления журнала. Для продолжения
передавайте прежние фильтры. `next_cursor: null` означает конец выдачи. Начните
чтение без курсора, чтобы увидеть новые события. В ответе на запрос с курсором
`offset` равен нулю, поля `total` и `actions` отсутствуют. После перезапуска
PostgreSQL курсор прежнего запуска возвращает `400`. Интерфейс использует итог
и действия из первой порции. Нумерованные страницы возвращают оба поля.

`actions` содержит отсортированный набор действий в пределах выдачи до
применения фильтров. `400` возвращается для невалидных границ, смешения курсора
со смещением или слишком длинных `action`/`q`. Legacy `/audit-log` намеренно сохранён без
изменения response shape для CLI и внешних клиентов.

### Users & Roles

При настроенном `CICD_AUTH__CENTRAL_JWKS_URI` `/users` возвращает активный
центральный каталог, а `POST /users` и `PATCH /users/{user_id}` возвращают
`403`. Локальные профили создаются по immutable `sub`; все активные люди имеют
одинаковые пользовательские права, а исторические роли сохраняются только для
legacy-режима. Управление учётками выполняется в Admin Panel.

| Метод | Путь | Назначение |
|---|---|---|
| GET | `/users` | Список пользователей |
| POST | `/users` | Создать (username, role: admin/maintainer/developer/viewer, enabled, `password?`) |
| PATCH | `/users/{user_id}` | Обновить username/role/enabled и при необходимости заменить `password` |

> Users, `user_credentials` и sessions используются текущим auth middleware при `CICD_AUTH_SECRET`; глобальная роль задаёт верхнюю границу, project membership задаёт доступ к конкретному проекту.

**Create/update request:**
```json
{
  "username": "alice",
  "role": "developer",
  "enabled": true,
  "password": "change-me"
}
```

`password` опционален в trusted-network режиме, но нужен для интерактивного входа через `/login` при включённом `CICD_AUTH_SECRET`. API никогда не возвращает password hash или plaintext.

### API Tokens

В центральном режиме эти legacy endpoints возвращают `403`: личные токены
`pdlc_pat_...` выпускает Central Auth для scopes `ci-cd:read/write`, показывает
секрет один раз и проверяет срок/отзыв при каждом запросе. Service-account и
runner credentials не являются пользовательскими токенами и остаются рабочими.

| Метод | Путь | Назначение |
|---|---|---|
| GET | `/api-tokens` | Список активных токенов (hint only) |
| POST | `/api-tokens` | Создать scoped PAT (`name`, `project_id`, `scopes`, `expires_in_days`, `user_id?`) → возвращает `value` один раз |
| DELETE | `/api-tokens/{token_id}` | Отозвать токен (`revoked_at`) |

### Service Accounts

Machine principals для автоматизации (AUTHORIZATION target-step; tenant-модель — отдельный инкремент).

| Метод | Путь | Роль | Назначение |
|---|---|---|---|
| GET | `/admin/service-accounts` | admin | Список service accounts |
| POST | `/admin/service-accounts` | admin | Создать (`name` 1–64 уникальный, `description?`) → 201 |
| PATCH | `/admin/service-accounts/{account_id}` | admin | Изменить `description`/`enabled` |
| POST | `/admin/service-accounts/{account_id}/tokens` | admin | Выпустить `forge_sat_…` токен (`name`, `project_id?`, `scopes`, `expires_in_days?`) → 201, `token` показывается один раз |

Токены service account: формат `forge_sat_<random>` (≥256 бит), SHA-256 hash at rest, `principal_type='service_account'`, `user_id=NULL`. Аутентификация Bearer `forge_sat_…`; principal действует как developer-class субъект, ограниченный скопами токена (`api:read`/`api:write`/`git:read`/`git:write`) и `project_id`. Project-scoped токен видит только связанный проект и его ресурсы; токен без `project_id` не получает доступ к проектам. Admin-only маршруты недоступны. `enabled=false` аккаунта мгновенно блокирует его токены.

### Tenants

Первый шаг tenant-модели (AUTHORIZATION): `tenants` + `tenant_memberships`, `projects.tenant_id` (nullable, backfill-фаза). Глобальный `UNIQUE(name)` проектов сохраняется до завершения backfill.

| Метод | Путь | Роль | Назначение |
|---|---|---|---|
| GET | `/admin/tenants` | admin | Список tenants |
| POST | `/admin/tenants` | admin | Создать (`slug` 1–64 `[a-z0-9-]` уникальный, `display_name` 1–200) → 201 |
| GET | `/admin/tenants/{tenant_id}` | admin | Получить tenant |
| POST | `/admin/tenants/{tenant_id}/memberships` | admin | Добавить/обновить membership (`user_id`, `role`: `owner`/`member`) |
| DELETE | `/admin/tenants/{tenant_id}/memberships/{user_id}` | admin | Удалить membership |

`POST /api/v1/projects` принимает опциональный `tenant_id` (tenant должен быть `active`). Активное membership в tenant даёт read-видимость проектов tenant в `GET /api/v1/projects` (bounded шаг target-модели); `status='suspended'` скрывает проекты tenant из списков.

### Auth Principal

| Метод | Путь | Назначение |
|---|---|---|
| GET | `/auth/principal` | Интроспекция текущего Bearer-субъекта: `principal_type` (`user`/`service_account`), `sub`, scopes, для SAT — имя аккаунта |

**Create request (auth-mode):**
```json
{
  "name": "deploy-bot",
  "project_id": "550e8400-e29b-41d4-a716-446655440000",
  "scopes": ["api:read", "api:write", "git:read"],
  "expires_in_days": 30
}
```

`project_id` обязателен при непустом `CICD_AUTH_SECRET`; без auth-mode он может быть опущен только для legacy/trusted-network сценариев. Поддерживаемые scopes: `api:read`, `api:write`, `git:read`, `git:write`. Если scopes не переданы, создаётся project-scoped read/write PAT для API и Git. `expires_in_days` принимает `1..365`; в auth-mode default — 30 дней.

**Response 200:**
```json
{
  "id": "token-uuid",
  "name": "deploy-bot",
  "token_hint": "cicd_xxxx...yyyy",
  "user_id": "user-uuid",
  "project_id": "550e8400-e29b-41d4-a716-446655440000",
  "scopes": ["api:read", "api:write", "git:read"],
  "expires_at": "2026-09-30T10:00:00Z",
  "revoked_at": null,
  "created_at": "2026-08-31T10:00:00Z",
  "last_used_at": null,
  "value": "cicd_..."
}
```

Токены хранятся как SHA-256 хэш. Полное значение возвращается только при создании; списки показывают hint, project binding, scopes, expiry и last-used. Bearer PAT проверяется только при включённом `CICD_AUTH_SECRET`: `api:*` scopes ограничивают REST методы, `git:*` scopes ограничивают Smart HTTP, `project_id` ограничивает project-owned API и name-based repo API. Pepper/HMAC storage, revoke reason, service-account tokens и rotation policy остаются target.

## Дополнительные реализованные endpoint-ы

### Pipeline и job actions

| Метод | Путь | Body | Результат |
|---|---|---|---|
| POST | `/pipelines/{pipeline_id}/cancel` | — | Одной транзакцией закрывает очередь, помечает нетерминальные стадии, задания и попытки отменёнными и сохраняет запрос на остановку активных исполнений. Возвращает `{"canceled":"<uuid>"}` после записи и при повторе для отменённого пайплайна. При занятой строке после коротких повторов возвращает `409`. |
| POST | `/pipelines/{pipeline_id}/retry` | — | Сбрасывает failed/canceled pipeline в queued, создаёт новые attempts для affected jobs и возвращает `{"retried":"<uuid>"}` |
| POST | `/jobs/{job_id}/retry` | — | Сбрасывает terminal job в queued и создаёт новую `execution_attempt` без удаления старых логов |
| POST | `/jobs/{job_id}/start` | — | Стартует manual job и возвращает `{"started":true}` |

Retry job и pipeline возвращает `409`, пока внешний runner сохраняет активный lease
либо acknowledged lease без authenticated completion receipt. Истечение lease и
административный `canceled` не подтверждают остановку процесса. Retry не закрывает
такой lease принудительно; неизвестный исход требует owner reconciliation.
После подтверждения новая попытка и её queue entry публикуются одной транзакцией.
Конкурентные retry одного job/pipeline создают одну попытку; второй запрос получает
`409`. Human SSO/PAT и существующий runner completion protocol не меняются.

Embedded retry возвращает `409`, пока worker удерживает reservation этой job
во время подготовки, исполнения или очистки. После принятия отмены активный
lease удерживает право на исходную попытку даже после перезапуска. Runner
освобождает lease после подтверждения остановки, а reservation после очистки.
Reservation других jobs не запрещает retry. Блокировка удерживается до commit
новой попытки, в порядке reservation → pipeline → jobs.

После рестарта embedded retry дополнительно проверяет protected Compose journal
своих прежних attempts. До подтверждённого `cleaned` с `stopped=true` job и pipeline
retry возвращают `409` без новой attempt/queue. Умерший owner не является receipt.
Неполный/повреждённый journal, symlink или несовпадение owner scope также дают `409`.
Штатный recovery подтверждает остановку и очистку; сам retry Docker не вызывает.

История попыток хранится в `execution_attempts`. Логическая запись `jobs` служит текущей проекцией для pipeline и stage. Список попыток читается через `/jobs/{job_id}/attempts`, журнал попытки через `/jobs/{job_id}/attempts/{attempt_id}/logs/page`.

Ошибки: `404` — ресурс не найден; `400/409` — недопустимая операция/состояние; `503` — БД недоступна.

### Runner registry

| Метод | Путь | Body / результат |
|---|---|---|
| GET | `/runners` | Страница раннеров `{items,total}` |
| POST | `/runners` | `{name, tags?}` → инвентарная запись со `status=offline`, `last_seen_at=null` до первого heartbeat |
| DELETE | `/runners/{runner_id}` | Удаляет registry-запись |

Legacy registry остаётся operator inventory и совместимым CRUD-слоем. Ручное создание записи не запускает и не подключает процесс runner-а. Legacy heartbeat намеренно отключён: он не проверял identity runner-а. Выполнение внешней работы и heartbeat идут через отдельный credential-authenticated runner protocol ниже.

### Runner protocol MVP

Runner protocol обслуживается на `/api/v1/runner/*` и не использует user JWT/PAT. `POST /api/v1/runner/register` принимает `registrationToken`, который должен совпадать с `CICD_RUNNER_REGISTRATION_TOKEN`; пустая переменная отключает регистрацию. После register сервер возвращает bearer `credential` только один раз и хранит SHA-256 hash + hint. Остальные запросы требуют `Authorization: Bearer <runner-credential>`.

| Метод | Путь | Body / результат |
|---|---|---|
| POST | `/api/v1/runner/register` | `{protocolVersion,registrationToken,name,tags?,capabilities?}` → `{protocolVersion,runnerId,credential,credentialExpiresAt,heartbeatIntervalSeconds,pollWaitMaxSeconds}` |
| POST | `/api/v1/runner/heartbeat` | `{protocolVersion,status,draining,capacity,tags?,capabilities?,activeLeaseIds?}` → `204`; обновляет `last_seen_at`, capacity, capabilities и heartbeat snapshot; если `tags` переданы, заменяет stored tags, если нет — сохраняет текущие; optional `capabilities.executorKinds` валидируется как список executor names; stale online runner без unexpired active lease переводится maintenance loop-ом в `offline` после 120s |
| POST | `/api/v1/runner/work:poll` | `{protocolVersion,capacity,waitSeconds?,tags?,capabilityDigest?}` → `204` если совместимой работы нет или она временно недоступна из-за конкуренции claim, `200 LeaseOffer` при допуске, `403` если доступный кандидат отклонён проверкой текущих полномочий и других допущенных кандидатов нет; `waitSeconds` optional `0..30`, `0` сохраняет immediate poll, `>0` включает bounded long-poll |
| POST | `/api/v1/runner/leases/{lease_id}/ack` | `{protocolVersion,leaseToken,fencingToken}` → `{protocolVersion,leaseExpiresAt,renewAfter,cancelRequested}` |
| POST | `/api/v1/runner/leases/{lease_id}/renew` | `{protocolVersion,leaseToken,fencingToken}` → продлевает active lease и возвращает `{protocolVersion,leaseExpiresAt,renewAfter,cancelRequested}` |
| GET | `/api/v1/runner/leases/{lease_id}/control` | headers `X-Runner-Protocol-Version`, `X-Lease-Token`, `X-Fencing-Token` → `{protocolVersion,leaseExpiresAt,renewAfter,cancelRequested}` без продления lease |
| POST | `/api/v1/runner/leases/{lease_id}/secrets:resolve` | `{protocolVersion,leaseToken,fencingToken,secretNames}` → `{protocolVersion,expiresAt,items:[{name,injection,value}]}` только после ack и только для declared job secrets |
| POST | `/api/v1/runner/leases/{lease_id}/artifacts` | raw body + headers `X-Runner-Protocol-Version`, `X-Lease-Token`, `X-Fencing-Token`, `X-Attempt-Id`, `X-Artifact-Path`, `X-Artifact-Name` → `Artifact`; только после ack, только для owned active lease и только для declared artifact path |
| POST | `/api/v1/runner/leases/{lease_id}/artifact-sessions:begin` | runner Bearer credential + JSON `{protocolVersion, leaseToken, fencingToken, attemptId, artifactPath, artifactName, contentType?, declaredSize}` → resumable session `{sessionId, receivedBytes, highestChunk}`; idempotent per open `(attempt, artifactPath)` |
| POST | `/api/v1/runner/leases/{lease_id}/artifact-sessions/{session_id}/chunks` | runner Bearer credential + `X-Runner-Protocol-Version`, `X-Lease-Token`, `X-Fencing-Token`, `X-Attempt-Id`, `X-Chunk-Index`, `X-Chunk-Sha256` and raw body (≤8 MiB) → `{receivedBytes, highestChunk}`; strictly sequential high-water, replay or skip → 409, sha mismatch → 400 |
| POST | `/api/v1/runner/leases/{lease_id}/artifact-sessions/{session_id}/complete` | runner Bearer credential + JSON `{protocolVersion, leaseToken, fencingToken, attemptId, artifactSha256?}` → assembled `Artifact`; verifies declared byte count and optional whole-file sha256 |
| POST | `/api/v1/runner/leases/{lease_id}/artifact-sessions/{session_id}/abort` | runner Bearer credential + JSON `{protocolVersion, leaseToken, fencingToken, attemptId}`; validates the active acknowledged lease before marking the open session aborted |
| POST | `/api/v1/runner/leases/{lease_id}/logs` | `{protocolVersion,leaseToken,fencingToken,attemptId,lines:[{stream,message}]}` → append stdout/stderr/system строк в attempt-owned `job_logs` |
| POST | `/api/v1/runner/leases/{lease_id}/complete` | `{protocolVersion,leaseToken,fencingToken,attemptId,outcome,finishedAt,exitCode?,diagnostic?}` → terminal result job/attempt/lease |

`work:poll` атомарно выбирает compatible queued `job_queue` row через `SKIP LOCKED`, проверяя `job_queue.required_tags ⊆ runner.tags`; текущий executor offer равен `shell`, поэтому runner с явным `capabilities.executorKinds` должен включать `shell`, а отсутствие `executorKinds` остаётся legacy-compatible. Проектная квота проверяется в сериализуемой PostgreSQL-транзакции; конфликт `40001` повторяется до восьми раз с новым lease token, а затем возвращается `204` без выдачи работы сверх квоты, чтобы runner продолжил polling. Если immediate claim пустой и `waitSeconds > 0`, сервер ждёт wakeup после committed enqueue/разблокировки следующей стадии через process-local signal и PostgreSQL `LISTEN/NOTIFY` channel `runner_work_available`, затем повторяет claim до истечения бюджета. Затем сервер создаёт active `job_leases`, генерирует opaque `leaseToken`, хранит только hash, фиксирует `ackDeadline`, `leaseExpiresAt`, `runnerProtocolVersion=1`, переводит queue row/job/attempt в `leased`/`running` и возвращает `fencingToken = job_leases.generation`. Если lease не acknowledged до `ackDeadline`, reconciler закрывает её как expired delivery, очищает `lease_id`/`leased_at` и возвращает тот же queue row/job/attempt в `queued`, чтобы следующий poll получил новую generation. `ack`, `renew`, `control`, `secrets:resolve`, artifact upload, `logs` и `complete` одновременно проверяют runner identity, lease token hash, generation, active state и expiry; stale или fenced mutation возвращает `409`, expired lease — `410`. `control` не продлевает lease и отдаёт durable `cancelRequested`, который user cancel выставляет через `job_leases.cancel_requested_at` для external leases. `secrets:resolve` дополнительно требует acknowledged lease и возвращает только requested names из `jobs.required_secrets`; лишние имена получают `403`. Artifact upload также требует acknowledged lease, matching `attemptId`, body 1 byte..50 MiB, безопасный `X-Artifact-Name` и `X-Artifact-Path`, входящий в `jobs.artifact_paths`.

`LeaseOffer.attempt.workspace.checkoutUrl` для встроенного репозитория содержит путь `/git/…` относительно адреса API Forge. При чтении Git сборщик передаёт свою учётку и заголовки `X-Runner-Lease-Id`, `X-Lease-Token`, `X-Fencing-Token`. Forge сверяет уже подтверждённое задание, репозиторий и право запуска pipeline. Для внешнего репозитория поле содержит его URL, к которому эти заголовки не применяются. `LeaseOffer.attempt.artifacts` содержит только declared relative file paths. `forge-runner` выполняет register/heartbeat/poll/ack/scoped secrets resolve/renew/control/artifact upload/logs/complete, checkout по `checkoutUrl`, запуск команд в workspace, передачу declared secrets в env, active-lease heartbeat во время выполнения, polling cancel signal во время команды, отправку stdout/stderr в `job_logs` с best-effort masking, загрузку declared artifact files и terminal completion.

При отказе текущих полномочий кандидата транзакция claim откатывается, lease
не выдаётся, попытка остаётся в очереди. Сервер рассматривает остальные
допущенные попытки в пределах того же poll. Если они отсутствуют, ответ `403`
сохраняет отказ. Штатный непрерывный runner сообщает его в журнале, сохраняет
heartbeat и повторяет polling через свой обычный интервал. После восстановления
полномочий следующая проверка снова может выдать исходную попытку. Режим `--once`
возвращает ошибку, а неуспешная аутентификация runner остаётся `401`.

Source delta 2026-10-03: переданный `commitSha` проверяется как full SHA и
сверяется с detached HEAD до команд. `--no-checkout` не обходит pin; invalid/missing
object блокирует попытку без fallback на ref. Completion HTTP status сам по себе
не разрешает cleanup: runner проверяет `{protocolVersion:1,accepted:true,terminalStatus}`
на соответствие отправленному результату. Rejected/unknown/malformed ACK сохраняет
attempt directory. Wire API не меняется, новый SDLC receipt endpoint не добавлен.
Границы source среза описаны в [SDLC delivery](SDLC_DELIVERY_V1.md).

Для `image-publish-v1` runner передаёт `capabilities.imagePublishRegistryPrefix` из конфигурации host build. Выдача и сверка времени ожидания сопоставляют репозиторий неизменяемого плана с этим префиксом по границе сегмента. Worker перед сборкой сверяет допуск точного репозитория.

Ограничения MVP: long-poll wakeup уже работает как process-local fast path + PostgreSQL `LISTEN/NOTIFY` для нескольких API-процессов, но это не broker/fairness policy; idempotent chunked log upload, pool/protected-tag policy, advanced capability matching, Kubernetes isolation, full secret rotation/redaction policy и production runner-zone boundary остаются target. Durable `job_queue`, bounded long-poll, ack-timeout requeue, basic tag + current `shell` executor matching, lease-scoped secret delivery, resumable artifact sessions (begin/chunk/complete/abort), active runner heartbeat, project dispatch cap и stale-runner offline reconciliation уже есть как базовый dispatch ledger/execution boundary; Docker job execution ограничен seccomp/resource-class policy. Целевая production runner policy описана в `docs/RUNNER_ARCHITECTURE.md` и `docs/contracts/RUNNER_PROTOCOL.md`.

### Secrets и artifacts

| Метод | Путь | Body / результат |
|---|---|---|
| GET/POST | `/projects/{project_id}/secrets` | Метаданные / `{key,value}`; значение никогда не возвращается |
| DELETE | `/secrets/{secret_id}` | Удаляет секрет |
| GET/POST | `/jobs/{job_id}/artifacts` | Метаданные с `sha256`, `expires_at`, `purged_at` / raw body с `X-Artifact-Name` |
| GET | `/artifacts/{artifact_id}/download` | Файл с сохранённым content type/name, expiry/purge gate и checksum check |

### Git repositories и Smart HTTP

| Метод | Путь | Назначение |
|---|---|---|
| GET/POST | `/repositories` | Список / создание bare repository (`{name}`) |
| DELETE | `/repositories/{name}` | Удаление repository и bare storage |
| GET | `/repos/{repo}/refs?limit=&offset=&search=&kind=` | `items` и точный `total` после поиска и фильтра по типу ссылки |
| GET | `/repos/{repo}/commits?branch=&limit=&offset=` | Порция `items` и точный `total` истории выбранной ревизии |
| GET | `/repos/{repo}/revision?ref=` | Основная ветка и текущий коммит выбранной ревизии (или пустой HEAD); используется для выбора файлов и постоянных ссылок |
| GET | `/repos/{repo}/commits/{sha}` | Метаданные полного SHA, родители, сообщение (до 64 КиБ метаданных), diff относительно первого родителя или пустого дерева |
| GET | `/repos/{repo}/compare?from=&to=` | Merge-base, SHA сравниваемого коммита, количество файлов, суммарные добавления и удаления, признак текстовых изменений и unified patch до 512 КиБ с признаком усечения |
| GET | `/repos/{repo}/compare/commits?base=&head=&limit=&offset=` | Порция и точный `total` истории `base..head` для полных SHA сравнения или PR |
| GET | `/repos/{repo}/compare/files?base=&head=&limit=&offset=` | `{items,total}` с изменёнными файлами для точных SHA `merge_base` и `head` из сравнения. Сводка и страницы переиспользуют список файлов из кэша с общим бюджетом 32 МиБ и максимумом 16 сравнений |
| GET | `/repos/{repo}/pulls?limit=&offset=&status=&search=` | Страница pull requests по имени репозитория |
| GET | `/catalog/repositories/{id}/pulls?limit=&offset=&status=&search=` | Та же страница по идентификатору репозитория в каталоге |
| POST | `/catalog/repositories/{id}/diagram-proposals` | Создание одного коммита с ручной `.drawio`-схемой в отдельной ветке |
| POST | `/repos/{repo}/pulls` | Создание pull request |
| GET | `/repos/{repo}/pulls/{number}` | Один pull request по номеру |
| POST | `/repos/{repo}/pulls/{number}/action` | `{action:"merge"|"close"|"reopen"}`; повтор merge с сохранённым intent выполняет только exact-ref recovery, см. ADR-0038 |
| GET | `/git/{repo}/info/refs?service=git-upload-pack` | Git Smart HTTP discovery |
| POST | `/git/{repo}/git-upload-pack` | Smart HTTP fetch/clone service |
| POST | `/git/{repo}/git-receive-pack` | Smart HTTP push service |

Git Smart HTTP допускает unauthenticated read только для `repositories.visibility = public`. При непустом `CICD_AUTH_SECRET` private read и receive-pack требуют JWT/PAT principal с применимым human ACL: `viewer+` для read, `developer+` для write. PAT требует `git:read`/`git:write` и соблюдает свой `project_id`. Service-account token использует те же Git scopes и точную связь CI-конфигурации с stable repository UUID, без human membership. Полный lifecycle — `docs/GIT_HOSTING.md`; PR merge semantics — `docs/PULL_REQUESTS.md`.

После связывания с CI-конфигурацией direct receive не обновляет и не удаляет её default/protected branches. Только admin с проверенным JWT/PAT может впервые опубликовать один default ref в репозиторий без refs; custom hooks сохраняют право отказа. Service-account, developer, read-only и чужой project token не получают bootstrap. Все последующие изменения проходят прежний PR merge gate.

Предложение ручной схемы принимает `operation_id` (UUID), `branch`, исходный SHA `base`, точный `path` в `docs/architecture/*.drawio`, `expected_blob` (SHA исходного blob или `null` для нового файла) и `content` (UTF-8 XML до 512 КиБ). Операция требует developer+ с текущим правом записи. Ответ содержит `repository`, `branch` предложения, `target`, `commit` и `blob`. Повтор той же операции возвращает тот же коммит, в том числе после изменения целевой ветки. Изменённые параметры с тем же идентификатором, устаревшая целевая ветка и несовпадающий исходный blob дают 409. Ветка предложения создаётся атомарно с проверкой SHA целевой ветки, а её дальнейшая интеграция использует штатный PR. Действующая политика Git-синхронизации определяет публикацию в upstream.

Обе страницы по умолчанию используют `limit=20` и `offset=0`. Допустимый
диапазон `limit` от 1 до 100. Фильтр `status` принимает `open`, `closed` и
`merged`. Поиск по номеру, заголовку, веткам и автору ограничен 200 символами,
игнорирует регистр. Ответ содержит `items` и точный `total` по тем же фильтрам.

### Internal Git hook

`POST /api/v1/internal/git-push` вызывается generated `post-receive` hook. Заголовок `X-Internal-Token` обязан совпадать с `CICD_GIT_INTERNAL_TOKEN`, когда токен сконфигурирован.

Этот endpoint принимает только `GitPushEvent`. Workspace hooks используют
`POST /api/v1/internal/development-workspace-git-check` с закрытым
`DevelopmentWorkspaceGitCheck`. Callback заново проверяет исходную identity
и текущее назначение, возвращает `{"verified":true,"triggered":false}`
и не создаёт pipeline.

```json
{
  "repository_id": "4a09cff8-870b-4a94-af0c-8fc32222033d",
  "ref_name": "refs/heads/main",
  "new_rev": "0123456789abcdef0123456789abcdef01234567"
}
```

Все три поля обязательны. Репозиторий выбирается по UUID из каталога,
а не по публичному имени или alias. Неизвестные поля и прежний payload по имени
отклоняются. SHA проверяется до чтения каталога; pipeline закреплён за этим
коммитом, даже если ветка уже продвинулась. Повтор сохраняет прежний idempotency
key и возвращает исходный pipeline с `"replayed": true`. Удаление ref
(`new_rev` из нулей) сигнализирует синхронизации и не запускает pipeline.
`old_rev` не использовался этим обработчиком и удалён из контракта.

Ответ: `{"triggered":true,"pipeline_id":"...","replayed":false}` либо
`{"triggered":false,"pipeline_id":null}`, если сохранённая конфигурация не
запускает CI или ref удалён. Ошибочная hook-доставка не откатывает Git push.
Штатная генерация и обновление hooks используют этот же обязательный UUID.


## Полный route inventory

Этот список синхронизирован с Axum route definitions в `backend/src/api.rs`, `backend/src/platform.rs`, `backend/src/git_host.rs` и `backend/src/pulls.rs`. Он нужен как машинно проверяемая карта: `python3 scripts/verify_docs.py --api-doc-routes` падает, если backend route не упомянут в этом документе.

| Route | Группа |
|---|---|
| `/api/v1/api-tokens` | Auth / tokens |
| `/api/v1/api-tokens/{token_id}` | Auth / tokens |
| `/api/v1/admin/tenants` | Tenants |
| `/api/v1/admin/tenants/{tenant_id}` | Tenants |
| `/api/v1/admin/tenants/{tenant_id}/memberships` | Tenants |
| `/api/v1/admin/tenants/{tenant_id}/memberships/{user_id}` | Tenants |
| `/api/v1/admin/service-accounts` | Service accounts |
| `/api/v1/admin/service-accounts/{account_id}` | Service accounts |
| `/api/v1/admin/service-accounts/{account_id}/tokens` | Service accounts |
| `/api/v1/auth/principal` | Auth |
| `/api/v1/artifacts/{artifact_id}/download` | Artifacts |
| `/api/v1/audit-log` | Audit |
| `/api/v1/audit-log/page` | Audit |
| `/api/v1/auth/login` | Auth |
| `/api/v1/auth/refresh` | Auth |
| `/api/v1/auth/logout` | Auth |
| `/api/v1/deployments/{deployment_id}/approvals` | Environments |
| `/api/v1/deployments/{deployment_id}/rollback` | Environments |
| `/api/v1/environments/{environment_id}` | Environments |
| `/api/v1/environments/{environment_id}/deployments` | Environments |
| `/api/v1/health` | Health |
| `/api/v1/readiness` | Health |
| `/api/v1/internal/git-push` | Git hooks |
| `/api/v1/jobs/{job_id}/artifacts` | Artifacts |
| `/api/v1/jobs/{job_id}/attempts` | Jobs |
| `/api/v1/jobs/{job_id}/attempts/{attempt_id}/logs/page` | Jobs |
| `/api/v1/jobs/{job_id}/logs` | Jobs |
| `/api/v1/jobs/{job_id}/logs/page` | Jobs |
| `/api/v1/jobs/{job_id}/logs/stream` | Jobs |
| `/api/v1/jobs/{job_id}/retry` | Jobs |
| `/api/v1/jobs/{job_id}/start` | Jobs |
| `/api/v1/jobs/{job_id}/status` | Jobs |
| `/api/v1/jobs/{job_id}/test-report` | Jobs |
| `/api/v1/openapi.json` | Health |
| `/api/v1/outbox-deliveries/{delivery_id}` | Outbox |
| `/api/v1/outbox-deliveries/{delivery_id}/requeue` | Outbox |
| `/api/v1/pipelines/{pipeline_id}` | Pipelines |
| `/api/v1/pipelines/{pipeline_id}/badge.svg` | Pipelines |
| `/api/v1/pipelines/{pipeline_id}/cancel` | Pipelines |
| `/api/v1/pipelines/{pipeline_id}/retry` | Pipelines |
| `/api/v1/pipelines/{pipeline_id}/variables` | Pipelines |
| `/api/v1/projects` | Projects |
| `/api/v1/projects/{project_id}` | Projects |
| `/api/v1/projects/{project_id}/environments` | Environments |
| `/api/v1/projects/{project_id}/memberships` | Project memberships |
| `/api/v1/projects/{project_id}/memberships/{user_id}` | Project memberships |
| `/api/v1/projects/{project_id}/notification-events` | Notifications |
| `/api/v1/projects/{project_id}/notifications` | Notifications |
| `/api/v1/projects/{project_id}/notifications/stream` | Notifications |
| `/api/v1/projects/{project_id}/outbox-deliveries` | Outbox |
| `/api/v1/projects/{project_id}/pipelines` | Pipelines |
| `/api/v1/projects/{project_id}/reports/summary` | Reports |
| `/api/v1/projects/{project_id}/schedules` | Schedules |
| `/api/v1/projects/{project_id}/secrets` | Secrets |
| `/api/v1/projects/{project_id}/webhooks` | Webhooks |
| `/api/v1/repos/{repo}/blob` | Git repositories |
| `/api/v1/repos/{repo}/commits` | Git repositories |
| `/api/v1/repos/{repo}/compare`, `/api/v1/repos/{repo}/compare/files` | Pull requests |
| `/api/v1/repos/{repo}/pulls` | Pull requests |
| `/api/v1/repos/{repo}/pulls/{number}` | Pull requests |
| `/api/v1/repos/{repo}/pulls/{number}/action` | Pull requests |
| `/api/v1/repos/{repo}/refs` | Git repositories |
| `/api/v1/repos/{repo}/releases` | Releases |
| `/api/v1/repos/{repo}/releases/{tag}` | Releases |
| `/api/v1/repos/{repo}/tags` | Releases |
| `/api/v1/repos/{repo}/tree` | Git repositories |
| `/api/v1/repositories` | Git repositories |
| `/api/v1/repositories/{name}` | Git repositories |
| `/api/v1/runner/heartbeat` | Runner protocol |
| `/api/v1/runner/leases/{lease_id}/ack` | Runner protocol |
| `/api/v1/runner/leases/{lease_id}/complete` | Runner protocol |
| `/api/v1/runner/leases/{lease_id}/control` | Runner protocol |
| `/api/v1/runner/leases/{lease_id}/logs` | Runner protocol |
| `/api/v1/runner/leases/{lease_id}/renew` | Runner protocol |
| `/api/v1/runner/register` | Runner protocol |
| `/api/v1/runner/work:poll` | Runner protocol |
| `/api/v1/runners` | Runners |
| `/api/v1/runners/{runner_id}` | Runners |
| `/api/v1/schedules/{schedule_id}` | Schedules |
| `/api/v1/secrets/{secret_id}` | Secrets |
| `/api/v1/users` | Users |
| `/api/v1/users/{user_id}` | Users |
| `/api/v1/webhooks/{webhook_id}` | Webhooks |
| `/git/{repo}/git-receive-pack` | Git Smart HTTP |
| `/git/{repo}/git-upload-pack` | Git Smart HTTP |
| `/git/{repo}/info/refs` | Git Smart HTTP |
| `/metrics` | Metrics |

## References

- `docs/ARCHITECTURE.md` — архитектура приложения.
- `docs/DATA_MODEL.md` — схема БД.
- `docs/GIT_HOSTING.md` — Smart HTTP и hooks.
- `docs/PULL_REQUESTS.md` — compare и pull requests.
- `docs/RUNNER_ARCHITECTURE.md` — current runner protocol MVP и target production runner boundary.
- `backend/src/api.rs`, `backend/src/platform.rs`, `backend/src/runner_protocol.rs`, `backend/src/git_host.rs`, `backend/src/pulls.rs` — реализация endpoint-ов.
- `backend/domain/src/lib.rs` — правила переходов статусов.
- `docs/TESTING.md` — curl-проверки.

## CLI-пакет: merge репозитория без CI-проекта

PR merge для репозитория, ещё не связанного с CI-проектом, использует unprotected policy. Пустой результат агрегирования protected branches преобразуется в `false`, исключая ошибку декодирования SQL NULL/HTTP 500. Для связанного protected target прежняя проверка успешного pipeline на source head сохраняется. Регрессионная проверка: `cli_real_api` repository/PR fixture до создания CI-проекта.

Служебная учётка использует этот же маршрут [для merge в текущем назначении DevOps](DEVELOPMENT_WORKSPACES.md#merge-в-назначении-devops).

## Общая база

Подключение версий, границы контрактов и проверки описаны в [BASE_INTEGRATION](BASE_INTEGRATION.md).


## Сквозной Namespace

Версионированные API, данные, ownership и совместимость описаны в [Namespace](NAMESPACE.md).

## Синхронизация внешнего репозитория

Все пути ниже имеют префикс /api/v1; UUID id — hosted repository UUID.

| Метод | Путь | Результат |
|---|---|---|
| GET | /repository-syncs | items/total, search/provider/state/group_id/limit/offset |
| GET | /catalog/repositories/{id}/sync | настройки, версия, effective writable, paused_reason, active/last run; версия 0 означает отсутствие подключения |
| PUT | /catalog/repositories/{id}/sync | сохранить expected_version/settings/необязательный token |
| POST | /catalog/repositories/{id}/sync/check | проверить settings/token без сохранения и Git-записи |
| POST | /catalog/repositories/{id}/sync/runs | 202 с UUID запуска; существующий active run объединяет повторный запуск |
| GET | /catalog/repositories/{id}/sync/runs | история items/total с limit/offset |
| GET | /catalog/repositories/{id}/sync/runs/{run_id} | состояние конкретного запуска |
| GET | /catalog/repositories/{id}/sync/runs/{run_id}/refs | results items/total с limit/offset |

PUT и POST runs требуют UUID Idempotency-Key. Повтор той же команды возвращает
сохранённый readback; другой payload или actor/repository с тем же ключом — 409.
Несовпадение expected_version — 409, клиент сохраняет черновик. Отсутствующий
token сохраняет старый; пустой token ошибочен. Новый provider/instance требует
новый token. Ответ содержит только has_credential. Во время active run изменения
отклоняются, кроме отключения текущих настроек; queued отменяется, running
переходит в stopping. Disabled connection запустить нельзя.

Чтение проверяет доступ к repository, команды — право записи и git:write scope
для machine/PAT principals вместе с существующим api scope/project binding.
Archive admission применяется перед изменениями. Pagination server-side,
сортировка истории created_at/id DESC, refs — по имени.

Единое пространство: [поверхности доступа](UNIFIED_SPACE_SURFACES.md) и [центральный профиль/роли](CENTRAL_PROFILE_ROLES.md).


## Drain и runner identity: source candidate общего пространства

Owner readback drained требует подтверждённого terminal receipt каждой начатой
попытки. Lease expiry, terminal status без receipt и успех соседней попытки не
завершают drain. Embedded owner пишет marker после реального process exit и
durable workspace ACK; исторические receipts не создаются из статусов.
Чужой аутентифицированный runner получает404 при mutation чужой lease независимо
от active/expired состояния. Собственный runner сохраняет409 fenced и410 expired.
[Границы и доказательства](UNIFIED_SPACE_SURFACES.md) не заменяют общий admission,
полный serving cohort, которые ещё в работе. Owner-v2 lifecycle реализован как
[source candidate](SPACE_LIFECYCLE_V2.md); это не подтверждение установленного admission.

### Авторизация чтения

Forge проверяет права пользователя на каждый Git- и API-запрос. Браузер получает навигацию из подписанного OIDC-токена и сохраняет страницу при его обновлении.

### Центральный справочник и продуктовый PAT

При настроенном central Auth GET /api/v1/users требует центральный credential.
Forge PAT не пересылается в Auth и получает403 даже у текущего администратора:
его audience остаётся Forge. Текущие права и scopes Forge PAT проверяются
независимо для собственных административных API Forge, включая runners.


## Политика защищённых веток внешней синхронизации

В Settings существующих repository-sync routes добавлено optional поле
protected_branch_updates: blocked | source_fast_forward. Отсутствующее поле
сохраняет прежний blocked. Значение source_fast_forward может сохранять
только human admin и только при direction=pull; остальные субъекты получают
403, недопустимое направление — 400. JSONB snapshots используют ту же модель;
таблицы и миграции не добавлены.

Connection возвращает optional boolean can_manage_protected_branch_updates.
GET/list/save вычисляют его из полномочий текущего principal; это подсказка UI,
проверка записи остаётся в application service. Политика применяется при
планировании и непосредственно перед effect; смена connection version
закрывает старый run. Ancestry, tag conflicts, expected old SHA и lease/fencing
остаются обязательными.

Сначала устанавливается backend, затем UI. Перед откатом на backend, который
не знает нового поля, надо штатно вернуть blocked у изменённых подключений,
дождаться завершения/остановки их runs и проверить readback. Старый parser
нельзя запускать поверх сохранённых settings source_fast_forward.

## Deployment request replay и подтверждённая отмена

Создание `POST /api/v1/environments/{environment_id}/deployments` и rollback
`POST /api/v1/deployments/{deployment_id}/rollback` принимают необязательный UUID
`request_key`. Он хранится в существующем deployment store и уникален в пределах
environment. Новый fingerprint связывает ключ с проверенным автором, типом
операции, target и входными параметрами. Повтор возвращает исходную выкладку;
иной payload/автор либо legacy key без доказанного fingerprint даёт `409`.
Запись новой выкладки и audit event атомарны. Старые клиенты без ключа сохраняют
прежнее создание отдельной записи. Pipeline publication использует прежний
идемпотентный owner trigger, а не новый orchestrator.

Исходный результат читается точно по ключу через
`GET /api/v1/environments/{environment_id}/deployment-requests/{request_key}`
либо по ID через `GET /api/v1/deployments/{deployment_id}`. Оба возвращают прежний
Deployment DTO и применяют обычные app/role/project guards. Список последних
50 выкладок не является подтверждением отсутствия старой операции.

`POST /api/v1/deployments/{deployment_id}/cancel` атомарно сохраняет единственный
`cancel_requested_at` и проверенного автора аудита. Повтор безопасен. Пока
существующий pipeline/runner reconciler не подтвердил окончание исполнения,
ответ — `202` с текущим Deployment. Подтверждённое terminal состояние возвращает
`200`; успешная выкладка, успевшая завершиться, остаётся успешной. Для failed
без pipeline ответ `200` подтверждает ранее принятое намерение отмены. Если
выкладка уже была failed без такого намерения, команда возвращает `409`, не
меняя запись и аудит. При pipeline отдельно проверяется его terminal outcome.
Потерянный ответ не заменяется выводом из одного failed DTO: повторяется
идемпотентная команда того же ID. Отмена не запускает rollback. Новое создание/публикация pipeline и retry проверяют
сохранённый запрет; один terminal status БД не заменяет physical custody proof.
Откат на writer, игнорирующий cancel intent, запрещён при открытых отменах.

Job status endpoint сохранён, но ручная metadata-команда не подтверждает
завершение ещё исполняющегося worker. Job, attempt, queue, агрегаты родителей и
событие изменяются одной transaction после проверки актуального состояния и
custody. Ошибка outbox откатывает изменение; действующий terminal outcome не
перезаписывается конкурентной командой.

Job log SSE читает bounded cursor batches до 200 строк непосредственно при
потреблении response. Disconnect прекращает SQL polling без detached worker;
ошибка БД завершает stream ошибкой. После terminal attempt дочитывается хвост,
затем отправляется `done`. Безлимитная очередь и повторный COUNT не используются.


### Область и расписание внешнего синка

`RepositorySyncSettings.branch` — необязательное имя одной ветки без префикса
`refs/heads/`. Отсутствие или `null` сохраняет обмен всеми ветками и тегами;
пустая строка и некорректные Git ref names отклоняются. Поле возвращается в
настройках подключения и immutable snapshot каждого запуска. Изменения идут
через прежний PUT с `expected_version` и `Idempotency-Key`; при активном запуске
сначала требуется штатное отключение и дренирование. Credentials не меняются.
Период и запуск после изменений — общая настройка Forge, а не DTO подключения.

`GET /api/v1/repository-sync-schedule` возвращает `version`,
`settings: {interval_seconds, on_change}`, read-only `worker_enabled` и `concurrency`.
`PUT` принимает `expected_version/settings` и UUID `Idempotency-Key`.
Период — целое число 1–86400 секунд; 3600 означает час. Доступ — подтверждённая
human admin session; PAT, project-bound token и service account получают 403.
CAS-конфликт даёт 409; повтор точного запроса с тем же ключом не создаёт новую
версию/аудит. Ответ показывает актуальную политику, включая более новую версию
после успешного старого запроса. Неизвестный сетевой результат проверяется тем же
ключом и телом; новая команда получает новый ключ.

Forge → «Конфигурация сервера» сохраняет настройку в БД. До первого сохранения
действуют `CICD_GIT_SYNC_INTERVAL_SECONDS` и `CICD_GIT_SYNC_ON_CHANGE`; затем
сохранённая политика имеет приоритет. Существующий worker применяет её без
перезапуска. `ENABLED` и `CONCURRENCY` остаются настройками установки, не формы.
При сохранении следующий срок считается от последнего автоматического запуска;
ручные запуски не сдвигают его. Очередь/активные запуски не отменяются.
Детали владения и совместимости: [ADR-0045](adr/0045-global-sync-schedule.md).

## PR, обязательная Task и замечания Reviewer

Forge подтверждает задачу для ссылки PR и рабочего пространства через
`POST /api/v2/project-contexts/readback` у Tracker. Запрос передаёт точное
пространство репозитория и TaskRef или ключ задачи. Tracker возвращает текущий
ключ, UUID, проект и ревизии. При наличии проектной привязки Forge сверяет
точный UUID проекта. Для проверки назначения Forge вызывает
`POST /api/v2/project-contexts/execution` с точными SpaceRef, ProjectRef и TaskRef.

Source-контракт 2026-11-08: POST `/api/v1/repos/{repo}/pulls` и
`/api/v1/catalog/repositories/{id}/pulls` требует
`primary_task: {tracker_instance_id, task_id}`. Ответ PR включает nullable
`primary_tracker_instance_id`/`primary_task_id` для чтения сохранённой истории.
PR и проверенная связь коммитятся атомарно.

| Метод и путь | Данные / результат |
| --- | --- |
| GET `/api/v1/repos/{repo}/task?identifier=<key-or-uuid>` | Проверенный `{task: TaskRef, task_key}` для формы создания |
| GET `/api/v1/task-pulls?tracker_instance_id=&task_id=&offset=&limit=` | `PullRequestPage`, limit 1..100, все связанные PR без фильтра статуса |
| GET `/api/v1/catalog/repositories/{id}/pulls/{number}/review-context` | `{pull_request_id, base_sha, head_sha, merge_base}` |
| GET `…/patch?base_sha=&head_sha=&path=` | Полный поток text/plain; path необязателен и трактуется буквально |
| GET `…/checks?head_sha=&offset=&limit=` | `{items, total}`, готовые проверки `{pipeline_id, commit_sha, status}` для указанного head |
| GET `…/comments?offset=&limit=&operation_id=` | `{items, total}`, замечания PR. При переданном operation_id выбирается запись текущего автора по ключу операции |
| POST `…/comments` | `{operation_id, base_sha, head_sha, body, severity, anchor}` |
| POST `…/tasks` | Прежний TaskRef и необязательный `primary: true` для подтверждённой миграции |

Для обоих списков `limit` от 1 до 100, по умолчанию 50, `offset` от 0.
`total` учитывает фильтры запроса и доступный репозиторий, в том числе на пустой
странице после конца списка.

Важность: note/P0/P1/P2/P3. Anchor: null для общего комментария либо
`{path, side: old|new, line}` с положительной строкой diff. Ответ содержит автора,
SHA и дату. Одинаковая операция PR/автора возвращает исходную запись; другое тело
с тем же ключом — 409. Новая запись/patch/checks с изменившейся версией — 409.
Неизвестное сохранение проверять GET по operation_id, затем повторять исходное
тело с тем же ключом. Старые записи сохраняются после изменения SHA/restart.
UI сохраняет исходный intent в session journal Base по actor/repository/PR до
отправки. HTTP 408 сохраняет ключ. При неопределённом исходе журнал допускает
очистку после точного подтверждения результата или определённого отказа POST.

Read endpoints используют обычный Repository/Space/Project admission. Запись
замечания использует существующее право Developer/RepositoryWrite, включая
native scoped identity. API не выдаёт права на Task и не запускает CI.
Миграция, CLI и границы исполнения: [ADR-0047](adr/0047-task-bound-reviewer.md).

## Чтение исходников фоновым исполнением Fleet

`GET /api/v1/background/runs/{run}/repositories/{repository}/tree` принимает
`branch`, необязательный `path`, `offset` и `limit` (1–200).
`GET /api/v1/background/runs/{run}/repositories/{repository}/blob` принимает
`branch` и `path`. Обычный CLI предоставляет `background --run-id <UUID> tree/blob`.

Нужен PAT агента Auth (`subject_kind=agent`) с `ci-cd:background:read`. Forge сверяет актуальный
Fleet admission: субъект, запуск, проект, разрешённые repository/branch и namespace.
Чтение bare Git не создаёт workspace и не выполняет код. После локальных
проверок и завершения транзакции Forge передаёт Fleet фактический commit SHA,
признак непустого содержимого. Fleet
подтверждает запись до ответа Forge. Перемещение ветки после закрепления версии
не подменяет уже исследованный источник.
Tree/blob readers используют реальные объекты закреплённого commit, игнорируя
изменяемые `refs/replace`; replacement refs не меняют содержимое под тем же SHA.
Эти права не дают записи в Git, создания Tracker-задач или доступа к чужому проекту.

Для пояснения архитектуры `GET /api/v1/background/runs/{run}/architecture`
читает квитанцию и входы снимка, закреплённого в запуске Fleet. Параметр
`repository_id` запрашивает структурированный отчёт одного входа. Forge
проверяет хеш снимка и актуальный допуск владельца ко всем его репозиториям.
Для этого запуска доступны результаты сканера. Чтение дерева и содержимого
Git-файлов через этот запуск закрыто.
При выдаче отчёта репозитория Forge отправляет в существующий журнал Fleet
квитанцию с точной ссылкой на снимок, репозиторием и числом входов.

CLI читает обзор через `background --run-id <UUID> architecture` и отчёт
репозитория через `architecture --repository <UUID>`.

Для допуска ручного запуска Fleet запрашивает обычный обзор снимка с точным
`scan_id` и `tracker_project=<tracker_instance_id>/<project_id>`. Forge проверяет
через каталог Tracker связь репозитория конфигурации с выбранным проектом.
Подтверждённая каноническая ссылка проекта возвращается в `tracker_project`.

Сервер использует `CICD_BACKGROUND__FLEET_URL` и отдельный
`CICD_BACKGROUND__FLEET_READER_TOKEN` серверного субъекта Auth
(`subject_kind=service`).
Контракты Fleet и Workflow описаны в
[модели фоновых профессий Base](https://github.com/FerrPOINT/services-base/blob/400cea57bab922107c9c6e2dbfd720984a7a8498/docs/platform/BACKGROUND_TASKS.md).
Исходники подготовлены; установка и сквозная приёмка отмечаются отдельно.
