# Namespace, Git Group и repository catalog

Admin хранит каноническое пространство. Forge хранит его подтверждённую
проекцию и связь с Git-группой в `forge_space_catalog`. У Git-группы
неизменяемый slug, имя из метаданных Admin и свой каталог репозиториев.

## API и данные

Жизненный цикл и привязка группы используют [owner API пространства](SPACE_LIFECYCLE_V2.md).
Repository catalog: `GET/POST /api/v1/git-groups/{id}/repositories`,
`GET /api/v1/catalog/repositories/{id}`. Unbound resources выбираются явно
через `/catalog/available-repositories`; `PUT /catalog/repositories/{id}/group`
сохраняет operation ID, actor и original payload/readback.

Миграция 0090 добавила Git Groups, immutable managed marker и
stable repository catalog, aliases, attach operations, permanent PR counter и
TaskRef links. PR получает repository UUID без изменения IDs, номеров и legacy
names. CI configuration получает repository UUID; legacy `project_id` не
заменяется Namespace ID. Delivery mapping задаётся явным
`PUT /catalog/repositories/{id}/delivery-configs/{project_id}`.

Hosted storage identity отделён от `group/slug`; одинаковые slugs в разных
группах допустимы. У репозитория одно текущее публичное имя из каталога:
`group/slug` после подключения к группе, `slug` у неподключённого репозитория.
Migration 0123 удаляет отдельную таблицу aliases и прежний trigger. Текущий
trigger сразу создаёт запись каталога. Разрешение публичного имени в UUID
принадлежит `forge_repository_public_id`; допуск читает только идентичность,
а kind/readiness проверяются после авторизации. Ungrouped slug уникален.

Подключение сохраняет UUID, storage path, PR numbers и original operation
readback, меняя публичный clone URL. Владелец обновляет remote на адрес из
каталога; старое flat имя после подключения не обслуживается и не перенаправляется.
Отсутствующее историческое storage диагностируется и не инициализируется заново.
External repositories используют provider refs и существующий Git/CI;
external PR provider в эту поставку не входит.

`GET/POST /catalog/repositories/{id}/pulls/{number}/tasks` хранит TaskRef,
display key и snapshot исходного SHA. Saved read не вызывает Tracker; повтор
не переснимает branch. Evidence pipeline выбирается по repository UUID и
точному source/merge SHA. Managed links не используют короткое имя для поиска.

Archive закрывает receive-pack, PR mutations и все новые pipeline starts,
включая schedules, hooks и legacy/manual API. Активные jobs допускают terminal
drain без force-stop. Потерянная projection закрывает writes. Restore сохраняет
IDs. Legacy `repository delete` отказывает с 409 для managed repository либо
репозитория с PR/configuration history; CLI сохраняет ненулевой exit и данные.
Подробное решение: [ADR 0023](adr/0023-namespace-repository-identity.md).

## Конфигурация

`CICD_NAMESPACE__INSTANCE_ID`, `REGISTRY_INSTANCE_ID`, `OWNER_SUBJECTS`,
`READER_SUBJECTS` задаёт deployment. Reader использует отдельные
`TRACKER_URL`, `TRACKER_INSTANCE_ID`, `TRACKER_TOKEN_FILE` с тем же prefix.
`CICD_NAMESPACE__PUBLIC_GIT_ORIGIN` — фиксированный публичный Git origin.
Endpoints не поступают из human requests; redirects отключены, 10 s/64 KiB.
Forge читает связь задачи или проекта через точный readback Tracker v2.
Подготовка и запуск пайплайна, нативная операция Git и продление допуска
проверяют точную связь `TaskRef` с проектом и `SpaceRef` через этот readback.
Параметры reader берутся из конфигурации Forge. Отдельная проверка назначения
и срока полномочий исполнителя сохраняется.
Каталог Forge читает метаданные из подтверждённой проекции Admin
`forge_space_catalog`. При недоступном подтверждении допуска каталог отвечает 503.
Machine subjects проверяются до human/admin mapping; service scopes остаются.

Человеческие страницы получают пространство из `GET /api/v1/workspace-spaces` и
`GET /api/v1/workspace-spaces/{registry}/{space}`. Вкладка репозиториев
использует Git-группу из ответа о пространстве. Изменение состава доступно при
состоянии `active`; история репозиториев остаётся доступной при наличии допуска.
Сводка открывается через `/api/v1/workspace-spaces/{registry}/{space}/summary`.

Сводка Forge, история пайплайнов и деплоев и списки CI-конфигураций берут
охват из текущих связей пространства и Git-группы. Перед выборкой Forge
подтверждает читаемые пространства исходного пользователя и применяет этот
фильтр к записям и их количеству. Архивированное пространство сохраняет
историю. Новый readback исходников требует активное пространство и готовый
репозиторий. Поле `spaces` в сводке считает пространства, включая доступные
пространства без Git-группы.

Admission pool имеет две дополнительные connections, основной pool остаётся
для API/hooks. Общий PostgreSQL budget проверяется до cohort rollout.
UI всегда использует актуальный каталог пространств. Перед установкой
согласуйте схему и сервисы установки. Rollback сохраняет ограничения записи
для пространств и требует соответствующего актуальному контракту writer.

## Пространства и CI-конфигурации

`/spaces` показывает имя и slug пространства из метаданных Admin. Пространство
без Git-группы остаётся видимым в каталоге Forge. `/workspaces/{registry}/{space}`
содержит обзор, репозитории, пайплайны и деплои. Из обзора открываются каталоги
Tracker и Wiki и точное пространство в Admin по паре registry/space ID.
Внутри `/catalog/repositories/{id}` доступны отдельные
списки и несколько CI-конфигураций. Конфигурация хранит UUID `project_id`.
Настройки открываются в `/delivery-configs/{id}/...`.

Base владеет `ProjectAvatar` и `ProjectNavigationGroup`. Forge передаёт данные
и маршруты. Настольная и мобильная панели используют одно состояние раскрытия
по паре `tracker_instance_id/project_id`. Ссылки разделов хранят эту пару в
`project` и ограничивают выдачу выбранным проектом.
`view_spaces` и `view_projects` описывают выбор просмотра в URL. Ссылки
из Forge в Tracker и Wiki передают оба параметра. При явном выборе
каталог Forge читает проекции по парам SpaceRef и подтверждает эти пары
у Admin. Точный адрес ресурса проходит свою проверку доступа. Платформенный
каталог приходит из Admin через `/api/v2/spaces/visible/query` у владельца,
переданного в `CICD_SPACES__ADMISSION_URL`, с зарегистрированным
`CICD_SPACES__ADMISSION_TOKEN`. Каталог проектов шапки читает Tracker.
Forge пакетно читает у Tracker допущенные пространства выбранных проектов
и пары SpaceRef/RepoRef. Явный выбор пространств и узкие условия поиска
ограничивают запрос привязок. Это относится и к поиску синхронизаций по хосту,
пути, провайдеру и состоянию.
При выборе только проектов Forge читает локальные проекции их пространств,
включая проекты без репозиториев. Сетевые вызовы завершаются до снимка выдачи.
Forge сверяет кандидатов в снимке страницы и счётчика. Сужение набора
покрыто ответом Tracker. Появление нового кандидата возвращает 503 до
повторного подтверждения. UUID CI-конфигурации сохраняется в адресах операций.

Migration 0091 сохраняет execution history, вводит атомарный create/readback
CI-конфигурации и явную push policy: одна конфигурация либо «Отключён».
Первое решение по hook key сохраняется независимо от последующих изменений
policy. Replay не перенаправляет тот же push в другую конфигурацию.
Удаление managed-конфигурации или конфигурации с pipeline/deployment history
возвращает 409; связанный checkout URL неизменяем.
Миграция 0120 сверяет каждую прежнюю запись каталога с подтверждённым
пространством и текущей Git-группой. После проверки она удаляет прежнюю
проекцию и состояние её синхронизации. Связи окружений и история сохраняются.
Подробности: [ADR 0024](adr/0024-workspace-projects-delivery-configurations.md).
