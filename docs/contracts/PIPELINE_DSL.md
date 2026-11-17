# Pipeline DSL

**Статус:** Кандидат перехода на один DSL. Здесь описан контракт нового
планирования. Квалификация миграции и запуска остаётся открытой.
Канонические правила контрактов закреплены [ADR-0009](../adr/0009-canonical-registry.md).

## 1. Источник и модель

Forge читает `.forge-ci.yml` только из полного immutable `resolved_sha`, а не из перемещаемой ветки. До создания executable job сохраняются raw YAML, SHA-256, semantic `version`, точная `parserVersion`, normalised plan и plan hash. Одинаковые `(resolved_sha, YAML, parserVersion, policy snapshot)` обязаны давать одинаковый plan hash.

Конфигурация описывает intent, а не executor privileges. Она не может назначать host mount, Docker socket, privileged mode, host network, service account Kubernetes, произвольный plugin или server-side shell interpolation. `commands` передаются executor-у как массив строк; Forge не интерпретирует их как YAML-template.

## 2. Состояние поддержки

| Область | Current verified | Target approved |
|---|---|---|
| Формат | Обязательный `version: 1` и top-level `jobs` | job-level DAG |
| Job | `jobs.<key>` с `commands`, `needs`, тегами, секретами, артефактами, `allow_failure` и `manual` | mapping `jobs.<key>` с policy и metadata |
| Порядок | `needs` проецируется в топологические стадии `dag-*`, snapshot хранит рёбра | `needs` определяет зависимости непосредственно |
| Trigger | pipeline создаётся manual или текущим Git push hook | `on.push`, `on.pull_request`, `on.schedule` |
| Parser | `yaml_serde` и единственный planner `forge-dsl/1.0.0`, config/plan SHA-256 | line/column diagnostics, policy-aware immutable plan |
| Источник | Обязательная recipe из выбранного commit или явная типизированная recipe владельца операции | тот же контракт |

Новый запуск требует читаемый UTF-8 рецепт. Отсутствующий файл, неизвестная
версия и старый `stages/jobs` дают отказ до записи pipeline. Повтор уже принятой
операции читает сохранённую квитанцию по исходному ключу и отпечатку запроса.

Текущий v1 принимает `version: 1`, `defaults.image`, `defaults.timeout`,
`defaults.tags` и следующие параметры job:

```yaml
version: 1
defaults:
  image: alpine:3.21
  timeout: 20m
  tags: [linux, docker]
jobs:
  build:
    commands: ["cargo build --release"]
  test:
    needs: [build]
    image: rust:1.86
    tags: [linux]
    secrets: [DEPLOY_TOKEN]
    artifacts:
      paths: [target/release/app.tar.gz, reports/junit.xml]
    commands:
      - cargo test
      - cargo clippy --all-targets
  approval:
    needs: [test]
    commands: ["echo approved"]
    manual: true
```

V1 MVP валидирует job keys, `needs`, циклы, unsafe image reference, runner tags, secret names, artifact file paths, число jobs/edges/commands/secrets/artifacts и timeout до 24h. Runtime пока использует stage-barrier projection, поэтому DAG проецируется в топологические стадии `dag-0`, `dag-1`, ...; `commands[]` собираются в shell script с `set -e`, чтобы выполнение останавливалось на первой ошибке. Сохранённый `pipeline_plans.plan` содержит исходные job keys, `commands[]`, `needs[]`, `required_tags[]`, `required_secrets[]`, `artifact_paths[]`, runtime command и dependency edges. `job_queue.required_tags` используется external runner protocol claim-ом; embedded runner выполняет только jobs без tags. `jobs.*.secrets` сохраняется как allow-list имён: embedded runner inject-ит только эти project secrets, а external runner получает только их через lease-scoped `secrets:resolve` после ack. `jobs.*.artifacts.paths` сохраняется в `jobs.artifact_paths`; embedded runner и external `forge-runner` собирают только эти relative file paths после выполнения команд. Ключи `on`, `retry`, `artifacts.expire_in` и policy diagnostics пока не исполняются и не игнорируются молча: такой config отклоняется как unsupported/unknown.

Запись jobs в очередь, восстановление очереди и выдача lease требуют
snapshot `v1-dag` версии 1. Миграция `0121` сохраняет прежние snapshots в
аудите, где они доступны как исходные доказательства работы планировщика.

`manual: true` удерживает обычный job до явного запуска существующей командой
start. Флаг сохраняется в плане и строке job. Типизированные jobs build/publish/
deploy и авторизованный task pipeline используют собственное допущение и
отклоняют ручной режим.

## 3. Грамматика target v1

Имена YAML key чувствительны к регистру. YAML document должен быть object; duplicate keys, aliases/anchors, custom tags и неизвестные ключи запрещены.

```ebnf
file          = "version" ":" 1, [ "on" ":" triggers ], [ "defaults" ":" defaults ], "jobs" ":" jobs ;
triggers      = trigger-list | trigger-map ;
trigger-list  = "[" trigger, { "," trigger }, "]" ;
trigger-map   = trigger-entry, { trigger-entry } ;
trigger-entry = "push" ":" trigger-filter | "pull_request" ":" trigger-filter | "schedule" ":" schedule-filter ;
trigger       = "push" | "pull_request" | "schedule" ;
defaults      = [ "image" ":" image ], [ "timeout" ":" duration ], [ "tags" ":" strings ], [ "retry" ":" retry ] ;
jobs          = job-key ":" job, { job-key ":" job } ;
job           = [ "needs" ":" strings ], [ "image" ":" image ], "commands" ":" strings,
                [ "tags" ":" strings ], [ "timeout" ":" duration ], [ "retry" ":" retry ],
                [ "artifacts" ":" artifacts ], [ "secrets" ":" secret-names ], [ "allow_failure" ":" boolean ] ;
retry         = "max_attempts" ":" integer, [ "retry_on" ":" retry-causes ], [ "backoff" ":" "exponential" ], [ "max_backoff" ":" duration ] ;
artifacts     = "paths" ":" paths, [ "expire_in" ":" duration ] ;
```

`job-key` соответствует `^[a-zA-Z][a-zA-Z0-9_.-]{0,62}$` и уникален. `image` - allowlisted OCI image reference; production policy может требовать `@sha256:` digest. `duration` использует положительное целое с единицей `s`, `m`, `h` или `d`. `secret-names` соответствуют `^[A-Z][A-Z0-9_]{0,127}$`. `paths` относительны workspace, не содержат `..`, NUL или symlink escape.

Минимальный target-конфиг:

```yaml
version: 1
on: [push]
defaults:
  image: alpine:3.21
  timeout: 20m
jobs:
  build:
    commands: ["cargo build --release"]
  test:
    needs: [build]
    image: rust:1.86
    commands: ["cargo test"]
```

## 4. Ключи v1

| Расположение | Ключ | Семантика |
|---|---|---|
| root | `version` | обязательное semantic DSL version; сейчас только integer `1` |
| root | `on` | future trigger filter; не меняет ручной запуск |
| root | `defaults` | defaults для jobs: `image`, `timeout`, `tags`, `retry` |
| root | `jobs` | обязательный mapping immutable job definitions |
| `jobs.*` | `needs` | список predecessor job keys; все должны успешно завершиться, если policy не разрешает failure |
| `jobs.*` | `image`, `commands`, `tags`, `timeout` | execution specification и placement requirements |
| `jobs.*` | `retry` | `max_attempts`, `retry_on`, optional exponential backoff |
| `jobs.*` | `artifacts` | current: declared relative file `paths`; target: optional `expire_in`, globs/directories и retention policy |
| `jobs.*` | `secrets` | объявленные secret names; values выдаются runner-у отдельным protocol endpoint |
| `jobs.*` | `allow_failure` | optional boolean; default `false` |

Job наследует scalar/object defaults только если ключ отсутствует; list `tags` не объединяется, а заменяет defaults. `commands` обязателен после inheritance, содержит 1..64 непустых строк и выполняется в порядке списка. `needs: []` означает source node. Цикл, self-dependency, ссылка на отсутствующий job или дублирующий key - planning error без queue row.

Current v1 MVP поддерживает только `version`, `defaults.image`, `defaults.timeout`, `defaults.tags`, `jobs`, `needs`, `image`, `commands`, `timeout`, `tags`, `secrets`, `artifacts.paths` и `allow_failure`. Остальные ключи из target table включаются только вместе с соответствующими execution/storage/policy механизмами.

`retry.max_attempts` от 1 до 5. Default: `1`; для deploy/protected pools default и maximum могут быть дополнительно уменьшены policy. Допустимые `retry_on`: `runner_lost`, `infrastructure`, `timeout`; project exit code, parser/policy error, cancellation и stale lease не повторяются без отдельной policy.

## 5. Future triggers

`on` объявляет, когда server-side trigger policy может создать pipeline. Он не передаёт события напрямую runner-у и не заменяет RBAC/project policy.

```yaml
on:
  push:
    branches: [main, release/*]
  pull_request:
    branches: [main]
  schedule:
    names: [nightly]
```

- `push` фильтрует Git push по target ref; разрешены exact branch/tag names или ограниченный `*` glob.
- `pull_request` фильтрует целевую ветку PR. Pipeline получает immutable source SHA, event id и PR context; доверие к secrets определяется server-side fork/protected-branch policy.
- `schedule` сопоставляет именованный server-side schedule, а не определяет cron. Cron, timezone, DST, missed-run policy и дедупликация принадлежат scheduler contract.
- `on: [push, pull_request]` эквивалентен включению обеих trigger entries без filter. Отсутствие `on` означает, что config разрешает только explicit manual/API trigger до принятия project default policy.

Поддержка этих ключей включается только после реализации соответствующего ingress/scheduler и feature flag. До этого parser либо отвергает config как unsupported, либо использует legacy parser только при явно выбранном legacy source; он никогда не должен silently ignore trigger condition.

## 6. Parser version и совместимость

`version` описывает semantic DSL, а `parserVersion` - конкретную реализацию parser-а (например, `forge-dsl/1.0.0`). Pipeline snapshot обязан хранить оба значения. Re-run использует сохранённый normalised plan, а не заново читает branch или новейший parser.

- Parser принимает только известные semantic versions; unknown `version` является diagnostics `unsupported_dsl_version`.
- Patch parser releases могут исправлять diagnostics/implementation, но не меняют normalised semantics уже сохранённого plan.
- Добавление ключа, изменение default, типа, precedence, trigger или state semantics требует новую semantic version либо explicit migration rule; старый parser отвергает неизвестный ключ.
- Обратная совместимость реализуется отдельным parser adapter-ом, не неявным преобразованием пользовательского YAML. Поддерживаемые versions и срок удаления объявляются release policy.
- Target parser выдаёт line/column diagnostic без secret values; invalid config создаёт `failed_planning`/`invalid` pipeline и никогда не enqueue-ит job. Current MVP отклоняет invalid config HTTP `400` до создания pipeline row.

## 7. Лимиты и validation

| Ограничение target v1 | Максимум |
|---|---:|
| YAML bytes | 1 MiB |
| nesting depth | 32 |
| jobs до matrix expansion | 500 |
| `needs` на job / всего DAG edges | 64 / 10 000 |
| commands на job / UTF-8 bytes одной команды | 64 / 16 KiB |
| tags и secrets на job | 64 / 64 |
| artifact paths на job | 32 |
| timeout | 24h |
| expanded jobs | 2 000 |

Parser обязан применять size/depth limits до materialisation, validate image/tag/secret/artifact allowlists и проверять, что project policy допускает secret, runner pool и retention. Matrix syntax не поддерживается в v1, поэтому expanded jobs равны declared jobs; лимит заранее резервирует совместимый будущий extension. Любой limit/policy violation - diagnostic, а не truncation.

## 8. Перевод рецептов и истории

Текущие рецепты переводятся отдельным Git-коммитом. При переносе этапа каждый
job получает `needs` на все jobs предыдущего непустого этапа. Ручной запуск
передаётся через `manual: true`, команда — через `commands`. Все изменённые
рецепты проверяются текущим parser. Исходный commit и подтверждённые hashes
истории сохраняются. Сохранённая история требует отдельной миграции и
квалификации, чтобы исключить прежний формат из рабочего исполнения.

При `config_source=repository` отсутствие, unreadability или invalid `.forge-ci.yml` является planning error. Forge не подменяет её template и особенно не запускает deploy. Существующее current behaviour, где отсутствующий local config использует template, сохраняется только до migration за явным compatibility flag и должно быть наблюдаемым в pipeline metadata.


## Published images and Kubernetes environments

Optional v1 jobs support ordinary authorized repository pipelines. They do not
substitute Tracker task intent or change task-bound image_build/workspace_deploy.
Existing legacy and v1 jobs retain their defaults.

~~~yaml
version: 1
jobs:
  build:
    image_publish:
      context: .
      dockerfile: Dockerfile
      repository: registry.example/own-ci/app
      descriptor_artifact: reports/build.json
      published_artifact: reports/image.json
      build_args:
        BUILD_HASH: "$CI_COMMIT_SHA"
  deploy:
    needs: [build]
    helm_deploy:
      environment_id: 11111111-1111-4111-8111-111111111111
      images:
        images.web:
          job: build
          artifact: reports/image.json
      receipt_artifact: reports/deployment.json
~~~

The operator grants registry repositories and environment targets explicitly.
For delivery of an existing publication, use a single `helm_deploy` job
without `needs` and provide `source_pipeline_id` inside `helm_deploy`. Every
image binding selects the published artifact of a typed producer in that
completed pipeline. Forge requires the same delivery configuration and
resolved commit, successful producer attempts and retained, verified
publication and descriptor artifacts. The release receipt includes
`sourcePipelineId`. Environment permissions, approvals and runtime admission
also apply to this form.
The separate forge/published-image/v1 artifact binds the exact commit, immutable
registry digest and checksum of the original descriptor. The strict existing
forge/oci-candidate/v1 is unchanged. CI_COMMIT_SHA expands only as an entire
build argument, in dollar or braced form. Other arguments are literal and must
not contain credentials.

The optional environment kubernetes_target uses schema
forge/kubernetes-environment/v1, cluster, namespace, release, chart, values,
optional repository files and HTTPS health URL. The API accepts no kubeconfig
in this field. Credentials and real namespace UID/CA belong to the operator.
Private targets can set `health_url` to a path such as `/health` instead.
The operator must grant a release-owned ClusterIP service with that exact path.
The _forge Helm values are reserved for verified provenance.

Ordinary jobs cannot mount build/deploy credentials. Old runners do not receive
these job kinds. An unavailable worker removes publication capability; normal
job execution and Forge startup remain independent of it.

Repository push policy optionally accepts full refs, for example
["refs/heads/main"]. Absence preserves the previous filter; an empty array
restores all-ref behavior. Old configurations default to all refs. Each push
decision, including a filtered event, remains idempotently recorded.

A target has one unresolved deployment at a time. Newer pipeline order wins.
Success requires Helm readiness, live Pod image digests and HTTP readback.
Private service health checks record cluster-service-http, separately from
public TLS acceptance. Unknown state holds custody, never permitting a blind
repeat. A durable effect marker precedes Helm writes. Rollback uses a previously
verified Helm revision and image snapshot without rebuilding it; it neither
deletes PVCs nor rolls back database schemas.
