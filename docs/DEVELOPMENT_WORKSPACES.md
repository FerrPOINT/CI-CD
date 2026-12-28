# Рабочие окружения проекта

Статус: реализация; квалификация и установка фиксируются отдельно.
Решение: [ADR-0043](adr/0043-managed-development-workspaces.md).
Общий контракт Base: [WORKSPACES](https://github.com/FerrPOINT/services-base/blob/67c15a3090afb05a44994c386405b23612b220a8/docs/platform/WORKSPACES.md)
и [operator runbook](https://github.com/FerrPOINT/services-base/blob/67c15a3090afb05a44994c386405b23612b220a8/docs/platform/WORKSPACE_OPERATOR.md).
Профиль продукта R1: `deploy/pdlc/workspace.yaml`; инструкции рядом с ним.
Пилот использует один существующий R1; creator принимается на disposable fixture
без второго постоянного R1 или нового DNS. Оставшиеся обязательные работы:
[план завершения R1](https://github.com/FerrPOINT/services-base/blob/67c15a3090afb05a44994c386405b23612b220a8/docs/plans/r1-managed-workspace-completion-20261101.md).
Ссылки на документы не меняют SDK/UI/operator pins установленного продукта.

## Модель и права

Workspace сохраняет identity, исходники, инструменты, данные и конфигурацию
между сессиями. Выключение завершает вычислительную часть. Завершение задачи
или сессии не удаляет окружение. Независимые CI workspace API принадлежат своему pipeline-контракту.

`development_workspaces.project_id` — delivery configuration Forge; реальные
`tracker_instance_id/tracker_project_id` хранятся отдельно. Репозиторий и
environment проверяются по конфигурации, Tracker project — по project projection.
Один опубликованный target/reservation и один environment принадлежат одному
экземпляру. Соседние экземпляры имеют независимые identity и данные.

Читатель проекта видит карточку и доступные ему результаты. Разработчик начинает
сессию реальной задачи Tracker, подготавливает исходники и запускает проверки.
Подключение, создание и явное восстановление требуют сопровождающего проекта.
Service account не подменяет человека. Сохранённый владелец повторно проверяется
перед исполнением; принятие команды не сохраняет его права навсегда.

### Developer configured-cli-v1

Auth root PAT с явным `expires_at: null` не задаёт Git/workspace таймер.
Отсутствующее поле срока не считается бессрочным credential. Отдельные сроки
Space/application proof и подготовки Tracker продолжают ограничивать свою
операцию; они не становятся сроком жизни root PAT или принятого назначения.
Закрытый Git callback ticket переносит тот же bearer, а не выпускает Auth child:
его обязательный nullable `until` сохраняет исходный срок (включая числовой срок
ранее созданных tickets). Callback вновь проверяет активный root, scopes и то же
неизменное назначение; сохранённый ticket не разрешает выбрать нового владельца.
Настоящие delegated Auth credentials и human/JWT остаются конечными.

Адаптер постоянной machine identity добавлен в исходники; его локальная
квалификация, поставка и настоящий initial/rework учитываются отдельно.
Он использует текущие API и `cicd-cli dev-workspace`.

Developer получает Central PAT со scopes `ci-cd:read` / `ci-cd:write` и явное
членство в нужной конфигурации Forge. Локальный профиль сохраняет тип
`service_account`; он не становится human administrator. Собственное назначение
проверяется через `POST /api/v2/project-contexts/execution` у Tracker по точным
SpaceRef, ProjectRef и TaskRef. Forge подтверждает текущую стадию configured-cli-v1,
исполнителя, assignment/execution UUID, версию назначения и исходники рабочей
конфигурации. Tracker также перепроверяет актуальный доступ исполнителя к проекту.
При открытии сессии Forge выбирает пространство из текущей связи репозитория
и Git-группы. Tracker подтверждает задачу в этом пространстве и в проекте,
сохранённом в конфигурации окружения. Сведения каталога для навигации в этой
проверке не участвуют. Задача и назначение сверяются при сохранении сессии.
Наблюдение исходников с `development_workspace_id` подтверждает сохранённый
проект в точном пространстве через текущее чтение Tracker. Архив проекта
прерывает наблюдение до чтения Git.

При регистрации сопровождающий выбирает проект Tracker в пространстве
репозитория. Forge читает варианты через `POST /api/v2/project-contexts/query`
с подтверждённым допуском исходного пользователя. Список доступен на
`GET /api/v1/projects/{project_id}/development-workspace-tracker-projects`
с `limit` и `offset`. Зарегистрируйте сервисную учётную запись Forge для
Tracker с точным `task-tracker:read` в `TT_SPACES__CONTEXT_READER_SUBJECTS`
для списка и `TT_NAMESPACE__READER_SUBJECTS` для проверки выбранной связи.
Запрос регистрации содержит `tracker_project` с `tracker_instance_id` и
`project_id`. Forge проверяет точную действующую связь у Tracker и сохраняет
UUID. Повтор с другим проектом конфликтует с исходной регистрацией.
Ссылка проекта и привязка PR используют идентификатор каталога Tracker.
Идентификатор жизненного цикла из `source_binding` входит в снимок назначения,
который Forge сверяет при повторной операции.
Tracker передаёт `execution.workspace_role` из воркфлоу стадии, закреплённого
за задачей. Forge сохраняет эту роль в сессии вместе с фактическим ID стадии.
Право на проверку исходников, публикацию или поставку определяется ролью и
проверенным назначением. Кастомная стадия использует те же правила.
Текущее назначение в `Ready` разрешает открыть сессию, читать Git и подтвердить
подготовку точного SHA только при `execution.workspace_preparation_authorized=true`.
Отсутствующее или false поле закрывает подготовку; прежний timestamp не заменяет
этот допуск. Закрытие собственной сессии доступно для того же назначения,
пока оно видимо в Tracker. Проверки и push требуют `InProgress`.
Fleet сохраняет исходный ID, payload и ожидаемую версию до отправки команды.
После потери ответа оператор сверяет исходную операцию Forge. Неизвестный
результат удерживает сессию до сверки.
Перед применением миграции Forge 0130 завершите или штатно урегулируйте
активные операции с `developerAuthority`. Миграция переносит роль в сохранённые
сессии. Закрытые операции сохраняют свои квитанции.
`source_binding.development_workspace_id` должен совпадать с UUID выбранного
окружения. Owner выбирает эту optional ссылку в существующем source policy;
Forge source reader проверяет реальный instance/repository/namespace перед
подтверждением. Старые source receipts без поля сохраняют прежние hashes и
человеческий сценарий, но не открывают Developer-доступ догадкой по проекту.
Base подтверждает каждого установленного Forge-агента его собственным PAT через
`GET /api/v1/auth/principal` и автоматически проецирует текущий каталог как
`CICD_DEFAULT_AGENT_SUBJECTS_JSON={centralSubject:role_key}`. Local `sub` ответа
отличается от central subject; `service_account.name` имеет вид `central:<subject>`.
Вход с PAT регистрирует identity, но сам по себе не выдаёт членства.

Штатные создание repository-bound delivery configuration, подключение repository
к configuration и регистрация development workspace в той же транзакции добавляют
членство установленным агентам. Проверяются human owner, текущая credential,
точные project/repository и активная namespace binding. Developer и DevOps получают
минимум `developer`, остальные профессии каталога — `viewer`; более высокие
существующие права сохраняются. Повтор подключения с тем же binding идемпотентен.
При установленном SDLC (`CICD_TASK_TRACKER_URL` или `CICD_SDLC_WORKSPACE_SUBJECT`)
отсутствие проекции либо неподтверждённый/отключённый machine principal явно
отклоняет подключение. Standalone без установленного каталога не выполняет
автоматическое enrollment. Создание URL-only project ждёт его обычного repository
connect: из URL не выводятся namespace или дополнительные права.

Состав исходников установленного проекта определяется текущими связями репозиториев в Tracker. Forge получает их по точным SpaceRef, ProjectRef и UUID своей установки. Git-группа связывает репозиторий с пространством. Агент получает доступ по членству в точной CI-конфигурации либо по членству в workspace, для проекта которого Tracker подтвердил этот репозиторий. Запись из workspace требует активного назначения, подготовленного репозитория и ветки задачи. Для merge во втором репозитории Forge повторно проверяет связь с проектом и основную ветку в Git, а проверенный SHA берёт из принятого результата задачи.

В central mode этот membership API принимает только уже проверенную машинную
identity: её локальная строка создаётся по действующему central PAT через
`GET /auth/principal`, имеет `role=service_account` и неизменный `central_sub`.
Human owner при необходимости сопровождает отдельные явные grants прежними
`member upsert` / `member remove`; нормальное подключение проекта не требует этих
ручных команд. Машина не выдаёт доступ себе.
Новый grant отключённой машине запрещён, отзыв её прежнего членства разрешён.
Запись membership и audit коммитятся вместе и ограничены исходной authority
запроса. API по-прежнему не меняет central human grants: ими владеет Auth.
Auth directory содержит только людей и не служит регистрацией machine principal;
её ответ не содержит поля роли. Значения токенов owner и агента не передаются
друг другу и не входят в payload membership.

Тот же PAT используется для `cicd-cli pr create` и `cicd-cli pr for-task`.
Forge проверяет членство Developer и привязку PR к задаче. Отдельный
`CICD_PR_API_TOKEN` в конфигурации этой роли переопределил бы identity.
Reviewer с `viewer` может оставить PR-комментарий с `ci-cd:write`; это точное
metadata-действие, проверяемое при входе и COMMIT. Создание PR, запись кода и
workspace execution по-прежнему требуют соответствующих более высоких прав.
После дополнительного push Developer продолжает работу с тем же PR.
Текущий SHA его ветки показывает `cicd-cli pr review-context`; ссылка
на задачу сохраняет SHA на момент привязки.

Доступны чтение проекта, своя сессия, prepare и опубликованные Forge-проверки
без runtime-доставки. Create/register, Start/Stop, Build, recovery, reconcile,
произвольные pipelines и runtime deployment этим доступом не разрешаются.
Для публикации образа владелец может явно объявить Check с `kind: build`,
`executor: forge-build`, `requiresRuntime: false`, без `commands`. Его опубликованный
рецепт состоит из typed `image_publish` jobs. Они могут задавать порядок через
`needs` и длительность через `timeout`. Каждый typed spec проверяет context,
Dockerfile, registry repository и пути артефактов. Shell jobs и `helm_deploy`
отклоняются в рецепте публикации.
Обычные `requiredDeveloperChecks` остаются проверками `forge`; publication Check
может дополнять их. Результаты jobs,
логи и artifacts читаются только от его собственных workspace-операций.

Новое начало сессии Developer требует `requiredDeveloperChecks` в закреплённом
профиле. Проверка выполняется до принятия новой операции. Чтение и replay
уже принятой операции происходят раньше этой проверки и сохраняют её исходный
результат, включая историческую сессию без политики.

Сессия хранит неизменное назначение и source binding. Новая команда и worker
сверяют его заново; перед runner-эффектами повторно проверяются исходная identity
и то же назначение. В private execution plan хранится зашифрованная credential
исходной операции; API её не возвращает. Смена назначения не переписывает старую
сессию. Агент не завершает чужую или устаревшую сессию; explicit recovery остаётся
у сопровождающего. Readback точной исходной операции доступен после смены
назначения при сохранённом доступе к проекту и не повторяет эффект.

Перед первым сообщением агенту устанавливаются CLI, Base source helper,
постоянные secret references и обычный Git credential helper, читающий
`CICD_API_TOKEN` из окружения процесса только для принятого Forge Git origin.
Значение токена не записывается в URL, Git config, командные аргументы или задачу.
Git redirects выключаются; настройки helper передаются через штатные
`GIT_CONFIG_COUNT` / `GIT_CONFIG_KEY_n` / `GIT_CONFIG_VALUE_n`, чтобы источник
не зависел от пользовательского global config. Обычная подготовка человека
по-прежнему удаляет API token из source helper. Для текущего configured агента
CLI сохраняет его постоянное окружение и добавляет только nonsecret Git username
`workspace-<workspace UUID>` для конкретного prepare.

Git username выбирает окружение, но не является identity или разрешением.
Workspace hooks используют отдельный внутренний callback
`/internal/development-workspace-git-check`.
Сервер требует PAT текущего владельца живой сессии и заново читает назначение.
Push допускает один fast-forward ref — `candidate_ref` из Tracker source binding,
с сохранённым base ancestor. Проверка повторяется в native pre-receive и
reference-transaction/prepared; protected/custom hooks сохраняют право отказа.
Default/foreign refs, удаление, force push и автоматический запуск delivery
через post-receive запрещены. Hook callback использует прежний private endpoint
с отдельным зашифрованным purpose-bound ticket; это не агентский bootstrap.

Перед каждым новым назначением UUID окружения берётся из актуальной задачи и
сверяется с карточкой Forge, repository, установкой, branch и commit. Отсутствие
этой привязки — ошибка входных данных; имя каталога и прежний чат её не заменяют.
Windows checkout и постоянный checkout агента независимы; dirty-файлы между ними
не переносятся. Обычный push остаётся обычным Git:

```sh
git -c credential.username="workspace-$WorkspaceId" push origin "HEAD:$CandidateRef"
git -c credential.username="workspace-$WorkspaceId" ls-remote origin "$CandidateRef"
```

После commit/push, сверки remote SHA и terminal checks Developer публикует отчёт
Workflow, итоговый комментарий и typed result Tracker. По подтверждённому
завершению запуска Fleet закрывает исходную сессию в Forge и подтверждает
закрытие перед передачей задачи в Review.

Задача ручной сессии проверяется существующим registered namespace reader
Tracker (`CICD_NAMESPACE__TRACKER_*`). Ключ разрешается в scoped catalog, затем
UUID/project/namespace/state перечитываются через namespace task context.
Отдельный SDLC execution или его credential для этого не требуются.
Фоновый обработчик регистрации и сверки подтверждает роль Maintainer для проекта
самого окружения и повторно проверяет её под транзакционной блокировкой.
Весь lookup
ограничен тремя секундами и 10000 metadata entries; известный UUID читается прямо.

Для машинной сессии профиль с `requiredDeveloperChecks` закрепляется в
`result.developerCheckPolicy` исходной операции `begin_session`. Квитанция
содержит хеш профиля и ключи рецептов для проверки результата Developer.

Одна сессия получает право записи. Таймаут не освобождает её. Stop не завершает
сессию и отклоняется при активной работе. Проверки, сборки, delivery, pending
leases и неподтверждённое native completion удерживают свой instance.

## API

Пути относительны `/api/v1`; DTO описаны в [OpenAPI](../openapi/openapi.yaml).
Ответы имеют `private, no-store`. POST возвращает сохранённую async операцию.

| Метод | Путь | Назначение |
| --- | --- | --- |
| GET/POST | `/projects/{project_id}/development-workspaces` | Список и register/create |
| GET | `/projects/{project_id}/development-workspace-profiles` | Опубликованные targets и право регистрации |
| GET | `/development-workspaces/{workspace_id}` | Карточка, сессия, операция, доступность действий |
| GET/POST | `/development-workspaces/{workspace_id}/operations` | История и новая команда |
| GET | `/development-workspaces/{workspace_id}/operations/{operation_id}` | Исходная операция и outcome |
| POST | `/development-workspaces/{workspace_id}/operations/{operation_id}/reconcile` | Явная сверка unknown |

Списки поддерживают limit/offset. Новая команда содержит operation UUID,
expected_version и command: observe/start/stop, begin_session/end_session/
recover_session, prepare/check/build. Create/register выбирают опубликованный
target UUID. API не принимает shell, pipeline, kubeconfig или путь сервера.

Fleet освобождает сессию через `end_session` по исходному ID сессии. Forge
сверяет владельца, учётку, проект и точную сохранённую привязку при постановке
операции и при выполнении. Поэтому закрытие назначения в Tracker не мешает
освободить workspace. Подготовка, запись исходников и запуск проверок по-прежнему
требуют действующего назначения.

Состояния: queued/running/succeeded/failed/unknown. Actor, исходный owner, payload,
version и execution plan сохраняются. Точный повтор возвращает исходную запись
даже после изменения каталога или версии workspace. Иной payload/actor с тем же
ключом даёт 409. После потери ответа читать исходный UUID. Terminal history и
результат не переписываются; новый UUID не снимает unknown.

Prepare содержит полный commit каждого репозитория и ограниченный локальный
отчёт. Check запускает опубликованный рецепт на выбранном commit. Для человека
его SHA закреплён подготовкой workspace. Для configured assignment Forge
подтверждает точный HEAD назначенной ветки и его происхождение от подготовленного
commit. История подготовки сохраняет исходный SHA. Подготовка инструментов,
runtime readiness, занятость и тесты показываются раздельно.

Typed jobs `image_publish` и `helm_deploy` исполняют закреплённые планы из
`repository` и `development_workspace`. Источник в записи `pipeline_plans`
должен совпадать с источником внутри плана. Для обоих источников сохраняются
проверки commit, hash плана и конфигурации, состава job и прав execution target.
`legacy_template` не допускается к typed jobs. Изменение каталога не меняет
уже сохранённый план и не требует повторной отправки pipeline.

Для опубликованного deploy-only рецепта владелец сессии передаёт ID
завершённой сборки через `dev-workspace check --source-pipeline UUID` (поле
`source_pipeline_id` команды `check`). Forge использует опубликованный рецепт
`forge-delivery` с одной Helm job и оставляет в плане только доставку.
Другие рецепты этот параметр не принимают. Настоящий publication pipeline
должен успешно завершиться для того же проекта и commit; Forge проверяет его
immutable plan/config hashes, typed publication job и исходный image descriptor.
Квитанция содержит `sourcePipelineId`. Для ручной и машинной сессии
успешная операция delivery Check сохраняет проверенное `deploymentObservation`.
Если исходная квитанция не подтверждена, операция остаётся в состоянии
`unknown` до сверки своего исходного выполнения.

Владелец каталога может объявить delivery Check с `requiresRuntime: false` и
`helm_deploy.environment_id` другого окружения того же Forge-проекта. Source-only
workspace сохраняет `services: []`, свой environment/hash и выключенный runtime;
отдельная workspace не нужна. Forge проверяет исходную привязку, затем сохраняет
точную выбранную цель и её hash в плане операции. Перед исполнением и выдачей
Helm проверяется эта сохранённая цель. Повтор исходного ключа и чтение квитанции
используют исходный план, а не текущий recipe. Чужой проект, несколько Helm-целей
и изменение исходного или выбранного окружения отклоняются. Если Check требует
runtime самой workspace, его прежняя проверка running сохраняется.
Перед выдачей Helm проверяются сессия, владелец и подготовленный SHA исходной
workspace. Требование running относится только к workspace, владеющей runtime
цели. Созданный pipeline связан с исходной операцией атомарной записью trigger;
задержка проекции `operation.pipeline_id` не разрешает другую операцию или pipeline.

Configured DevOps использует собственный Central PAT и собственную writer session
того же зарегистрированного workspace из sealed Tracker source binding. Штатный
`begin-session` разрешён для текущего Deployment assignment в Ready до dispatch,
без Developer preparation commit. Сам delivery Check требует InProgress,
опубликованный executor `forge-delivery`, явный `--source-pipeline` и точный HEAD
назначенного candidate ref. Prepare, Build, Git transport и lifecycle-команды
DevOps не выдаются. Developer сохраняет только `forge`, non-runtime checks без
source pipeline. Его дополнительный publication Check использует только явно
опубликованный `forge-build` и не получает Helm target rights. Перед созданием
pipeline Forge сверяет SHA с текущим candidate HEAD; последующие claim/effects
сохраняют этот immutable SHA и повторно проверяют тот же PAT, assignment и
publication-only shape сохранённого execution plan. Текущий machine subject, assignment/execution/version, source,
namespace, repository и project сверяются при записи authority и перед каждым
новым runner effect. Существующие human pipeline/session правила сохраняются.

Exact-key `dev-workspace operation --workspace UUID --operation-id UUID` сохраняет
оригинальные request, pipeline ID и результат. Для machine-authority delivery Check результат
добавляет `deploymentObservation` формата
`forge/kubernetes-deployment-observation/v1`: phase, deploymentId, pipelineId,
attemptId, leaseId, generation, sourceCommit, namespaceUid, releaseRevision и
вложенную receipt `forge/kubernetes-deployment/v1`. Receipt дополнительно связывает
sourcePipelineId, cluster/namespace/release, immutable images и health readback.
Forge читает только deployment исходной operation/pipeline и проверяет observation
тем же typed validator относительно сохранённого execution offer. Списки
последних deployments и агентский отчёт не выбирают квитанцию. Успех требует
успешного pipeline и phase `deployed`; отсутствующая или несовместимая observation
даёт `unknown`, `workspace_deployment_receipt_unconfirmed` и
`requiresReconciliation:true`, без пустого успеха. Human операции сохраняют прежние
result/state semantics; новое обязательное readback условие к ним не применяется.

GET оригинальных operations/pipelines остаётся read-only по project membership
и собственному PAT читателя: старое назначение и session не присваиваются DevOps.
Связь accepted Tester → Developer result/artifacts проверяет Fleet. Сам Forge
подтверждает publication/deployment execution, а не смысловое принятие отчётов.
Нужен настоящий опубликованный application target и delivery recipe; source-only
workspace не является доставленным приложением.

Временное окружение связывается с целью `workspace_target`. Start и Stop
управляют процессами, сохраняя checkout и данные. Сопровождающий может закрыть
подтверждённо остановленное окружение командой `dev-workspace close` или
перевести подтверждённо работающее в постоянный стенд через
`dev-workspace convert-to-stand`. Обе команды сохраняют историю и требуют
отсутствия сессий и незавершённых работ. После закрытия цель запрещает новые
доставки. После перевода цель `stand` принимает выпуски без рабочей сессии.

Владельца workspace delivery определяет исходная операция, связанная с этим
pipeline: её workspace, actor и subject должны совпадать с активной сессией;
version исходной команды должна принадлежать этой сессии, а source оставаться
подготовленным. Штатный `job retry` сохраняет успешные producer jobs и проверяет
владельца нового attempt. Завершённая квитанция исходной workspace-команды не
переписывается: текущий результат retry читается у pipeline и attempt.
Для обычного repository pipeline используется его human owner. Эти источники
не подменяют друг друга; отключённый владелец workspace не получает новый
deployment offer. Машинная сессия Developer не разрешает delivery. Runtime,
занятость и environment binding проверяются отдельно.

Для автоматического Developer Forge читает подтверждённые репозитории
проекта через зарегистрированного reader Tracker. Опубликованный профиль задаёт
пути настроенных рабочих копий, остальные связанные репозитории размещаются в
`repositories/<группа>/<репозиторий>`. Fleet передаёт в
подготовку точный SHA каждого репозитория. Для назначенного репозитория SHA берётся из Tracker,
для дополнительных — из HEAD Forge. Дополнительные копии могут обновляться
только вперёд при чистом дереве. Developer может публиковать ветку задачи
в каждом подготовленном репозитории этого проекта с действующим правом записи.
Forge сверяет актуальные связи проекта при Git admission и callback, а также
перед выполнением принятой команды. При изменении состава новая сессия требует
актуальную подготовку. История предыдущих сессий сохраняется. Forge сверяет
состав подготовленной сессии, право на точный репозиторий и
исходный SHA этой рабочей копии. DevOps сливает каждый связанный PR по
проверенному head SHA из принятого результата Tracker.
Отсутствующий или неготовый hosted-репозиторий останавливает подготовку
с указанием причины.

Для автоматического Developer Fleet открывает сессию и готовит checkout до
запуска агента. Forge проверяет текущее назначение Tracker и явный допуск
`workspace_preparation_authorized`, не срок исторической резервации.
В этот период доступны открытие и закрытие собственной сессии, чтение
назначенного Git-репозитория и подготовка точного SHA из Tracker. Проверки
кандидата и push требуют `InProgress`. Операции подготовки проверяют резервацию
повторно при исполнении. Forge возвращает исходную квитанцию по operation UUID.
При вызове `prepare` агент передаёт корень workspace, предоставленный Fleet.
Путь внутри Git checkout отклоняется до локальной подготовки исходников.

## CLI и интерфейс

```sh
export CICD_API_URL=https://pdlc.acm-ai.ru/forge
cicd-cli dev-workspace list --project "$ConfigurationId"
cicd-cli dev-workspace profiles --project "$ConfigurationId"
cicd-cli dev-workspace tracker-projects --project "$ConfigurationId"
cicd-cli dev-workspace register --project "$ConfigurationId" --workspace "$WorkspaceId" --operation-id "$RegisterId" --target "$TargetId" --name "$WorkspaceName" --tracker-instance-id "$TrackerInstanceId" --tracker-project-id "$TrackerProjectId"
cicd-cli dev-workspace show --workspace "$WorkspaceId"
cicd-cli dev-workspace begin-session --workspace "$WorkspaceId" --operation-id "$BeginId" --expected-version "$Version" --task R1-7
cicd-cli dev-workspace prepare --workspace "$WorkspaceId" --operation-id "$PrepareId" --expected-version "$Version" --root "$LocalRoot" --source "r1=$Commit"
cicd-cli dev-workspace check --workspace "$WorkspaceId" --operation-id "$CheckId" --expected-version "$Version" --recipe backend-unit --commit "$Commit"
cicd-cli dev-workspace wait --workspace "$WorkspaceId" --operation-id "$CheckId"
cicd-cli dev-workspace end-session --workspace "$WorkspaceId" --operation-id "$EndId" --expected-version "$Version" --session "$SessionId"
cicd-cli dev-workspace stop --workspace "$WorkspaceId" --operation-id "$StopId" --expected-version "$Version"
```

Для новой команды читать текущую version. Переменные обозначают действительные
UUID/commit. Token передаётся существующим credential mechanism без значения
в argv. Base source helper устанавливается на машине разработчика; проверяет
Git/tools, клонирует новые checkout и сохраняет существующие dirty/index/untracked
файлы. Сервер не получает доступ к локальным каталогам.

Перед запуском проверки, включая публикацию образа, читать
`current_session_checks` из `dev-workspace show`. Для точного commit и рецепта
из собственной текущей сессии использовать сохранённую успешную операцию и её
pipeline. При незавершённом или неизвестном исходе читать исходный UUID.
Необходимость новой проверки возникает при изменении входов, подтверждённом
отказе или явном повторном диагностическом запуске. Перед новой командой
проверять `configuration_error`, сохранять её UUID и версию; при потере ответа
сначала сверять этот UUID. Чтение квитанции не создаёт pipeline и артефакты.

Раздел проекта «Рабочие окружения» показывает тот же outcome и причины запрета
действий. Результаты и очищенные логи открываются через обычный pipeline.
Browser acceptance выполняется отдельно через Codex IAB на установленном приложении.
Карточка возвращает `busy`: активную сессию, неподтверждённую операцию либо
проверку/сборку/delivery, удерживающую окружение. Поле вычисляется сервером из
существующих записей; UI не выводит свободное состояние из отсутствия сессии.

## Operator и восстановление

При регистрации и управлении окружением Forge подтверждает доступ к его
пространству и проверяет роль для связанной CI-конфигурации. Действующая роль
Maintainer этой конфигурации разрешает регистрацию владельцу с глобальной
ролью Developer. Проверка выполняется для того же репозитория в транзакции.

Opt-in settings: `CICD_DEVELOPMENT_WORKSPACE_CATALOG_ROOT`,
`CICD_DEVELOPMENT_WORKSPACE_OPERATOR`, `CICD_DEVELOPMENT_WORKSPACE_CREATOR`.
Каталог/programs — абсолютные private Linux paths. Профиль/public metadata
фиксируются hash, execution inputs замораживаются до приёма команды. Пользователь
и приложение проекта не могут менять каталог. Creator имеет отдельные права;
обычный lifecycle использует namespace-scoped RBAC без create/cluster-admin.

Если установка задаёт `CICD_DEVELOPMENT_WORKSPACE_OPERATOR`, образ backend
собирают со слоем `base-operator/Dockerfile.workspace-tools` из закреплённой
ревизии Base. Перед публикацией итогового образа проверяют запуск
`/opt/pdlc-workspace/bin/pdlc-dev-workspace-operator --help` от пользователя
Forge. В Kubernetes также проверяют `kubectl version --client` и inventory
реального профиля через этот экземпляр Forge.

HTTP-адрес репозитория в профиле допускается только на Git origin установленного
Forge (`CICD_NAMESPACE__PUBLIC_GIT_ORIGIN`). Адрес не содержит credentials,
query или fragment.

Явный профиль `services: []` не объявляет приложение или Helm release. При
регистрации такого source-only workspace Forge сохраняет проверки target UUID
и замороженного runtime hash; Base сверяет реальный namespace UID и пустой
inventory. Application environment namespace/release в этом случае не нужны.
Для профиля с app services прежние environment fences сохраняются. Пустой
runtime остаётся stopped; session/prepare и runtime-independent checks не
запускают приложение.

Register наблюдает существующие ресурсы, не переустанавливает их. Перед первым
изменением существующих данных нужны свежий backup и проверенный restore.
Create использует независимые namespace/address/storage/credentials и пустые
dev-данные. Копирование данных действующего instance не выполняется.

Forge сохраняет custody до spawn. Base operator и дочерние процессы наследуют
lock/effect descriptors. Смерть worker и потеря ответа не доказывают завершение.
Reconcile читает original receipt; pipeline повторно не отправляется. SQL-only
эффект и terminal receipt коммитятся атомарно, recovery не повторяет его под
другим владельцем. Kubernetes reconciliation проверяет identity и CAS-fences
старые scale requests. В Compose без native receipt исход остаётся unknown до
подтверждённого operator recovery: snapshot не доказывает окончания daemon request.

Частичный Stop сохраняет желаемое выключенное состояние, даже при подтверждённом
running/degraded. Delivery блокирует ту же строку instance, проверяет target hash,
runtime/desired=running и владельца сессии. Manifest не включает выключенный
instance. Ручной Helm не должен обходить допуск.

После последней поставки собираются свежие source/image/API/runtime/data/IAB
доказательства. Rollback приложения сохраняет новые записи и историю. Down
migrations и удаление журналов/PVC/Secret для снятия блокировки исключены.

## Локальные интеграционные проверки

Итог текущего source gate и открытые установочные условия опубликованы в
[evidence от 2026-11-03](evidence/developer-workspace-source-20261103.json).
Пропущенные тесты не считаются успешными; source gate не заменяет приёмку R1.

[Disposable fixture](../scripts/workspace_fixture/README.md) проверяет готовые
Forge API/worker, PostgreSQL, CLI и Base operator без ожидания установки общего
стенда. Дополнительный Windows сценарий подключает helper R1 и настоящий CLI,
теряет ответ принятой команды и проверяет original-key readback/replay, один
writer, busy Stop, Stop/Start и сохранность данных/container identity.
Используются готовые образы, синтетические Auth/Tracker и свои volumes;
production credentials и данные не нужны. Проверка Kubernetes/R1 и IAB остаётся
отдельной обязательной приёмкой.


## Check для приложения под управлением Base

`forge-delivery` может проверять отдельно объявленный Base-native target.
Source workspace остаётся `services: []`: приложение, namespace, Deployment и
данные принадлежат существующей установке Base. Check профиля имеет
`kind: delivery`, `executor: forge-delivery`, `requiresRuntime: false` и не
содержит commands. Опубликованный recipe содержит только `version: 1` и
`base_resource_rollout`:

```json
{
  "version": 1,
  "base_resource_rollout": {
    "schema": "pdlc/base-resource-target/v1",
    "installationId": "<existing-installation>",
    "slot": "pdlc",
    "component": "task-backend",
    "namespace": "<existing-namespace>",
    "namespaceUid": "<existing-namespace-uuid>",
    "deployment": "<existing-deployment>",
    "deploymentUid": "<existing-deployment-uuid>",
    "container": "<existing-container>",
    "publicationJob": "publish",
    "publicationArtifact": "out/image.json"
  }
}
```

В том же recipe запрещены jobs, Helm и команды. Target фиксируется в исходном
execution plan; его identity не выводится из агентского отчёта. Собственная
Central PAT, текущая Deployment assignment, session, candidate HEAD, проект,
репозиторий и namespace проверяются перед результатом, в том числе при reconcile.
Изменённый профиль публикуется новым immutable catalog target. Для того же
environment он принимается существующей workspace через `adopt_profile`,
а не второй регистрацией; повторный Register не обновляет выбранные hashes.

После настоящего Base `ResourceRollout` с COMPLETE и нормальным readback оператор
экспортирует `delivery_receipt(component)` и публикует исходный envelope
`{receipt, sha256}` в `targets/<target>/deliveries/<source_pipeline_id>.json`.
Формат receipt — `pdlc/resource-rollout-delivery/v1`: hashes operation plan,
исходной/выбранной конфигураций, source catalog и normal receipt; installation,
slot, namespace/Deployment UID, container, точные immutable images и observed
readiness. Это доверенная публикация владельца каталога, не загрузка агента.

Forge проверяет точный успешный `source_pipeline_id` в том же проекте и SHA,
immutable pipeline/config hashes, typed publication job, исходные artifact bytes
и descriptor hash. Base image обязан совпасть с этим publication artifact.
Check не создаёт pipeline/job/deployment: его `pipeline_id` остаётся null.
Исходный operation result хранит `baseOperationObservation` с форматом
`forge/base-operation-observation/v1`, `workspaceOperationId`, `workspaceId`,
`sourcePipelineId`, `sourceCommit`, bounded `target` и исходным `deliveryReceipt`.
GET/replay возвращает именно сохранённый результат. Нет подмены Helm receipt,
сведений latest deployment, agent-held Base credential или пустого успеха.

При отсутствии owner receipt операция получает `unknown`,
`workspace_base_delivery_receipt_missing`, `requiresReconciliation: true`.
После настоящего owner apply/publish оператор вызывает существующий reconcile
той же операции; исходная machine authority проверяется повторно. Новую
модельную/CI-команду для снятия этой блокировки не отправляют.

Publication Check по-прежнему использует ровно один typed `image_publish` job:

```json
{"version":1,"jobs":{"publish":{"image_publish":{
  "context":".","dockerfile":"Dockerfile.forge",
  "repository":"<owner-approved-registry>/<project>/<application>",
  "descriptor_artifact":"out/build.json","published_artifact":"out/image.json"
}}}}
```

Forge экспортирует точное Git tree основного репозитория. Umbrella Dockerfile,
ожидающий соседний services-base, без self-contained locked-SDK context непригоден.
Для документального изменения допустим настоящий build от точного уже
квалифицированного runtime digest с COPY изменяемого payload; это явно reuse
бинарника, не утверждение о новой компиляции Rust. При изменении runtime source
или зависимостей требуется настоящий соответствующий build и квалификация.
Host/builder/registry grants и обычные проверки provenance сохраняются.


## Merge в назначении DevOps

Штатный `cicd-cli pr merge` принимает только PR текущей задачи из репозитория
открытой сессии DevOps. Основание доступа технической учётки — её назначение
и членство в проекте Forge. Forge сверяет ветки и SHA кандидата из принятого
результата Tracker перед записью в Git.
Проверки защищённой ветки, исходная операция merge и один владелец записи
в Git действуют для этой операции. Дерево результата должно совпасть с деревом
проверенного кандидата до публикации в целевую ветку.

## Принятие новой редакции профиля

Один environment принадлежит одной workspace. Его действующий human Maintainer
принимает owner-published catalog target через существующий operations API:

```json
{
  "operation_id": "<original-operation-uuid>",
  "expected_version": 12,
  "command": {"action":"adopt_profile","catalog_target_id":"<published-target-uuid>"}
}
```

`POST /api/v1/development-workspaces/{workspace_id}/operations` проверяет права
и текущую version. Агентам действие запрещено. Активная сессия, queued/running/
unknown операция или незакрытая pipeline custody блокируют принятие. Новый
профиль обязан сохранить project/repository/environment/Tracker и физические
sections repositories/services/storage/secrets. Старый и новый native runtime
descriptor должны совпадать с точным runtimeHash исходной подтверждённой native
операции из текущей observation; порядок дат и latest-поиск не используются.

Workspace UUID, environment, physical target ID, данные, Stop intent, источники
и наблюдения сохраняются. В одной транзакции меняются текущие profile/catalog
hashes и хеш принятого `recipes.json`, создаётся terminal operation; local preparation сбрасывается, поэтому
новая работа требует обычного Prepare. Исторические request/execution_plan/result
не переписываются. GET и повтор исходного ключа возвращают прежний результат.
В новой операции сохраняются обе owner-published редакции профиля.

Регистрация и принятие профиля закрепляют канонический хеш всего файла
`recipes.json`. Даже профиль без исполняемых проверок публикует manifest с
`profileHash` и пустым объектом `recipes`. Перед построением новой операции
Forge сверяет сохранённый хеш с прочитанным manifest. Иной хеш выдаёт
`workspace_published_recipes_changed`. Публикация или обновление соседнего
приложения меняет только его собственный catalog target.

Миграция 0129 сохраняет текущие workspace и их историю. Перед запуском новых
проверок на уже зарегистрированной workspace её владелец принимает сверенный
профиль через `adopt_profile`. До принятия новые проверки возвращают
`workspace_recipes_adoption_required`. Принятые ранее операции продолжают
использовать сохранённый execution plan. Завершение сессии и чтение истории
доступны по прежним операциям.

Закрытая сессия задачи сохраняет право продолжить её исходники после принятия
нового профиля. Для текущего Developer в Ready обычный Prepare может выбрать
чистый checkpoint назначенной candidate-ветки. Forge проверяет предшествующую
сессию этой же задачи и успешный end/recover по существующей истории, актуальное
назначение и отсутствие другого невыясненного действия. Checkpoint должен уже
быть опубликован как точный HEAD candidate и происходить от зафиксированного
начального commit; проверка Git повторяется под блокировкой репозитория перед
подготовкой. Sources и настоящий локальный отчёт Prepare указывают checkpoint,
а начальный commit в назначении Tracker остаётся неизменным. Текущие инструменты
и preparation checks нового профиля выполняются заново; прежняя подготовка не
объявляется подходящей для новой редакции. Неизвестный исход или чужая сессия
не дают права пропустить это действие.

При новом catalog target для прежнего physical target оператор публикует тот же
проверенный descriptor в `instances/<stable-target-id>/runtime.json`, с прежними
`id`, adapter, namespace/namespaceUid либо Compose identity, services/storage/
secrets/inventory. Новое приложение, environment, namespace или PVC не создаются.
Вторая регистрация на занятый environment возвращает
`409 workspace_environment_already_owned`. Отдельная CLI-команда и новая route
для adoption не нужны; действие доступно оператору через существующий JSON API.

## Repository-owned source workspace

A Tracker-approved new repository is provisioned with the same stable UUID as
its source workspace, a separate CI configuration and the initial `main` ref.
The source workspace holds Git and session metadata, with no application runtime.
Additional project checkouts are resolved from the exact Tracker repository
roster. The candidate's `.forge-ci.yml` supplies the required quality, image
publication and deployment jobs. The workspace response includes `ci_images`
from the currently admitted runner capabilities and the profile records the
exact image repository.

A target of purpose `stand_component` refers to an approved physical stand. Its
release is `forge-<component environment UUID without hyphens>`. The target
uses the same physical namespace and grant, with its own image evidence and
private Service. All component resources use that release as their name prefix.
Services and workloads use `app.kubernetes.io/instance` equal to the exact
release. Helm validates the final rendered objects before submission and
disables hooks and automatic CRD installation.

Developer reads `cicd-cli environment list --project <configuration-id>` to
identify the available component. DevOps configures its exact typed target
with `cicd-cli environment update --id <component-id> --kubernetes-target-file <file>`
under its current assignment. The `stand_binding` confirms cluster, namespace
and release. The platform selects the grant and the accepted publication.

Forge provisioning uses the registered service subject in
`CICD_NAMESPACE__PLANNED_SOURCE_SUBJECTS`. A new repository publishes below
its project's accepted image repository, using the immutable repository UUID.
The issuing runner must have the exact existing publication grant. Further
repositories use the same project namespace. Registry credentials keep their
existing project-scoped path permissions.
