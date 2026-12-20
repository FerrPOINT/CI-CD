# Дата-модель Forge CI/CD

Аддитивная 0113 добавляет `development_workspaces`,
`development_workspace_sessions`, `development_workspace_operations`.
Уникальные partial indexes обеспечивают одну writer session и одну
queued/running/unknown операцию на instance. История и terminal outcome
неизменяемы; owner/identity references участвуют в существующих deletion fences.
Настоящий Tracker project, Forge repository/configuration и execution environment
сохраняются отдельно. [Контракт](DEVELOPMENT_WORKSPACES.md).

Аддитивная 0115 разрешает явный профиль `users.role=service_account` для
постоянной Central machine identity и добавляет nullable JSONB
`development_workspace_sessions.machine_assignment`. Старые человеческие сессии
сохраняют NULL; назначение машины записывается при создании сессии и защищено
от изменения SQL trigger. Оно содержит task/agent/assignment/execution/version
и замороженный source binding, без credential. Зашифрованная credential исходной
операции остаётся в существующем private `execution_plan`; публичный Operation
его не сериализует. Новых таблиц и destructive down migration нет.

Единый каталог SQLx начинается с подтверждённых production-миграций: [ADR-0042](adr/0042-production-migration-chain.md). Версии 0096–0099 сохраняют исходные Kubernetes target/execution, push refs и internal outbox; версии 0100–0111 — последующие опубликованные изменения. Версия 0112 устанавливает request clocks на добавленные таблицы и расширяет fencing. Версии и bytes применённых SQL неизменны; новые миграции идут после production-префикса.

Допуск синхронизаций, effective Space lifecycle, восстановление credentials и
сохранённый владелец CI: [ADR-0041](adr/0041-sync-admission-and-automation-owner.md).
Аддитивная 0107; HTTP DTO не меняются. Runtime отдельно от source-поставки.

Несколько подключений GitHub/GitLab на hosted-репозиторий: [ADR-0040](adr/0040-multiple-repository-sync-connections.md). Стабильный connection UUID, раздельные настройки/credentials/история и последовательная запись в Git. Query `connection_id` выбирает подключение, `repository_id` фильтрует общий список до пагинации. Миграция 0106 сохраняет существующие данные и original-key readback.

Worker выбирает один исполнимый запуск каждого репозитория до общего `LIMIT 100`.
Queued не выбирается при другом running/stopping/reconciling этого репозитория,
включая истёкший lease: сначала восстанавливается исходная запись. При одинаковом
времени создания порядок задаёт UUID; существующие индексы истории и единственного
активного writer сохраняются.

Source migration0105 добавляет identity_legacy_issuer, identity_legacy_aliases,
identity_deletion_operations, identity_fence_epoch и reference revision sequence.
У audit/release/approval появляются nullable typed identity_refs; старые DTO
сохраняются. NULL означает legacy provenance, [] — явно отсутствие identity
references у supported writer. Durable aliases сохраняют attribution после
rename/delete/remap; неизвестное сопоставление не выдаётся за zero. Statement/
row triggers 26 источников, общий guard и epoch обеспечивают drain/fence/RR
отказ. Старые migrations, credentials и бизнес-история не переписываются.
[Полная семантика и открытые gates](plans/2026-10-22-identity-deletion-owner.md).

Source candidate: [write admission PR](adr/0037-pull-request-write-admission.md)
сохраняет прежние DTO/URL, добавляет opaque request permit, atomic PR number
transaction и original proof до native publication. GET связанных задач PR
использует общий repository read. Task-link POST и replay используют тот же
write permit и исходный proof до SQL commit. [Durable merge recovery](adr/0038-durable-pull-merge-recovery.md) сохраняет intent
до публикации; повтор восстанавливает только metadata по точным refs, без
повторного native merge. Добавлена миграция 0098; runtime и исторические
migrations не изменены. Полный совместимый cohort остаётся отдельным gate.

Аддитивная0096 сохраняет strict-v1 binding/receipts и добавляет Space catalog/operation journal с необязательной Git-группой. Effective lifecycle и общий v1/v2 fence описаны в [SPACE_LIFECYCLE_V2](SPACE_LIFECYCLE_V2.md). Это source candidate; рабочая БД не мигрирована.

Namespace DevOps evidence читает существующие task pipeline/preparation journals
и owner manifests под прежними catalog/namespace/project locks. Таблицы и
миграции не добавлены; исторический child не расшифровывается. Контракт:
[read-only owner evidence](NAMESPACE_DEVOPS_EVIDENCE.md).

Optional `DeliveryPolicy.deliverySelection` (для OCI — `checks.deliverySelection`)
хранится в существующей private owner policy, входит в её полный typed hash и
не является SQL row или task-caller authority. При отсутствии поля serialized
bytes/hash прежние. R возвращает только exact deploy selection/source pipeline,
config/plan hashes и artifact tuple, не private policy body.
Selector делает bounded SELECT существующих stages/jobs/latest attempts/artifacts;
candidate observer сохраняет terminal ACK и retention/expiry checks и сопоставляет
declared paths с runner names через общий `/`/`\` → `__` mapping. Duplicate names,
encoded aliases, missing output и stale attempts запрещены; current inventory
ограничен 32 artifacts (33-я строка закрывает observation, не обрезает его до PASS).
Historical rows/receipts и migrations не изменены. Отдельная actual 13-case
qualification проходит на source57bb: 9 units, два SQL projections и два real R
HTTP/PG. Старые failed receipts сохранены; они не переименованы в новый PASS.
[Границы selection и artifact observation](DEVOPS_OWNER_SELECTION.md).

Additive0095 `task_credential_successors` хранит append-only successor custody
под lock original task intent; 0092/0094 и trigger fingerprints неизменны.
Source schema/application gates, включая populated upgrade, проверены;
установка и live renewal ещё требуют отдельной приёмки:
[контракт и квалификация](TASK_CREDENTIAL_RENEWAL.md).

Source additive0094 вводит disjoint encrypted central-child custody в existing
task pipeline/workspace journals. Legacy SAT rows, original FK/checksum history,
unique operation keys и immutable receipt/attempt guards сохранены. Новой
очереди/issuer таблицы нет. [Контракт](FORGE_DELEGATED_CREDENTIAL_CONTRACT.md).
Миграция0094 проверена на изолированном PostgreSQL, включая fresh/prior-schema
upgrade и populated history; рабочая БД не менялась.
[Состав проверки](FORGE_TASK_DEPLOYMENT_LOCAL_20261017.md).

Additive0100 application_request_clock вводит ephemeral
forge_request_commit_fences. Insert/delete в одной транзакции оставляет deferred
COMMIT event, но не постоянную строку: истечение исходного application/credential
clock отклоняет COMMIT после SQL wait даже при выключенной политике пространств.
Таблица не назначает роли или доступ и не заменяет lifecycle/data admission.
Миграция является source candidate, в dev этой задачей не устанавливалась.

PR actions получают namespace admission перед `pull_requests FOR UPDATE`.
Merge/close/reopen читают актуальное состояние под одной row lock; Git publication
подтверждается до `status=merged`/`merge_commit_sha`. Branch SHA фиксируется
до pipeline lookup, который сравнивает `pipelines.commit_sha` с точным source.
Новых таблиц или миграций нет. [ADR-0029](adr/0029-pr-merge-branch-snapshots.md).

Git receive читает branch policy из существующих `projects.default_branch`
и `projects.protected_branches` по `projects.repository_id` и stable repository
UUID. Human/SAT credentials и project scope используют прежнюю модель.
Namespace advisory write lease покрывает snapshot и native receive; private
per-invocation hook files не являются новой таблицей или миграцией.

Task pipeline source candidate содержит additive unreleased migration
`0092_task_pipeline_intents.sql`. Одна строка на pipeline связывает project,
исходный service account/token UUID (не bearer), выбранную preparation job,
immutable typed intent и unique project/operation key. Nullable original
`preparation_request` заполняется ровно один раз настоящими embedded identities
до Git IO; append-only `submitted_attempts` запрещает повтор неизвестной command
submission. Это custody существующих jobs, не business queue/scheduler.
Receipt остаётся в прежнем immutable `sdlc_workspace_operations`; cleanup не
меняет его. Released migrations не редактируются. Миграция зарегистрирована
в исходниках; actual PG qualification ещё не выполнена и таблица не считается
установленной на принятом стенде.

Source candidate2026-10-13: optional `DeliveryCommand.taskFence` сохраняет текущий
DevOps context и accepted Developer result ID в прежнем filesystem intent.
`DeliveryPolicy.taskExecution` явно разрешает task-bound nonproduction HTTP effect
на уже опубликованном target. Отсутствующие поля не меняют прежнюю сериализацию/hashes.
Новых таблиц/migrations и переписывания history нет; migration0040 сохраняет blocked
source-observation receipt. Completed acknowledged build допускает только readonly
DevOps observation, не реактивацию job lease. Current Tracker authority читается
отдельно перед новым effect. [API](API.md#task-bound-nonproduction-delivery); PG/runtime pending.

Аддитивная0097 хранит только opt-in activation state (default false), отдельно
от Admin user policy и immutable Space mapping. Включающего API нет; partial
Git source не разрешает activation. Historical migrations/receipts сохранены.
[Границы source slice](UNIFIED_SPACE_SURFACES.md#opt-in-human-git-space-admission-source-candidate).

## Retry и подтверждение выполнения

Для external lease с `runner_id` и `lease_token_hash` активное состояние либо
`acknowledged_at` без `completion_received_at` блокирует retry с `409`.
`expired`, административный `canceled` и `completed_at` не заменяют receipt
аутентифицированного runner. Исторические записи не backfill-ятся.
Retry блокирует строку pipeline, затем jobs; attempt, изменение проекций и queue
entry публикуются одной транзакцией. Lease и очередь других выполняющихся jobs
не закрываются. Новых таблиц и миграций нет.

Embedded worker хранит in-process reservation до завершения подготовки,
выполнения и cleanup. Retry захватывает этот же mutex перед DB-транзакцией
и возвращает `409` для удерживаемой failed/canceled job, включая подготовку
до запуска.
Mutex удерживается до commit; порядок соответствует cancellation:
reservation → pipeline → jobs. Слоты других jobs сохраняются и не запрещают retry.
Запрос отмены сохраняется в `job_leases.cancel_requested_at`. Embedded lease
остаётся активным до наблюдения остановки или подтверждения отсутствия запуска.
Восстановление читает существующий журнал адаптера и записывает подтверждение
в `completion_received_at`.
Embedded lease создаётся с `embedded_dispatch='pending'`. До первого эффекта
адаптер записывает в ту же lease `docker`, `image-build`, `kubernetes`
или `host` одним условным UPDATE. Принятая
отмена блокирует UPDATE и запуск. После допуска остановку подтверждает
исходный адаптер с журналом этой попытки. Отсутствие журнала в другом режиме
или на новом томе не подтверждает остановку. Миграция 0125 требует завершить
старые активные embedded leases. У исторических закрытых записей `NULL`
сохраняется. После завершения локального клиента Forge проверяет приватную
запись Buildx исходной попытки. Отсутствие build ref подтверждает отсутствие
запуска solver. Сохранённый ref требует терминальной записи BuildKit. Lease
закрывается после атомарной записи подтверждения и очистки временного контекста.

Docker создаёт job-контейнер без запуска и передаёт точный ID команде запуска.
При остановке адаптер удаляет остановленный job-контейнер по этому ID, чтобы
запрос запуска от прерванного клиента больше не мог выполниться. Сервисы
деплоя и хранилище остаются под действующими правилами владения и очистки.

Перед retry API выбирает embedded `job_leases.attempt_id` только для своих
failed/canceled jobs и читает их существующие protected Compose journals.
Даже после рестарта API не добавляет attempt или queue entry до `cleaned` и
`stopped=true`, сверяя job/attempt, daemon, control volume и manifest path.
Повреждённое/неполное существующее evidence отклоняется с `409`; API не изменяет
journal и не выполняет Docker-операции под DB locks. Незавершённая отмена
блокирует новую попытку даже после перезапуска.

PostgreSQL shadow source packet хранит отдельный filesystem journal:
`forge/isolated-postgres-manifest/v1` связывает sealed candidate, exact image,
system identifier/database, schema/history/rows/sequences fingerprint,
backup directory и monotonic generation. `forge/isolated-pg-backup/v1` содержит
dump SHA/source snapshot/previous manifest/RPO boundary; separate verified proof
подтверждает actual fresh restore drill. Immutable intent предшествует dangerous
commands; current/confirmed/generation pointers обновляются durable rename.
Private runtime connection files не входят в exported evidence и mounted read-only.
Это отдельная target DB schema, не изменение Forge tables или migration0039/0040.
[ADR-0022](adr/0022-owner-local-postgres-shadow-delivery.md),
[contract](contracts/MUTABLE_POSTGRES_DELIVERY.md). Scoped real PostgreSQL suite verified;
quality evidence — [task verification](TASK_DELIVERY_VERIFICATION.md).

OCI continuation добавляет isolated filesystem manifest/journal для
`readonly_snapshot_v1`: actual data schema/SHA, retained descriptor artifact,
immutable image/commit и container/check evidence. PostgreSQL schema/migration40
не меняются; mutable schema/backfill/restore не поддержаны. Rollback не пишет
snapshot. [ADR-0021](adr/0021-owner-local-oci-readonly-data.md).

Owner-local delivery не добавляет SQL migration: PR88 по-прежнему владеет только
0040. `sdlc_workspace_operations` хранит первоначальный blocked request и не
меняется при delivery. Отдельный filesystem-owned target хранит immutable
operation intents/results, content-addressed manifest/artifact bytes и atomic
current/last-confirmed pointers. Manifest включает оригинальный owner receipt,
pipeline/artifact/attempt и source/config/plan/policy SHA256. DB/FS snapshot общей
транзакцией не является; effect crash удерживает target для owner reconciliation.
[Контракт](SDLC_DELIVERY_V1.md#source-slice-owner-local-manifest-delivery-2026-10-08).

## 0. Фактическая схема реализованных таблиц

Candidate evidence readback добавляет только bounded SELECT существующих
pipeline plan/jobs/latest attempts/leases/artifacts. Task binding/revisions остаются
в immutable migration40 receipt; observation не дописывает success к blocked row.
Repository bytes и artifact bytes читаются заново; никаких health/acceptance/
rollback ledger rows из metadata deployment success не создаётся.

Filesystem preparation primitive не меняет PostgreSQL или historical migrations.
Create-new/fsync journals `.forge-preparation.json` и `.forge-prepared.json`
содержат exact typed request, Forge project и canonical local repository path.
Local schema `forge/local-workspace-preparation/v1` не является trusted receipt.
Отдельный `.forge-preparation-active.json` удерживает unknown/crashed Git effect;
expiry/restart его не удаляют. Caller обязан заранее durable сохранить allocated
workspace ID; helper не создаёт assignment/lease или producer authorization.
[Recovery и ограничения](SDLC_DELIVERY_V1.md#source-slice-filesystem-preparation-primitive-2026-10-04).

Source delta 2026-10-04: `0040_sdlc_workspace_operations.sql` добавляет append-only
ledger blocked workspace operations, не TaskWorkspace/assignment scheduler.
UUID owner operation, Forge project/service-account, original key/hash,
task/root/assignment/execution/Tracker fence, Forge lease/attempt/generation,
repository/full source SHA, owner receipt JSONB и timestamp сохраняются в одной
транзакции. UNIQUE(project_id, operation_key) исключает двойную регистрацию;
индексы binding/lease поддерживают readback. JSONB containment guards не пропускают
missing/null identity/status вместо exact typed metadata. UPDATE/DELETE запрещены
trigger; FK RESTRICT сохраняют receipt и связанный owner history при generic
resource delete. Retention/правомерное удаление evidence — отдельный будущий протокол.
Статус только blocked, dispatch false, оба authority blockers обязательны.
Нет automatic enrollment или backfill legacy jobs. Migration 0040 применяется
после own 0039, historical 1–38 сохраняют прежние SQLx checksums. GET/replay не
меняют operation/lease и не освобождают неизвестный процесс.

Source delta 2026-10-03 не добавляет таблиц: физическая runner-папка использует
существующие `execution_attempts.id`, `job_leases.id/generation` и marker
`forge/attempt-workspace/v1`. Это не самостоятельный queue/lease ledger и не
SDLC workspace receipt. Cleanup сверяет terminal owner acknowledgement и marker;
unknown outcome сохраняет папку. Target task/root/assignment receipts остаются в
[SDLC_DELIVERY_V1](SDLC_DELIVERY_V1.md), а не выводятся из marker JSON.

Runner source хранит два create-new/sync metadata файла в owner attempt directory:
`.forge-completion.json` — immutable local terminal intent перед completion POST;
`.forge-completion-ack.json` — тот же intent после exact ACK/readback. Schema
`forge/attempt-completion/v1`, вложенный прежний owner и `terminal_status`
(`success | failed | canceled`). Diagnostic, команды, URL, credentials и secrets
не сохраняются. Повтор равного intent допустим; conflict/torn/link не перезаписывается.
Local metadata не является trusted SDLC receipt или доказательством отсутствия
процесса. Server readback использует существующие `job_leases` и
`execution_attempts`; новых PostgreSQL таблиц и второго scheduler нет.
Pending migration `0039_runner_completion_readback.sql` добавляет nullable
`job_leases.completion_received_at`. Только authenticated accepted completion
устанавливает этот признак в той же транзакции, что и terminal state. CHECK
требует acknowledged terminal lease с непустым outcome и completed timestamp.
Reconciler expiry его не устанавливает; исторические rows не backfill-ятся.
Поэтому canceled-on-expiry и старый terminal state не дают cleanup ACK.

Source-каталог recovery сохраняет принятые исторические migrations 36/37 и 38
с exact SQLx checksum/line endings; новая 39 применяется после них. Regression
проверяет fresh и upgrade с 35/37/38, неизменность исторического migration ledger,
deployment/outbox данных и отсутствие backfill нового completion discriminator
у прежней terminal lease. Это source upgrade gate на disposable PostgreSQL,
не изменение установленной БД или доказательство остановки процессов.

Фактическая схема задаётся committed SQLx migrations в `backend/migrations/*.sql` и применяется backend при старте через runtime `sqlx::migrate::Migrator`; тот же набор использует `cicd-migrate`. `backend/src/store.rs` остаётся историческим baseline-источником для `0001_bootstrap_v1.sql`, но новые изменения схемы должны идти только отдельными immutable migration files.

### ER-диаграмма (логическая)

```
projects (1) ──── (N) pipelines (1) ──── (N) stages (1) ──── (N) jobs (1) ──── (N) execution_attempts (1) ──── (N) job_logs
   │                    ├── (1) pipeline_plans
   │                    │
                                                                                                   └──── (N) job_leases
   │                    │                    │                    │
   │ UUID PK            │ UUID PK            │ UUID PK            │ UUID PK
   │ repo/name UNIQUE   │ project_id FK      │ pipeline_id FK     │ stage_id FK
   │                    │ status CHECK       │ position UNIQUE    │ status CHECK
   │                    │                    │ status CHECK       │
   │                    │                    │                    │ BIGSERIAL PK
   └── CASCADE          └── CASCADE          └── CASCADE          └── CASCADE             └── CASCADE
   │                    │
   └── (N) pipeline_triggers ────────────────┘
        UUID PK, UNIQUE(project_id, source, idempotency_key)

repositories (1) ──── (N) pull_requests (по repository_name)
   │
   │ UUID PK, name UNIQUE
```

Legacy foreign keys сохраняют CASCADE, но admission и database trigger запрещают
удаление CI-конфигурации с execution/deployment history или managed binding.
Это не операция каскадного удаления пользовательской истории.

### Пространство и каталог репозиториев

`forge_space_catalog.group_id` связывает пространство Admin с `git_groups`.
`repository_catalog.id` — публичная stable repository identity; hosted storage
не зависит от публичного имени. Migration 0123 удаляет repository_aliases,
переименовывает trigger создания каталога и вводит уникальность unbound slug.
`forge_repository_public_id` разрешает единственное имя из group/slug либо
unbound slug. Metadata admission и Git используют один lookup; storage и
исторические связи не переименовываются. PR использует `repository_id`, сохраняя прежние
номера и legacy names. `projects.repository_id` связывает CI-конфигурацию ровно
с одним репозиторием; один репозиторий допускает несколько конфигураций.

`forge_space_catalog` хранит подтверждённые Admin метаданные, состояние и
ревизию по паре `(registry_instance_id, space_id)`. `group_id` указывает на
единственную Git-группу пространства, если она подключена. Tracker хранит
отношения проектов и задач с пространствами. Записанный в рабочем окружении
`tracker_project_id` сохраняет его выбранный проект.

Миграция `0122` сверяет прежние привязки с подтверждённой проекцией и квитанцией
владельца. Она сохраняет исходные записи как события `space.group_binding_retired`
в `audit_log` и удаляет прежнюю таблицу привязок. Условия перехода описаны в
[ADR 0049](adr/0049-current-space-git-group.md).

`delivery_configuration_operations` хранит immutable payload/actor/readback
атомарного create. `repository_push_configs` хранит nullable конфигурацию
автозапуска с проверкой принадлежности репозиторию. `repository_push_operations`
сохраняет оригинальный выбор для hook key, включая отключённый автозапуск.
Повтор hook не выбирает новую конфигурацию после изменения policy.

Имена конфигураций уникальны внутри репозитория; unbound legacy names имеют
отдельную уникальность. Historical migration checksums не переписываются.

---

## 0.1 repositories

Реестр bare Git-репозиториев (Git-хостинг). Полное описание — `docs/GIT_HOSTING.md`.

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| id | UUID PK | нет | `gen_random_uuid()` | Идентификатор |
| name | TEXT UNIQUE | нет | — | Имя репозитория (совпадает с именем bare-репо в `CICD_GIT_ROOT`) |
| visibility | TEXT CHECK | нет | `private` | `private` или `public`; public разрешает Smart HTTP fetch/clone без token, push не разрешает |
| created_at | TIMESTAMPTZ | нет | `now()` | Время создания |


Protected branch lookup при PR merge вычисляет `COALESCE(BOOL_OR(...), false)`: repository без связанного CI-проекта даёт unprotected policy вместо SQL NULL. Миграции и схема не меняются; правила protected target описаны в [API.md](API.md).

## 0.1a releases

Метаданные релиза поверх существующего Git tag. Удаление release не удаляет Git tag.

| Колонка | Тип | Nullable | Описание |
|---|---|---|---|
| id | UUID PK | нет | Идентификатор релиза |
| repository_name + tag_name | TEXT | нет | Уникальная пара репозитория и Git tag |
| name / description | TEXT | нет | Публичное название и release notes |
| prerelease | BOOLEAN | нет | Маркер предрелиза |
| created_by / created_at | TEXT / TIMESTAMPTZ | да / нет | Аудит автора и времени |

## 0.1b test_reports

Нормализованные агрегаты JUnit XML: один или больше suite на job. Сырые XML-артефакты остаются в artifact storage; таблица содержит только безопасные сводные счётчики.

| Колонка | Тип | Описание |
|---|---|---|
| job_id | UUID FK | Job-владелец, `ON DELETE CASCADE` |
| suite_name | TEXT | Имя `<testsuite>` |
| tests_total / tests_passed / tests_failed / tests_skipped | INTEGER | Итоги suite |
| duration_ms | INTEGER NULL | Время из JUnit `time` (секунды → миллисекунды) |


## Снимки архитектуры

Миграция 0128 создаёт `architecture_scans`, `architecture_scan_inputs` и
`architecture_snapshots`. Запросы хранят порядок создания и ключ повтора в
границах проекта и пользователя. Входы фиксируют UUID репозиториев, Git SHA
и связь со штатным pipeline. Источник его плана обозначен `architecture_scan`.
Опубликованный снимок содержит отчёты всех выбранных репозиториев, хеш и время
публикации. Поиск текущего снимка выбирает последний успешно опубликованный
запрос по порядку создания. [Решение о хранении](adr/0051-project-architecture-snapshots.md).

## Durable merge attempts

Миграция `0102_pull_request_merge_attempts.sql` добавляет
`pull_request_merge_attempts`: UUID попытки, FK PR/repository с RESTRICT,
исходные source/target refs и OID, подготовленный merge OID,
`prepared|confirmed|rejected`, created/completed timestamps.
Частичный UNIQUE по PR для `state <> 'rejected'` допускает только одну
неотклонённую попытку. Исторические миграции не переписываются.

Intent коммитится до Git publication. PR status и `confirmed` коммитятся вместе.
Только определённый native reject до publication переводит attempt в `rejected`.
Unknown сохраняет `prepared`, включая неизменные, удалённые или изменённые refs.
FK RESTRICT сохраняет evidence; очистка журнала не является обычным retry.

[ADR-0038](adr/0038-durable-pull-merge-recovery.md) определяет locks, recovery,
границы совместимости и migration/rollback gate.

## 0.2 pull_requests

Pull requests между ветками bare-репозитория (создание, merge через `git merge-tree`, close/reopen).

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| id | UUID PK | нет | `gen_random_uuid()` | Идентификатор |
| repository_name | TEXT | нет | — | Репозиторий (FK по имени на `repositories.name` логически) |
| number | INTEGER | нет | — | Порядковый номер PR в рамках репозитория |
| title | TEXT | нет | — | Заголовок |
| description | TEXT | нет | `''` | Описание |
| source_branch | TEXT | нет | — | Ветка-источник |
| target_branch | TEXT | нет | — | Ветка-приёмник |
| status | TEXT CHECK | нет | `'open'` | `open` / `merged` / `closed` |
| created_by | TEXT | нет | `''` | Автор |
| created_at / updated_at | TIMESTAMPTZ | нет | `now()` | Timestamps |
| merged_at | TIMESTAMPTZ | да | NULL | Время merge |
| merge_commit_sha | TEXT | да | NULL | SHA merge-коммита |

`UNIQUE(repository_name, number)`.

---

## 1. projects

Таблица проектов-репозиториев.

```
                        Table "public.projects"
     Column      |           Type           | Nullable |      Default
-----------------+--------------------------+----------+-------------------
 id              | uuid                     | not null |
 name            | text                     | not null |
 repository_url  | text                     | not null |
 default_branch  | text                     | not null | 'main'
 created_at      | timestamp with time zone | not null | now()
Indexes:
    "projects_pkey" PRIMARY KEY, btree (id)
    "projects_name_key" UNIQUE CONSTRAINT, btree (name)
Referenced by:
    TABLE "pipelines" CONSTRAINT pipelines_project_id_fkey
        FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE
    TABLE "pipeline_triggers" CONSTRAINT pipeline_triggers_project_id_fkey
        FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE
```

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| `id` | UUID | NOT NULL | — | Первичный ключ, генерируется `Uuid::new_v4()` |
| `name` | TEXT | NOT NULL | — | Уникальное имя проекта |
| `repository_url` | TEXT | NOT NULL | — | URL Git-репозитория |
| `default_branch` | TEXT | NOT NULL | `'main'` | Ветка по умолчанию |
| `protected_branches` | TEXT[] | NOT NULL | `'{}'` | Ветки, для которых PR merge gate требует successful pipeline на head |
| `created_at` | TIMESTAMPTZ | NOT NULL | `now()` | Время создания |

**Индексы:**
- `projects_pkey` — PRIMARY KEY (id)
- `projects_name_key` — UNIQUE (name)

**External keys:** нет.

**Referenced by:** `pipelines.project_id` → `projects.id` ON DELETE CASCADE.

---

## 2. pipelines

Таблица запусков пайплайнов.

```
                       Table "public.pipelines"
    Column    |           Type           | Nullable |      Default
--------------+--------------------------+----------+-------------------
 id           | uuid                     | not null |
 project_id   | uuid                     | not null |
 git_ref      | text                     | not null |
 status       | text                     | not null |
 created_at   | timestamp with time zone | not null | now()
 started_at   | timestamp with time zone |          |
 finished_at  | timestamp with time zone |          |
Indexes:
    "pipelines_pkey" PRIMARY KEY, btree (id)
Check constraints:
    "pipelines_status_check" CHECK (status IN ('queued','running','success','failed','canceled'))
Foreign-key constraints:
    "pipelines_project_id_fkey" FOREIGN KEY (project_id)
        REFERENCES projects(id) ON DELETE CASCADE
Referenced by:
    TABLE "stages" CONSTRAINT stages_pipeline_id_fkey
        FOREIGN KEY (pipeline_id) REFERENCES pipelines(id) ON DELETE CASCADE
```

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| `id` | UUID | NOT NULL | — | Первичный ключ, `Uuid::new_v4()` |
| `project_id` | UUID | NOT NULL | — | FK → `projects.id`, CASCADE |
| `git_ref` | TEXT | NOT NULL | — | Git-реф (ветка, тег, SHA) |
| `commit_sha` | TEXT | NULL | — | Best-effort resolved commit SHA для merge gate и CI env |
| `status` | TEXT | NOT NULL | — | Статус: `queued` / `running` / `success` / `failed` / `canceled` |
| `variables` | JSONB | NOT NULL | `{}` | Значения ручного запуска; runner проецирует только в `CICD_VAR_<UPPER_SNAKE_KEY>` |
| `created_at` | TIMESTAMPTZ | NOT NULL | `now()` | Время создания |
| `started_at` | TIMESTAMPTZ | NULL | — | Время начала выполнения (при `running`) |
| `finished_at` | TIMESTAMPTZ | NULL | — | Время завершения (терминальный статус) |
| `terminal_event_seq` | BIGINT | NOT NULL | `0` | Сохранённый исторический счётчик; CHECK `>= 0`, migration 38 |

**CHECK constraint:** `status IN ('queued','running','success','failed','canceled')`.

**Индексы:**
- `pipelines_pkey` — PRIMARY KEY (id)
- `idx_pipelines_project_id` — lookup по project для `list_pipelines`.

**FK:** `project_id` → `projects(id)` ON DELETE CASCADE.

**Referenced by:** `stages.pipeline_id` → `pipelines(id)` ON DELETE CASCADE; `pipeline_triggers.pipeline_id` → `pipelines(id)` ON DELETE CASCADE; `pipeline_plans.pipeline_id` → `pipelines(id)` ON DELETE CASCADE.

### Совместимость с историческим messaging outbox

Migration 38 сохраняет точные bytes уже применённого дополнения схемы:
`pipelines.terminal_event_seq` и optional `messaging_outbox`. Существующие
pipeline API/DTO не получают новых полей; publisher/subscriber и изменение
Base pin в восстановление каталога не входят. Сохранённые сообщения и значения
счётчика не переписываются и не публикуются при replay migrations.

`messaging_outbox`: UUID `id`, `source`, UUID `event_id`, `subject`, BYTEA
`payload` (до 65536 bytes), BYTEA `fingerprint` (32 bytes), неотрицательные
`infrastructure_attempts`, `next_attempt_at`, nullable `lease_token`/`lease_until`,
`published_at`, `stream`/`stream_sequence`, `failed_at`/`last_error_code`,
`created_at`. UNIQUE `(source,event_id)`; partial index `messaging_outbox_due`
по `(subject,next_attempt_at,created_at)` для непубликованных и не failed строк.
Эта таблица сохраняет историческую схему и сама не включает доставку сообщений.

---

## 2.1 pipeline_triggers

Таблица идемпотентности запусков pipeline. Она не является общим хранилищем всех HTTP idempotency responses; текущий MVP закрывает manual/API trigger и internal Git push replay.

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| `id` | UUID | NOT NULL | — | Первичный ключ |
| `project_id` | UUID | NOT NULL | — | FK → `projects.id`, CASCADE |
| `source` | TEXT | NOT NULL | — | Источник ключа: `api`, `git-push` |
| `idempotency_key` | TEXT | NOT NULL | — | UUID из `Idempotency-Key` для API либо stable hash для Git push event |
| `request_fingerprint` | TEXT | NOT NULL | — | SHA-256 нормализованных `git_ref` и `variables` |
| `pipeline_id` | UUID | NOT NULL | — | FK → созданный `pipelines.id`, CASCADE |
| `created_at` | TIMESTAMPTZ | NOT NULL | `now()` | Время первой обработки ключа |

**UNIQUE constraint:** `(project_id, source, idempotency_key)` — один observable pipeline на один retry key.

**Индексы:**
- `pipeline_triggers_pkey` — PRIMARY KEY (id)
- `pipeline_triggers_project_id_source_idempotency_key_key` — UNIQUE `(project_id, source, idempotency_key)`
- `idx_pipeline_triggers_pipeline` — lookup trigger record по pipeline.
- `idx_pipeline_triggers_project_created` — аудит/диагностика replay по project.

**Поведение:** повтор с тем же key и fingerprint возвращает исходный pipeline; тот же key с другим fingerprint отклоняется `409`.

---

## 2.2 pipeline_plans

Неизменяемый snapshot execution plan. Новые запуски используют только
`v1-dag` из полного рецепта .forge-ci.yml version 1 либо явного рецепта
владельца операции. Поля `commands`, `needs`, `manual` и рёбра графа
сохраняются в плане. Схема допускает исходные значения старых строк до
отдельной миграции заполненной истории. Рабочий parser их не исполняет.

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| `pipeline_id` | UUID | NOT NULL | — | Primary key и FK → `pipelines.id`, CASCADE |
| `config_source` | TEXT | NOT NULL | — | `repository` или `development_workspace` для новых записей. Прежние значения подлежат миграции |
| `parser_version` | TEXT | NOT NULL | — | `forge-dsl/1.0.0` для новых записей |
| `git_ref` | TEXT | NOT NULL | — | Исходный ref trigger-а |
| `resolved_commit_sha` | TEXT | NULL | — | Best-effort immutable commit SHA, если ref удалось разрешить |
| `config_sha256` | TEXT | NOT NULL | — | SHA-256 исходного рецепта |
| `plan_sha256` | TEXT | NOT NULL | — | SHA-256 normalised JSON plan |
| `raw_config` | TEXT | NOT NULL | — | Raw YAML, из которого построен snapshot |
| `plan` | JSONB | NOT NULL | — | Normalised plan: stages, jobs, node keys, `needs` и dependency edges |
| `created_at` | TIMESTAMPTZ | NOT NULL | `now()` | Время фиксации snapshot |

**Индексы:**
- `pipeline_plans_pkey` — PRIMARY KEY (`pipeline_id`)
- `idx_pipeline_plans_plan_sha256` — диагностика одинаковых normalised plans.

**Immutability:** trigger `trg_pipeline_plans_no_update` запрещает `UPDATE` строк. Удаление возможно только вместе с parent `pipelines` по текущей CASCADE-модели проекта.

---

## 3. stages

Таблица стадий пайплайна (упорядоченные шаги: build, test, deploy).

```
                        Table "public.stages"
    Column    |           Type           | Nullable |      Default
--------------+--------------------------+----------+-------------------
 id           | uuid                     | not null |
 pipeline_id  | uuid                     | not null |
 name         | text                     | not null |
 position     | integer                  | not null |
 status       | text                     | not null |
Indexes:
    "stages_pkey" PRIMARY KEY, btree (id)
    "stages_pipeline_id_position_key" UNIQUE CONSTRAINT, btree (pipeline_id, position)
Check constraints:
    "stages_status_check" CHECK (status IN ('queued','running','success','failed','canceled'))
Foreign-key constraints:
    "stages_pipeline_id_fkey" FOREIGN KEY (pipeline_id)
        REFERENCES pipelines(id) ON DELETE CASCADE
Referenced by:
    TABLE "jobs" CONSTRAINT jobs_stage_id_fkey
        FOREIGN KEY (stage_id) REFERENCES stages(id) ON DELETE CASCADE
```

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| `id` | UUID | NOT NULL | — | Первичный ключ, `Uuid::new_v4()` |
| `pipeline_id` | UUID | NOT NULL | — | FK → `pipelines.id`, CASCADE |
| `name` | TEXT | NOT NULL | — | Название стадии (e.g. `build`, `test`, `deploy`) |
| `position` | INTEGER | NOT NULL | — | Порядок выполнения (0, 1, 2, ...) |
| `status` | TEXT | NOT NULL | — | Агрегированный статус из jobs |

**CHECK constraint:** `status IN ('queued','running','success','failed','canceled')`.

**UNIQUE constraint:** `(pipeline_id, position)` — позиция уникальна в рамках пайплайна.

**Индексы:**
- `stages_pkey` — PRIMARY KEY (id)
- `stages_pipeline_id_position_key` — UNIQUE (pipeline_id, position)
- `idx_stages_pipeline_id` — lookup stages внутри pipeline для `pipeline_detail`.

**FK:** `pipeline_id` → `pipelines(id)` ON DELETE CASCADE.

**Referenced by:** `jobs.stage_id` → `stages(id)` ON DELETE CASCADE.

---

## 4. jobs

Таблица задач внутри стадии.

```
                          Table "public.jobs"
    Column    |           Type           | Nullable |      Default
--------------+--------------------------+----------+-------------------
 id           | uuid                     | not null |
 stage_id     | uuid                     | not null |
 name         | text                     | not null |
 image        | text                     | not null |
 command      | text                     | not null |
 required_tags | text[]                  | not null | '{}'
 required_secrets | text[]               | not null | '{}'
 artifact_paths | text[]                 | not null | '{}'
 position     | integer                  | not null |
 status       | text                     | not null |
 timeout_seconds | integer               |          |
 allow_failure | boolean                | not null | false
 manual       | boolean                  | not null | false
 started_at   | timestamp with time zone |          |
 finished_at  | timestamp with time zone |          |
Indexes:
    "jobs_pkey" PRIMARY KEY, btree (id)
    "jobs_stage_id_position_key" UNIQUE CONSTRAINT, btree (stage_id, position)
Check constraints:
    "jobs_status_check" CHECK (status IN ('queued','running','success','failed','canceled'))
Foreign-key constraints:
    "jobs_stage_id_fkey" FOREIGN KEY (stage_id)
        REFERENCES stages(id) ON DELETE CASCADE
Referenced by:
    TABLE "execution_attempts" CONSTRAINT execution_attempts_job_id_fkey
        FOREIGN KEY (job_id) REFERENCES jobs(id) ON DELETE CASCADE
    TABLE "job_logs" CONSTRAINT job_logs_job_id_fkey
        FOREIGN KEY (job_id) REFERENCES jobs(id) ON DELETE CASCADE
```

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| `id` | UUID | NOT NULL | — | Первичный ключ, `Uuid::new_v4()` |
| `stage_id` | UUID | NOT NULL | — | FK → `stages.id`, CASCADE |
| `name` | TEXT | NOT NULL | — | Название задачи (e.g. `checkout`, `unit-tests`, `deploy`) |
| `image` | TEXT | NOT NULL | — | Docker-образ для выполнения (e.g. `rust:1.86`, `alpine:3.21`) |
| `command` | TEXT | NOT NULL | — | Команда выполнения (e.g. `cargo test`, `git fetch --all`) |
| `required_tags` | TEXT[] | NOT NULL | `'{}'` | Нормализованные placement tags из v1 `defaults.tags` / `jobs.*.tags`; legacy jobs остаются untagged |
| `required_secrets` | TEXT[] | NOT NULL | `'{}'` | Нормализованные имена project secrets из v1 `jobs.*.secrets`; используются embedded/external runner secret injection allow-list |
| `artifact_paths` | TEXT[] | NOT NULL | `'{}'` | Нормализованные относительные file paths из v1 `jobs.*.artifacts.paths`; embedded/external runner собирает только их как declared artifacts |
| `position` | INTEGER | NOT NULL | — | Порядок выполнения внутри стадии |
| `status` | TEXT | NOT NULL | — | Статус: `queued` / `running` / `success` / `failed` / `canceled` |
| `timeout_seconds` | INTEGER | NULL | — | Optional timeout из `.forge-ci.yml` |
| `allow_failure` | BOOLEAN | NOT NULL | `false` | Failed job не валит stage/pipeline, если true |
| `manual` | BOOLEAN | NOT NULL | `false` | Manual job ожидает `POST /jobs/{job_id}/start` |
| `started_at` | TIMESTAMPTZ | NULL | — | Время начала (при переходе в `running`) |
| `finished_at` | TIMESTAMPTZ | NULL | — | Время завершения (терминальный статус) |

**CHECK constraint:** `status IN ('queued','running','success','failed','canceled')`.

**UNIQUE constraint:** `(stage_id, position)` — позиция уникальна в рамках стадии.

**Индексы:**
- `jobs_pkey` — PRIMARY KEY (id)
- `jobs_stage_id_position_key` — UNIQUE (stage_id, position)
- `idx_jobs_stage_id` — lookup jobs внутри stage для `pipeline_detail`.
- `idx_jobs_required_tags_gin` — GIN index для диагностики и будущих placement-запросов по tags.
- `idx_jobs_required_secrets_gin` — GIN index для диагностики и lease-scoped secret lookup по declared names.

**FK:** `stage_id` → `stages(id)` ON DELETE CASCADE.

**Referenced by:** `execution_attempts.job_id`, `job_queue.job_id`, `job_leases.job_id` и совместимый `job_logs.job_id` → `jobs(id)` ON DELETE CASCADE.

---

## 5. execution_attempts

Неизменяемая история запусков логической job. Каждая job получает `attempt_no = 1` при создании pipeline; retry job/pipeline добавляет новую attempt и не удаляет логи предыдущих attempts.

```
                       Table "public.execution_attempts"
    Column     |           Type           | Nullable |      Default
---------------+--------------------------+----------+-------------------
 id            | uuid                     | not null |
 job_id        | uuid                     | not null |
 attempt_no    | integer                  | not null |
 status        | text                     | not null |
 trigger       | text                     | not null | 'initial'
 exit_code     | integer                  |          |
 error_tail    | text                     |          |
 created_at    | timestamp with time zone | not null | now()
 started_at    | timestamp with time zone |          |
 finished_at   | timestamp with time zone |          |
Indexes:
    "execution_attempts_pkey" PRIMARY KEY, btree (id)
    "execution_attempts_job_id_attempt_no_key" UNIQUE CONSTRAINT, btree (job_id, attempt_no)
    "idx_execution_attempts_job" btree (job_id, attempt_no DESC)
    "idx_execution_attempts_active_job" UNIQUE, btree (job_id) WHERE status IN ('queued','running')
Foreign-key constraints:
    "execution_attempts_job_id_fkey" FOREIGN KEY (job_id)
        REFERENCES jobs(id) ON DELETE CASCADE
```

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| `id` | UUID | NOT NULL | — | Первичный ключ |
| `job_id` | UUID | NOT NULL | — | FK → `jobs.id`, CASCADE |
| `attempt_no` | INTEGER | NOT NULL | — | Номер попытки внутри job, начиная с 1 |
| `status` | TEXT | NOT NULL | — | `queued` / `running` / `success` / `failed` / `canceled` |
| `trigger` | TEXT | NOT NULL | `'initial'` | Источник попытки: `initial`, `job_retry`, `pipeline_retry`, `runner`, `manual_status`, `compat` |
| `exit_code` | INTEGER | NULL | — | Код завершения процесса embedded runner, если известен |
| `error_tail` | TEXT | NULL | — | Краткий terminal diagnostic для failed/timeout |
| `created_at` | TIMESTAMPTZ | NOT NULL | `now()` | Время создания attempt |
| `started_at` | TIMESTAMPTZ | NULL | — | Время перехода attempt в `running` |
| `finished_at` | TIMESTAMPTZ | NULL | — | Время terminal result |

**Referenced by:** `job_logs.attempt_id`, `artifacts.attempt_id`, `job_queue.attempt_id`, `job_leases.attempt_id`.

## 5.1 job_queue

Durable dispatch ledger для current queued attempts. Trigger/retry/manual start создают row на non-manual queued attempt и копируют `jobs.required_tags`; embedded supervisor выбирает только untagged row, external `work:poll` выбирает compatible row через `FOR UPDATE SKIP LOCKED` с правилом `job_queue.required_tags ⊆ runner.tags` и current `shell` executor compatibility по `runners.capabilities.executorKinds`, создаёт `job_leases` и переводит row в `leased`; ack timeout у unacknowledged external lease возвращает row/job/attempt в `queued` с новой claim generation при следующем poll; queue timeout после `CICD_RUNNER_QUEUE_TIMEOUT_SECONDS` завершает только dispatch-eligible row без compatible embedded/protocol execution path с diagnostic `no compatible runner before queue timeout`; terminal/cancel/lease expiry закрывают row в `completed` или `canceled`. Миграция `0022_runner_work_notifications.sql` добавляет PostgreSQL `pg_notify('runner_work_available', pipeline_id)` на queued `job_queue` rows и unblock-события `jobs.status/manual`, а серверный `PgListener` переводит это в process-local wakeup для long-poll runner-ов.

Для `forge:image-publish` выдача задачи и сверка времени ожидания сопоставляют
`runners.capabilities.imagePublishRegistryPrefix` с репозиторием публикации из
закреплённого `pipeline_plans.plan`. Совпадение должно заканчиваться на границе
сегмента. Формат таблиц не меняется.

External claim выполняется в транзакции `SERIALIZABLE`: проверка активных lease
по проекту и создание нового lease должны наблюдать одну сериализуемую историю
при конкурентных poll разных runner-ов. Конфликт PostgreSQL `40001` повторяется
с новым lease token до восьми попыток; при исчерпании poll возвращает `204`,
чтобы runner повторил запрос без выдачи работы сверх `projects.max_running_jobs`.

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| `id` | UUID | NOT NULL | — | PK queue item |
| `job_id` | UUID | NOT NULL | — | FK → `jobs.id`, CASCADE |
| `attempt_id` | UUID | NOT NULL | — | FK → `execution_attempts.id`, CASCADE; unique |
| `pipeline_id` | UUID | NOT NULL | — | FK → `pipelines.id`, CASCADE |
| `stage_id` | UUID | NOT NULL | — | FK → `stages.id`, CASCADE |
| `state` | TEXT | NOT NULL | `queued` | `queued` / `leased` / `completed` / `canceled` |
| `priority` | INTEGER | NOT NULL | `0` | Stable priority before FIFO fields |
| `not_before` | TIMESTAMPTZ | NOT NULL | `now()` | Earliest claim time |
| `required_tags` | TEXT[] | NOT NULL | `'{}'` | Нормализованные runner tags, которые должны быть subset текущих tags внешнего runner-а; copied from `jobs.required_tags` |
| `queued_at` | TIMESTAMPTZ | NOT NULL | `now()` | Enqueue timestamp |
| `leased_at` | TIMESTAMPTZ | NULL | — | Set when claim succeeds |
| `lease_id` | UUID | NULL | — | FK → `job_leases.id`, SET NULL |
| `completed_at` | TIMESTAMPTZ | NULL | — | Set for `completed`/`canceled` rows |
| `updated_at` | TIMESTAMPTZ | NOT NULL | `now()` | Last queue state update |

**CHECK constraints:** `queued` rows have no lease/completion timestamps; `leased` rows must have `leased_at` and no completion timestamp; terminal rows must have `completed_at`.

**Индексы:**
- `idx_job_queue_attempt` — UNIQUE queue row на attempt.
- `idx_job_queue_open_job` — UNIQUE open row на job при `state IN ('queued','leased')`.
- `idx_job_queue_lease` — UNIQUE non-null `lease_id`.
- `idx_job_queue_ready` — dispatch scan `(priority DESC, not_before, queued_at, id)` for `state='queued'`.
- `idx_job_queue_required_tags_gin` — GIN index для tag containment matching.
- `idx_job_queue_pipeline_state`, `idx_job_queue_stage_state` — cleanup/status lookups.

**DB notifications:** channel `runner_work_available` является ускорителем, не источником истины. После любого wakeup runner всё равно повторяет durable claim через `job_queue` + `SKIP LOCKED`; потерянный `NOTIFY` приводит только к ожиданию следующего poll timeout, а не к потере работы.

**Проектный допуск внешнего раннера.** `external_runner_dispatch_grants` хранит
одну запись на пару `runner_id, project_id` и три вида разрешения. Поле
`allow_commands` включает обычные команды, `publish_repositories` содержит
точные OCI-репозитории, `helm_environments` содержит UUID целевых сред. Выдача и
диагностика очереди используют общий `forge_external_runner_allows_job` и связь
с `pipelines.project_id`. Выдача держит `FOR SHARE` на записи допуска до commit.
Удаление допуска сохраняет регистрацию, допуски остальных проектов и историю в `job_leases`.

## 5.2 job_leases

Durable ledger владения execution attempt. Текущий MVP использует таблицу для embedded runner и external runner protocol: claim одним SQL statement переводит compatible `job_queue` row в `leased`, `jobs` и `execution_attempts` в `running`, создаёт active lease и фиксирует generation/expiry. Embedded runner закрывает lease при terminal result/cancel, reconciler закрывает expired/missing owner, а external protocol дополнительно хранит hash lease token, ack deadline, ack/renew state и protocol version, плюс проверяет current `shell` executor compatibility перед claim. Unacknowledged external lease после `ack_deadline` закрывается как `expired` delivery, а текущая queue row/attempt возвращается в `queued` для следующей generation. `forge-runner` уже работает как отдельный shell process поверх этой модели, получает declared secrets, держит active-lease heartbeat и загружает declared artifact files через lease-scoped endpoint; stale-runner reconciliation не переводит runner в `offline`, пока за ним есть unexpired active lease. Production chunked artifact sessions, protected tag/pool policy, advanced capability matching, sandbox и расширенная restart/race lost-runner suite остаются target.

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| `id` | UUID | NOT NULL | — | PK lease |
| `job_id` | UUID | NOT NULL | — | FK → `jobs.id`, CASCADE |
| `attempt_id` | UUID | NOT NULL | — | FK → `execution_attempts.id`, CASCADE |
| `runner_id` | UUID | NULL | — | FK → `runners.id`, SET NULL; embedded lease оставляет NULL, external protocol lease связывается с runner |
| `runner_name` | TEXT | NOT NULL | — | `embedded` или имя external runner-а |
| `lease_status` | TEXT | NOT NULL | `active` | `active` / `completed` / `expired` / `canceled` |
| `generation` | BIGINT | NOT NULL | — | Monotonic fencing generation внутри job |
| `lease_expires_at` | TIMESTAMPTZ | NOT NULL | — | Deadline после `timeout_seconds + 60s`, используется reconciler |
| `acquired_at` | TIMESTAMPTZ | NOT NULL | `now()` | Время выдачи lease |
| `last_renewed_at` | TIMESTAMPTZ | NOT NULL | `now()` | Current embedded runner не renew-ит, поле оставлено для protocol evolution |
| `completed_at` | TIMESTAMPTZ | NULL | — | Время закрытия lease |
| `terminal_status` | TEXT | NULL | — | Итог attempt: `success` / `failed` / `canceled` |
| `error_tail` | TEXT | NULL | — | Краткая причина failed/expired/canceled |
| `lease_token_hash` | TEXT | NULL | — | SHA-256 hash opaque lease token для external runner protocol |
| `ack_deadline` | TIMESTAMPTZ | NULL | — | Deadline подтверждения lease external runner-ом |
| `acknowledged_at` | TIMESTAMPTZ | NULL | — | Время успешного ack |
| `cancel_requested_at` | TIMESTAMPTZ | NULL | — | Сохранённый запрос остановки исполнения. Embedded runner подтверждает итог в `completion_received_at` после остановки или проверки отсутствия запуска. |
| `embedded_dispatch` | TEXT | NULL | — | `pending` до допуска, затем `docker`, `image-build`, `kubernetes` или `host`. NULL у внешних и исторических leases. |
| `host_process` | JSONB | NULL | — | Идентичность группы Linux для локального режима `host`. Включает boot ID, PID namespace и PGID. |
| `runner_protocol_version` | INTEGER | NULL | — | Версия runner protocol, выдавшего lease |

**CHECK constraints:** active lease не имеет `completed_at`/`terminal_status`; terminal lease обязан иметь `completed_at`.

**Индексы:**
- `idx_job_leases_active_job` — UNIQUE active lease на job.
- `idx_job_leases_attempt` — lookup leases по attempt.
- `idx_job_leases_active_expiry` — due scan reconciler-а.
- `idx_job_leases_runner_active` — lookup активных leases runner-а.
- `idx_job_leases_active_token_hash` — lookup active lease по hash lease token.
- `idx_job_leases_ack_deadline` — due scan unacked active leases.

## 6. job_logs

Журнал выполнения пополняется построчно. Каждая запись принадлежит попытке `attempt_id`. `GET /jobs/{job_id}/logs/page` читает текущую или последнюю попытку, `GET /jobs/{job_id}/attempts/{attempt_id}/logs/page` читает указанную. Оба маршрута поддерживают курсоры и поиск по сообщению.

```
                       Table "public.job_logs"
    Column    |           Type           | Nullable |      Default
--------------+--------------------------+----------+-------------------
 id           | bigint                   | not null | nextval(...)
 job_id       | uuid                     | not null |
 attempt_id   | uuid                     | not null |
 sequence     | integer                  | not null |
 message      | text                     | not null |
 created_at   | timestamp with time zone | not null | now()
Indexes:
    "job_logs_pkey" PRIMARY KEY, btree (id)
    "idx_job_logs_attempt_sequence" UNIQUE, btree (attempt_id, sequence)
    "idx_job_logs_job_id" btree (job_id)
Foreign-key constraints:
    "job_logs_job_id_fkey" FOREIGN KEY (job_id)
        REFERENCES jobs(id) ON DELETE CASCADE
    "job_logs_attempt_id_fkey" FOREIGN KEY (attempt_id)
        REFERENCES execution_attempts(id) ON DELETE CASCADE
```

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| `id` | BIGSERIAL | NOT NULL | `nextval(...)` | Автоинкрементный PK |
| `job_id` | UUID | NOT NULL | — | FK → `jobs.id`, CASCADE |
| `attempt_id` | UUID | NOT NULL | — | FK → `execution_attempts.id`, CASCADE |
| `sequence` | INTEGER | NOT NULL | — | Порядковый номер лога в рамках attempt |
| `message` | TEXT | NOT NULL | — | Текстовая строка лога |
| `created_at` | TIMESTAMPTZ | NOT NULL | `now()` | Время записи |

**UNIQUE constraint:** `(attempt_id, sequence)` — последовательность уникальна в рамках attempt. Application append сериализуется advisory lock-ом по `attempt_id`.

**Индексы:**
- `job_logs_pkey` — PRIMARY KEY (id)
- `idx_job_logs_attempt_sequence` — UNIQUE (attempt_id, sequence)
- `idx_job_logs_job_id` — lookup по job для совместимых API.

**FK:** `job_id` → `jobs(id)` ON DELETE CASCADE; `attempt_id` → `execution_attempts(id)` ON DELETE CASCADE.

---

## 7. Status state machine

Все статусные таблицы (`pipelines`, `stages`, `jobs`) используют один набор значений:

```
 queued ──→ running ──→ success (terminal)
   │           │
   │           ├──→ failed   (terminal)
   │           │
   └──→ canceled (terminal)
                │
   running ────┘
```

**Transition rules** (реализовано в `domain.rs`, `JobStatus::transition_to()`):

| From | To | Результат |
|---|---|---|
| `queued` | `running` | ✅ Ok |
| `queued` | `canceled` | ✅ Ok |
| `queued` | `success` | ❌ InvalidTransition |
| `queued` | `failed` | ❌ InvalidTransition |
| `running` | `success` | ✅ Ok |
| `running` | `failed` | ✅ Ok |
| `running` | `canceled` | ✅ Ok |
| `success` | * | ❌ TerminalStatus |
| `failed` | * | ❌ TerminalStatus |
| `canceled` | * | ❌ TerminalStatus |

**Агрегация статусов** (job → stage → pipeline):

| Условие | Результат |
|---|---|
| Любой потомок `failed` | `failed` |
| Все потомки `success` | `success` |
| Любой потомок `running` | `running` |
| Любой потомок `canceled` | `canceled` |
| Иначе | `queued` |

---

## 8. Планирование pipeline

`POST /projects/{id}/pipelines` читает обязательный рецепт по выбранному
commit. При отказе pipeline и jobs не создаются. Принятый pipeline получает
snapshot и задачи `queued` одной транзакцией. Для ручного job
`manual: true` удерживает возможность claim до явного запуска.

После миграции `0121` в `pipeline_plans` хранится один исполняемый формат
`v1-dag` версии 1. Прежние snapshots перенесены в audit event
`pipeline.plan_retired` как исходное доказательство. Эта запись сохраняет
рецепт, parser version, хеши и ссылку на коммит. Принятые триггеры, результаты,
логи и артефакты остаются связаны с прежними UUID. Восстановление очереди,
публикация jobs и выдача lease требуют сохранённый исполняемый план.
Порядок cutover описан в [ADR-0048](adr/0048-current-pipeline-plans.md).

---

## 9. Platform tables (MVP)

Platform tables создаются и расширяются через `backend/migrations/*.sql`; `0001_bootstrap_v1.sql` содержит исторический baseline, последующие файлы добавляют auth, outbox, execution gaps, project memberships, execution attempts/queue/leases и pipeline plan snapshots.

### 9.1 runners

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| `id` | UUID | NOT NULL | — | PK |
| `name` | TEXT | NOT NULL | — | UNIQUE, имя runner |
| `tags` | TEXT[] | NOT NULL | `'{}'` | Теги для фильтрации |
| `status` | TEXT | NOT NULL | `'offline'` | CHECK: `online`, `offline`, `paused` |
| `last_seen_at` | TIMESTAMPTZ | NULL | — | Последний heartbeat |
| `credential_hash` | TEXT | NULL | — | SHA-256 hash bearer credential, возвращаемого только один раз при register |
| `token_hint` | TEXT | NULL | — | Безопасный hint credential для UI/audit |
| `credential_expires_at` | TIMESTAMPTZ | NULL | — | Срок действия runner credential |
| `disabled_at` | TIMESTAMPTZ | NULL | — | Мягкое отключение external runner-а |
| `draining` | BOOLEAN | NOT NULL | `FALSE` | Runner не должен получать новые leases |
| `capacity_total_slots` | INTEGER | NULL | — | Заявленная общая ёмкость runner-а |
| `capacity_busy_slots` | INTEGER | NULL | — | Занятые слоты по последнему heartbeat |
| `capabilities` | JSONB | NOT NULL | `'{}'` | Capability descriptor external runner-а |
| `heartbeat_payload` | JSONB | NOT NULL | `'{}'` | Последний protocol heartbeat payload без secret values |
| `created_at` | TIMESTAMPTZ | NOT NULL | `now()` | Время регистрации |

Ручная инвентарная регистрация через `POST /runners` использует defaults:
`status='offline'`, `last_seen_at=NULL`. Статус online означает полученный
heartbeat, а не сам факт создания записи.

Runtime maintenance переводит `status='online'` в `offline`, когда `last_seen_at` старше 120 секунд и у runner-а нет unexpired active row в `job_leases`. Это сохраняет живые long-running attempts для runner-ов, которые продолжают renew/heartbeat, и не делает `last_seen_at` единственным источником истины для active execution.

### 9.2 project_secrets

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| `id` | UUID | NOT NULL | — | PK |
| `project_id` | UUID | NOT NULL | — | FK → `projects(id)` CASCADE |
| `key` | TEXT | NOT NULL | — | Имя секрета (UNIQUE per project) |
| `encrypted_value` | TEXT | NOT NULL | — | AES-256-GCM ciphertext (`v1:nonce:payload`) |
| `created_at` | TIMESTAMPTZ | NOT NULL | `now()` | — |
| `updated_at` | TIMESTAMPTZ | NOT NULL | `now()` | — |

> `UNIQUE(project_id, key)`. Ключ шифрования — `CICD_SECRETS_KEY` (base64 32 bytes). Значения не возвращаются через API.

### 9.3 artifacts

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| `id` | UUID | NOT NULL | — | PK |
| `job_id` | UUID | NOT NULL | — | FK → `jobs(id)` CASCADE |
| `attempt_id` | UUID | NULL | — | FK → `execution_attempts(id)` SET NULL; новые uploads привязаны к active/latest attempt |
| `name` | TEXT | NOT NULL | — | Имя файла |
| `storage_path` | TEXT | NOT NULL | — | Canonical path в локальной ФС внутри `CICD_ARTIFACTS_DIR`; download отвергает пути вне root |
| `content_type` | TEXT | NOT NULL | `'application/octet-stream'` | MIME |
| `sha256` | TEXT | NULL | — | SHA-256 hex для новых uploads; NULL допустим только для legacy metadata |
| `size_bytes` | BIGINT | NOT NULL | — | Размер в байтах |
| `created_at` | TIMESTAMPTZ | NOT NULL | `now()` | — |
| `expires_at` | TIMESTAMPTZ | NOT NULL | `now() + interval '30 days'` | Deadline доступности; новые uploads задают его по `CICD_ARTIFACT_RETENTION_DAYS` |
| `purged_at` | TIMESTAMPTZ | NULL | — | Время успешного physical purge локального файла retention worker-ом |

> Хранилище: `CICD_ARTIFACTS_DIR` (default `/var/lib/forge/artifacts`). Лимит — 50 MiB. Runtime не считает `storage_path` доверенным: перед чтением путь и root canonicalize-ятся, нарушение containment возвращает `404`, checksum drift для записей с `sha256` — `409`, а expired/purged artifact download — `404`. Retention worker выбирает due rows через `FOR UPDATE SKIP LOCKED`, удаляет local file и только после этого ставит `purged_at` + `artifact.purged` audit.

### 9.4 environments

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| `id` | UUID | NOT NULL | — | PK |
| `project_id` | UUID | NOT NULL | — | FK → `projects(id)` CASCADE |
| `name` | TEXT | NOT NULL | — | `UNIQUE(project_id, name)` |
| `url` | TEXT | NULL | — | URL окружения |
| `status` | TEXT | NOT NULL | `'available'` | CHECK: `available`, `stopped`, `degraded` |
| `protected` | BOOLEAN | NOT NULL | `FALSE` | Включает approval gate для deployment/rollback |
| `required_approvals` | INTEGER | NOT NULL | `0` | `0` для unprotected, `1..10` для protected |
| `created_at` | TIMESTAMPTZ | NOT NULL | `now()` | — |

### 9.5 deployments

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| `id` | UUID | NOT NULL | — | PK |
| `environment_id` | UUID | NOT NULL | — | FK → `environments(id)` CASCADE |
| `pipeline_id` | UUID | NULL | — | FK → `pipelines(id)` SET NULL |
| `rollback_of_id` | UUID | NULL | — | FK → `deployments(id)` SET NULL; исходная delivery-запись для rollback |
| `request_key` | UUID | NULL | — | Историческое поле migration 36; текущий deployment API его не принимает |
| `git_ref` | TEXT | NOT NULL | — | Деплойимый Git-реф |
| `status` | TEXT | NOT NULL | `'pending'` | CHECK: `pending`, `running`, `success`, `failed` |
| `created_at` | TIMESTAMPTZ | NOT NULL | `now()` | — |

Migration 36 задаёт unique index `deployments_environment_request_key_idx` на
`(environment_id, request_key)`. Несколько NULL сохраняют прежний create workflow;
исторические непустые ключи и записи остаются неизменными. Публикация 36/37 не
добавляет endpoint отмены deployment и не меняет права approval/rollback.

### 9.5.1 deployment_approvals

Append-only журнал решений для protected deployment. API выводит derived `approval_required`, `approval_state`, `approval_count` и `required_approvals` на deployment DTO; сами решения не обновляются задним числом.

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| `id` | UUID | NOT NULL | — | PK |
| `deployment_id` | UUID | NOT NULL | — | FK → `deployments(id)` CASCADE |
| `decision` | TEXT | NOT NULL | — | CHECK: `approved`, `rejected` |
| `actor` | TEXT | NOT NULL | — | Уникален внутри deployment |
| `comment` | TEXT | NULL | — | Optional human context |
| `created_at` | TIMESTAMPTZ | NOT NULL | `now()` | Время решения |

### 9.6 schedules

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| `id` | UUID | NOT NULL | — | PK |
| `project_id` | UUID | NOT NULL | — | FK → `projects(id)` CASCADE |
| `cron` | TEXT | NOT NULL | — | 5-полей cron-выражение |
| `git_ref` | TEXT | NOT NULL | — | Git-реф для запуска |
| `enabled` | BOOLEAN | NOT NULL | `TRUE` | Включено/выключено |
| `next_fire_at` | TIMESTAMPTZ | NULL | — | Следующий UTC fire slot; `NULL` для disabled/invalid legacy rows |
| `last_fired_at` | TIMESTAMPTZ | NULL | — | Последний успешно triggered fire slot |
| `last_fire_error` | TEXT | NULL | — | Последняя ошибка scheduler |
| `created_at` | TIMESTAMPTZ | NOT NULL | `now()` | — |

Текущий scheduler валидирует строгий 5-польный UTC cron, рассчитывает `next_fire_at`, создаёт уникальный `schedule_fires` slot и запускает pipeline через idempotency key. Schedule с `last_fire_error` не выбирается scheduler loop до явного `PATCH`, чтобы legacy/сломанные строки не блокировали due-батч. IANA timezone, DST/misfire и multi-replica lease остаются target.

### 9.6.1 schedule_fires

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| `id` | UUID | NOT NULL | — | PK |
| `schedule_id` | UUID | NOT NULL | — | FK → `schedules(id)` CASCADE |
| `project_id` | UUID | NOT NULL | — | FK → `projects(id)` CASCADE |
| `scheduled_for` | TIMESTAMPTZ | NOT NULL | — | UTC cron-slot, а не фактическое время обработки worker-ом |
| `pipeline_id` | UUID | NULL | — | FK → `pipelines(id)` SET NULL после успешного trigger |
| `status` | TEXT | NOT NULL | `'pending'` | CHECK: `pending`, `triggered`, `failed` |
| `error` | TEXT | NULL | — | Ошибка trigger-а для failed fire |
| `created_at` | TIMESTAMPTZ | NOT NULL | `now()` | — |

Ограничение `UNIQUE(schedule_id, scheduled_for)` предотвращает повторный fire одного cron-slot. Pending fire повторно обрабатывается через idempotent pipeline trigger `source='schedule'`.

### 9.7 webhooks

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| `id` | UUID | NOT NULL | — | PK |
| `project_id` | UUID | NOT NULL | — | FK → `projects(id)` CASCADE |
| `url` | TEXT | NOT NULL | — | URL приёмника |
| `events` | TEXT[] | NOT NULL | `'{}'` | Подписанные события |
| `enabled` | BOOLEAN | NOT NULL | `TRUE` | — |
| `secret` | TEXT | NULL | — | Optional HMAC signing secret для outgoing delivery |
| `created_at` | TIMESTAMPTZ | NOT NULL | `now()` | — |

Outgoing delivery создаёт `outbox_messages` на terminal pipeline events. Current MVP использует `outbox_messages` как delivery row, сохраняет попытки в `outbox_delivery_attempts` и позволяет requeue failed-доставки новой generation. Production lease/reconciliation и full dead-letter policy остаются target.

### 9.8 notification_configs

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| `id` | UUID | NOT NULL | — | PK |
| `project_id` | UUID | NOT NULL | — | FK → `projects(id)` CASCADE |
| `channel` | TEXT | NOT NULL | — | Тип канала; current delivery поддерживает `in_app` и `sse`, email/Slack остаются target adapters |
| `target` | TEXT | NOT NULL | — | Адрес назначения |
| `enabled` | BOOLEAN | NOT NULL | `TRUE` | — |
| `created_at` | TIMESTAMPTZ | NOT NULL | `now()` | — |

### 9.9 audit_log

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| `id` | BIGSERIAL | NOT NULL | — | PK |
| `action` | TEXT | NOT NULL | — | Действие (`runner.registered`, `secret.upserted`, …) |
| `resource_type` | TEXT | NOT NULL | — | Тип ресурса |
| `resource_id` | UUID | NULL | — | ID ресурса |
| `actor` | TEXT | NULL | — | Инициатор (NULL = system) |
| `created_at` | TIMESTAMPTZ | NOT NULL | `now()` | — |
| `inserted_xid` | XID8 | NOT NULL | `pg_current_xact_id()` | ID верхнеуровневой транзакции вставки для продолжения чтения |
| `inserted_epoch` | TIMESTAMPTZ | NOT NULL | `pg_postmaster_start_time()` | Запуск PostgreSQL, которому принадлежит транзакция вставки |

> Append-only. Legacy GET `/audit-log` возвращает последние 200 событий;
> `/audit-log/page` читает полный журнал со stable `created_at DESC, id DESC`,
> server pagination, exact action filter и literal search.
> Миграция 0126 задаёт накопленным записям ID `0` и запуск `-infinity` через
> метаданные PostgreSQL. При восстановлении логической копии события прежнего
> запуска входят в первую выборку и остаются доступны через курсор.

### 9.10 users

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| `id` | UUID | NOT NULL | — | PK |
| `username` | TEXT | NOT NULL | — | UNIQUE |
| `central_sub` | TEXT | NULL | — | UNIQUE partial index; immutable Central Auth subject |
| `role` | TEXT | NOT NULL | — | CHECK: `admin`, `maintainer`, `developer`, `viewer` |
| `enabled` | BOOLEAN | NOT NULL | `TRUE` | — |
| `token_version` | BIGINT | NOT NULL | `0` | Инкрементируется при refresh-token reuse detection для инвалидизации уже выданных access JWT |
| `created_at` | TIMESTAMPTZ | NOT NULL | `now()` | — |

> В платформенном режиме строка является локальной проекцией central subject для
> FK и аудита. Исторический username не используется для автоматического
> связывания. Пароли/роли остаются только для legacy-режима; human-доступ в
> центральном режиме не ограничивается локальными ролями.

### 9.11 api_tokens

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| `id` | UUID | NOT NULL | — | PK |
| `name` | TEXT | NOT NULL | — | Имя токена |
| `token_hash` | TEXT | NOT NULL | — | UNIQUE, SHA-256 хэш |
| `token_hint` | TEXT | NOT NULL | — | Подсказка (`cicd_xxxx...yyyy`) |
| `user_id` | UUID | NULL | — | FK → `users(id)` SET NULL; NULL для `principal_type='service_account'` |
| `principal_type` | TEXT | NOT NULL | `'user'` | `user` \| `service_account` (CHECK) |
| `service_account_id` | UUID | NULL | — | FK → `service_accounts(id)` CASCADE; NOT NULL при `principal_type='service_account'` |
| `project_id` | UUID | NULL | — | FK → `projects(id)` CASCADE; обязателен для новых PAT при `CICD_AUTH_SECRET`, ограничивает service-account token одним проектом |
| `scopes` | TEXT[] | NOT NULL | `ARRAY['api:read','api:write','git:read','git:write']` | Разрешённые области PAT: REST read/write и Git read/write |
| `created_at` | TIMESTAMPTZ | NOT NULL | `now()` | — |
| `last_used_at` | TIMESTAMPTZ | NULL | — | — |
| `expires_at` | TIMESTAMPTZ | NULL | — | Optional PAT expiry (`NULL` = без срока) |
| `revoked_at` | TIMESTAMPTZ | NULL | — | Soft revoke; активные списки фильтруют `revoked_at IS NULL` |

> Это legacy CI/CD PAT storage. При включённом Central Auth list/create/revoke
> endpoints закрыты: личные `pdlc_pat_...` выпускает Central Auth и ими управляет
> Admin Panel. Старые записи остаются для совместимости legacy-режима. Machine
> service-account tokens ниже сохраняют отдельный жизненный цикл; без
> `project_id` они аутентифицируются, но не получают доступ к проектам.

### 9.10a tenants

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| `id` | UUID | NOT NULL | — | PK |
| `slug` | TEXT | NOT NULL | — | UNIQUE, 1–64 `[a-z0-9-]` |
| `display_name` | TEXT | NOT NULL | — | 1–200 |
| `status` | TEXT | NOT NULL | `'active'` | `active` \| `suspended`; suspended скрывает проекты tenant из списков |
| `created_by` | UUID | NULL | — | Создатель (admin) |
| `created_at` | TIMESTAMPTZ | NOT NULL | `now()` | — |

### 9.10b tenant_memberships

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| `tenant_id` | UUID | NOT NULL | — | FK → `tenants(id)` CASCADE, PK(tenant,user) |
| `user_id` | UUID | NOT NULL | — | PK(tenant,user); idx по user |
| `role` | TEXT | NOT NULL | `'member'` | `owner` \| `member` |
| `created_at` | TIMESTAMPTZ | NOT NULL | `now()` | — |

> Активное membership даёт read-видимость проектов tenant (bounded шаг). `projects.tenant_id` (nullable, FK SET NULL, частичный idx) — backfill-фаза target-модели; `UNIQUE(tenant_id, name)` отдельной миграцией после backfill.

### 9.11a service_accounts

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| `id` | UUID | NOT NULL | — | PK |
| `name` | TEXT | NOT NULL | — | UNIQUE, 1–64 символа |
| `description` | TEXT | NOT NULL | `''` | Назначение аккаунта |
| `enabled` | BOOLEAN | NOT NULL | `TRUE` | `false` мгновенно блокирует все токены аккаунта |
| `created_by` | UUID | NULL | — | FK → `users(id)` SET NULL |
| `created_at` | TIMESTAMPTZ | NOT NULL | `now()` | — |

> Machine principals (AUTHORIZATION target). Токены сервисных аккаунтов выпускаются в `api_tokens` с `principal_type='service_account'`, формат `forge_sat_<random>`; проверяются как Bearer, действуют developer-class с ограничением скопами токена и project-биндингами.

### 9.12 project_memberships

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| `project_id` | UUID | NOT NULL | — | FK → `projects(id)` CASCADE |
| `user_id` | UUID | NOT NULL | — | FK → `users(id)` CASCADE |
| `role` | TEXT | NOT NULL | — | CHECK: `maintainer`, `developer`, `viewer` |
| `created_at` | TIMESTAMPTZ | NOT NULL | `now()` | Время назначения |
| `updated_at` | TIMESTAMPTZ | NOT NULL | `now()` | Последнее изменение роли |

> PK: `(project_id, user_id)`. Existing user/project pairs backfill-ятся миграцией `0008_project_memberships.sql`; новые проекты получают creator membership при включённой auth.

### 9.13 user_credentials

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| `user_id` | UUID PK | нет | — | FK → `users(id)` CASCADE |
| `password_hash` | TEXT | нет | — | `argon2id` hash |
| `updated_at` | TIMESTAMPTZ | нет | `now()` | Последнее изменение credential |

### 9.14 sessions

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| `id` | UUID PK | нет | — | Session ID |
| `user_id` | UUID | нет | — | FK → `users(id)` CASCADE |
| `refresh_token_hash` | TEXT UNIQUE | нет | — | Hash refresh token |
| `csrf_token_hash` | TEXT | да | — | Hash CSRF companion token для cookie-backed refresh session |
| `family_id` | UUID | нет | — | Session family root; все children одной refresh-rotation chain имеют общий id |
| `replaced_by` | UUID | да | — | Следующая session в rotation chain |
| `reuse_detected_at` | TIMESTAMPTZ | да | — | Время фиксации reuse уже заменённого refresh token |
| `created_at` | TIMESTAMPTZ | нет | `now()` | Создана |
| `expires_at` | TIMESTAMPTZ | нет | — | Истекает |
| `revoked_at` | TIMESTAMPTZ | да | — | Отозвана |

`/api/v1/auth/refresh` rotate-ит refresh session в транзакции: старый hash получает `revoked_at` и `replaced_by`, новый refresh token хранится как `hash_token(raw)` с тем же `family_id`, а browser flow дополнительно сверяет `forge_csrf` cookie с `X-CSRF-Token` и `csrf_token_hash`. Rotation/reuse сериализуются advisory lock-ом по `family_id`. Повторное использование уже заменённого token отзывает все sessions в `family_id`, идемпотентно выставляет `reuse_detected_at` и один раз инкрементирует `users.token_version`; protected API сравнивает `ver` access JWT с текущим `users.token_version`. `/api/v1/auth/logout` идемпотентно выставляет `revoked_at` для переданного refresh token или cookie-backed session.

### 9.15 domain_events

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| `id` | UUID PK | нет | — | Event ID |
| `occurred_at` | TIMESTAMPTZ | нет | `now()` | Время события |
| `event_type` | TEXT | нет | — | Например `pipeline.success` |
| `aggregate_type` | TEXT | нет | — | Тип aggregate |
| `aggregate_id` | UUID | нет | — | ID aggregate |
| `payload` | JSONB | нет | `'{}'` | Immutable payload |
| `correlation_id` | UUID | да | — | Correlation |
| `causation_id` | UUID | да | — | Causation |

### 9.16 outbox_messages

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| `id` | UUID PK | нет | — | Message ID |
| `event_id` | UUID | нет | — | FK → `domain_events(id)` CASCADE |
| `project_id` | UUID | да | — | Денормализованный project scope для delivery API/RBAC; backfill берётся из payload/domain event/pipeline |
| `subscription_id` | TEXT | нет | — | Webhook/notification/SSE subscription key |
| `channel` | TEXT CHECK | нет | — | `webhook`, `notification`, `sse` |
| `destination` | TEXT | нет | — | URL/target |
| `payload` | JSONB | нет | `'{}'` | Delivery payload |
| `generation` | INTEGER | нет | `0` | Replay generation; первичная доставка = `0` |
| `replay_of_id` | UUID | да | — | FK → `outbox_messages(id)` `ON DELETE SET NULL`, ссылка на исходную failed delivery |
| `attempts` | INTEGER | нет | `0` | Attempt count |
| `next_attempt_at` | TIMESTAMPTZ | нет | `now()` | Следующая попытка |
| `delivered_at` | TIMESTAMPTZ | да | — | Успешная доставка |
| `failed_at` | TIMESTAMPTZ | да | — | Terminal failed/dead state после исчерпания попыток или permanent error |
| `last_error` | TEXT | да | — | Последняя ошибка |
| `created_at` | TIMESTAMPTZ | нет | `now()` | Создано |

Для notification MVP `outbox_messages.channel = 'notification'`, `destination = 'project:<project_id>'`, а payload содержит `event`, `project_id`, `pipeline_id`, `status`, `channel`, `target` и `message`. Worker помечает `in_app`/`sse` сообщения delivered локально; внешние adapters не запускаются. `GET /projects/{project_id}/outbox-deliveries` читает только строки с `project_id = $1`; migration `0012_outbox_delivery_history.sql` backfill-ит старые rows.

### 9.17 outbox_delivery_attempts

История попыток доставки для current outbox MVP. Таблица хранит безопасный итог попытки; secrets, произвольные request headers и полный response body не сохраняются.

| Колонка | Тип | Nullable | Default | Описание |
|---|---|---|---|---|
| `id` | BIGSERIAL PK | нет | — | Attempt row ID |
| `message_id` | UUID | нет | — | FK → `outbox_messages(id)` CASCADE |
| `attempt_number` | INTEGER | нет | — | Номер попытки внутри delivery |
| `started_at` | TIMESTAMPTZ | нет | — | Время начала попытки |
| `finished_at` | TIMESTAMPTZ | нет | — | Время фиксации результата |
| `outcome` | TEXT CHECK | нет | — | `delivered`, `retry_scheduled` или `failed` |
| `http_status` | INTEGER | да | — | HTTP status, если была HTTP-попытка |
| `error_message` | TEXT | да | — | Safe error class/message без secret/URL payload |
| `duration_ms` | INTEGER | нет | `0` | Длительность попытки |
| `created_at` | TIMESTAMPTZ | нет | `now()` | Время записи |

**UNIQUE constraint:** `(message_id, attempt_number)`.

### 9.18 Индексы

```
idx_runners_status          ON runners(status)
idx_project_secrets_project ON project_secrets(project_id)
idx_artifacts_job            ON artifacts(job_id)
idx_artifacts_expired_unpurged ON artifacts(expires_at, id) WHERE purged_at IS NULL
idx_artifacts_job_created    ON artifacts(job_id, created_at DESC, id DESC)
idx_deployments_environment  ON deployments(environment_id)
idx_deployments_rollback_of  ON deployments(rollback_of_id)
idx_deployment_approvals_deployment ON deployment_approvals(deployment_id, created_at, id)
idx_schedules_project        ON schedules(project_id)
idx_schedules_due            ON schedules(next_fire_at) WHERE enabled AND last_fire_error IS NULL
idx_schedule_fires_schedule_created ON schedule_fires(schedule_id, scheduled_for DESC)
idx_schedule_fires_pending   ON schedule_fires(scheduled_for) WHERE status = 'pending'
idx_webhooks_project         ON webhooks(project_id)
idx_audit_log_created        ON audit_log(created_at DESC)
idx_audit_log_created_id     ON audit_log(created_at DESC, id DESC)
idx_audit_log_action_created_id ON audit_log(action, created_at DESC, id DESC)
idx_pipelines_project_id     ON pipelines(project_id)
idx_stages_pipeline_id       ON stages(pipeline_id)
idx_jobs_stage_id            ON jobs(stage_id)
idx_jobs_required_tags_gin   ON jobs USING GIN(required_tags)
idx_jobs_required_secrets_gin ON jobs USING GIN(required_secrets)
idx_execution_attempts_job   ON execution_attempts(job_id, attempt_no DESC)
idx_execution_attempts_active_job ON execution_attempts(job_id) WHERE status IN ('queued','running')
idx_job_leases_active_job    ON job_leases(job_id) WHERE lease_status = 'active'
idx_job_leases_attempt       ON job_leases(attempt_id)
idx_job_leases_active_expiry ON job_leases(lease_expires_at) WHERE lease_status = 'active'
idx_job_leases_runner_active ON job_leases(runner_id, lease_status) WHERE runner_id IS NOT NULL
idx_job_leases_active_token_hash ON job_leases(lease_token_hash) WHERE lease_status = 'active' AND lease_token_hash IS NOT NULL
idx_job_leases_ack_deadline ON job_leases(ack_deadline) WHERE lease_status = 'active' AND acknowledged_at IS NULL
idx_job_queue_required_tags_gin ON job_queue USING GIN(required_tags)
idx_runners_active_credential_hash ON runners(credential_hash) WHERE credential_hash IS NOT NULL AND disabled_at IS NULL
idx_runners_last_seen       ON runners(last_seen_at DESC) WHERE disabled_at IS NULL
idx_job_logs_attempt_sequence ON job_logs(attempt_id, sequence)
idx_job_logs_job_id          ON job_logs(job_id)
idx_artifacts_attempt        ON artifacts(attempt_id)
idx_sessions_user            ON sessions(user_id)
idx_sessions_expires         ON sessions(expires_at)
idx_sessions_family          ON sessions(family_id)
idx_sessions_replaced_by     ON sessions(replaced_by)
idx_api_tokens_active_owner_project ON api_tokens(user_id, project_id) WHERE revoked_at IS NULL
idx_api_tokens_active_project ON api_tokens(project_id) WHERE revoked_at IS NULL
idx_project_memberships_user ON project_memberships(user_id, project_id)
idx_domain_events_aggregate  ON domain_events(aggregate_type, aggregate_id, occurred_at DESC)
idx_domain_events_type       ON domain_events(event_type, occurred_at DESC)
idx_outbox_pending           ON outbox_messages(next_attempt_at) WHERE delivered_at IS NULL
idx_outbox_notification_project_created ON outbox_messages(destination, created_at DESC, id DESC) WHERE channel = 'notification'
idx_outbox_project_created   ON outbox_messages(project_id, created_at DESC, id DESC) WHERE project_id IS NOT NULL
idx_outbox_project_dead      ON outbox_messages(project_id, created_at DESC, id DESC) WHERE project_id IS NOT NULL AND delivered_at IS NULL AND failed_at IS NOT NULL
idx_outbox_delivery_attempts_message ON outbox_delivery_attempts(message_id, attempt_number DESC)
```

## 10. Планируемые таблицы (Roadmap)

| Фаза | Таблицы | Назначение |
|---|---|---|
| External runner production boundary | credential rotation/revocation tables, richer artifact sessions, richer log chunks | `runners` + `job_queue` + `job_leases` уже покрывают protocol MVP: runner credential hash, heartbeat metadata, durable dispatch row с basic tag + current executor capability matching, lease token hash, `workspace.checkoutUrl`, ack-timeout requeue, queue-timeout diagnostic без compatible runner-а, ack/renew/control/`secrets:resolve`/artifact upload/logs/complete, fencing generation, stale offline reconciliation и shell `forge-runner` с active-lease heartbeat; target добавляет richer identity lifecycle, protected tags/pools, advanced capability matching, sandbox и chunked/resumable protocol data planes |
| Production outbox | `outbox_deliveries` / lease state | Full dispatcher snapshots, lease/fencing, crash recovery, response preview allowlist и operator dead-letter policy поверх current bounded history |
| External notifications | delivery-specific tables | Email/Slack sender state, templates, preferences |

## References

- `docs/ARCHITECTURE.md` — архитектура приложения.
- `docs/API.md` — REST API спецификация.
- `backend/migrations/*.sql` — исходный код схемы БД.
- `backend/domain/src/lib.rs` — доменные правила переходов статусов.
- `docs/ROADMAP.md` — план разработки.


## Сквозной Namespace

Версионированные API, данные, ownership и совместимость описаны в [Namespace](NAMESPACE.md).

## Repository synchronization

Миграция 0093: repository_sync_connections (PK repository UUID, JSON settings,
CAS version, AES-GCM encrypted credential, next_check_at/dirty);
repository_sync_runs (UUID, connection snapshot/version, source, state,
owner/generation/lease, cancel, timestamps); repository_sync_refs (run/ref PK,
direction, old/new SHA intent, state/reason, CI event delivery);
repository_sync_operations (operation UUID PK, actor/repository/kind, keyed HMAC
fingerprint, safe readback). Partial unique index допускает только один active
run на repository. Namespace triggers запрещают создание работы/изменение
настроек в архиве. История не удаляется автоматически и удерживает identity.

Единое пространство: [поверхности доступа](UNIFIED_SPACE_SURFACES.md) и [центральный профиль/роли](CENTRAL_PROFILE_ROLES.md).


Общий Space drain использует существующие completion_received_at, acknowledged_at,
generation и execution_attempts; миграции/checksums не переписываются. В обычном
embedded CI marker теперь ставится после того же реального owner journal ACK,
что и в task pipeline. Failed/expired legacy execution без принятого completion
остаётся незавершённой для drain и входит в миграционное расследование.

## Confirmed privileges for linked central identities

Migration0099 adds forge_confirmed_user_roles without backfilling unknown
assignments. users.role and existing identities remain unchanged. For a linked
central identity, an existing admin/maintainer role is effective only with a
matching explicit provenance record or a current confirmed central administrator.
Unconfirmed shadow privileges yield viewer authority; SSO does not rewrite the
stored assignment. Lower native roles remain unchanged and a central admin does
not replace a stored viewer/developer role.

Changing users.role or central_sub retires its confirmation, so an old grant
cannot silently return after reassignment. Standalone native role semantics are
unchanged. Release migration may record only assignments whose origin is verified;
unknown history is not a reason to copy administrative privileges.


### Центральный владелец pipeline

Migration0101 добавляет pipeline_human_owners: pipeline_id (PK/FK),
owner_subject (центральный UUID), requires_admin и recorded_at. Связь создаётся
транзакционно с pipeline из проверенного origin. Она не является credential,
ролью или миграционным доказательством старого локального назначения. Существующие
записи не заполняются по email/первому администратору; unresolved active/queued
pipeline входят в отчёт миграции до включения app policy. Task machine journals
сохраняют самостоятельную модель custody/assignment/lease.

### Исходный human clock обычных SQL-записей

0104 добавляет `forge_human_request_commit_clock()` и idempotent installer
`forge_install_human_request_clocks()` для deferred constraint triggers на
product tables. Новых human grants, owner rows или изменения старых migration
checksums нет. Значение `forge.request_valid_until` задаётся serving SQLx pool
из исходного request proof и очищается перед повторным использованием.
Новые таблицы также должны получить этот guard. Полный контракт:
[HUMAN_APPLICATION_ACCESS](HUMAN_APPLICATION_ACCESS.md#обычные-sql-записи-и-исходный-срок-подтверждения).

## Deployment cancellation и request replay

Аддитивная `0118_deployment_cancel_intent.sql` добавляет к существующим
`deployments` только `cancel_requested_at` и `request_fingerprint`. Историческая
0036 уже хранит UUID `request_key` и unique `(environment_id, request_key)`;
второй реестр операций не вводится. Nullable fingerprint сохраняет старые
записи, но запрещает автоматически считать неизвестный legacy key доказанным
повтором. Fingerprint связывает нормализованный запрос, его вид и target с
проверенным автором. Создание/rollback и audit author сохраняются одной
транзакцией. Request readback проверяет исходного автора по этому атомарному
audit event; обычное чтение Deployment по ID сохраняет project access.

Cancel timestamp является намерением, а не physical completion receipt.
Pipeline publication берёт блокировку исходной deployment row; принятая отмена
закрывает запуск и retry. Существующий runner ledger и custody подтверждают
окончание работы. Не удаляются deployment history, данные, pipeline или
репозитории. Совместимость и порядок rollback: [ADR-0046](adr/0046-deployment-request-lifecycle.md).

### Общее расписание синхронизаций

Миграция 0114 добавляет append-only `repository_sync_schedule`: UUID команды,
уникальная последовательная `version`, `interval_seconds`, `on_change`, `created_at`.
Последняя версия — единственный источник сохранённой политики; пустая таблица
означает прежние env defaults. UPDATE/DELETE запрещены. Отдельной копии текущего
состояния и второго хранилища идемпотентности нет. Авторство принадлежит существующему
identity-fenced `audit_log`: `repository_sync.schedule_updated`, ресурс — UUID команды.

Общий advisory lock сериализует CAS, первое сохранение и пересчёт `next_check_at`.
Worker и сохранение подключения используют shared lock и одну актуальную политику.
Пересчёт next_check_at выполняется только для доступных автоматических подключений
по общему предикату планировщика; архивные/отключённые записи остаются неизменными.
Сроки считаются по последнему `schedule/git_change` run; ручной run не меняет период.
Миграция подключает таблицу к существующему original-request commit clock.
Исторические миграции, подключения, credentials и run snapshots сохраняются.

## PR: основная Task и история замечаний (0116)

`pull_requests.primary_tracker_instance_id` / `primary_task_id` — совместно
nullable только для неразобранной истории. Deferred composite FK ссылается на
`pull_task_links(pull_request_id, tracker_instance_id, task_id)`. Deferred trigger
не допускает новый PR без основной Task и очистку выбранной связи. Номер PR,
основная Task и существующая таблица связей сохраняются одной транзакцией.
Однозначные прежние связи мигрируют автоматически; несколько/ноль сохраняются
до явного подтверждения. Существующие задачи, PR и комментарии не удаляются.

`pull_comments`: id, pull_request_id, author_id, operation_id, base_sha, head_sha,
severity, body, nullable anchor jsonb, created_at. Unique PR/author/operation,
FK на PR/пользователя, неизменяемая история и существующие identity deletion
fences. Anchor хранит путь, old/new и исходную строку. SHA не обновляются при push.
Постраничное чтение не ограничивает суммарную историю.
Подробности: [ADR-0047](adr/0047-task-bound-reviewer.md).
