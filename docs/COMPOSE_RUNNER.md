# Локальный Compose runner

Локальные jobs и transfer helpers принадлежат настоящему Compose-проекту
`sdlc-build-job-<attempt UUID>`. Backend содержит Docker CLI и Linux Compose
5.5.1 с закреплёнными checksums. Обновление daemon для plugin не требуется.

Регистрация workspace задаёт TLS endpoint, CA/client certificates, ожидаемый
daemon ID, immutable source volume, Base SHA и имя workspace. Переменные:
`DOCKER_HOST`, `DOCKER_TLS_VERIFY=1`, `DOCKER_CERT_PATH`,
`CICD_RUNNER_DOCKER_DAEMON_ID`, `CICD_RUNNER_SHARED_SOURCES_VOLUME`,
`CICD_RUNNER_BASE_REVISION`, `CICD_RUNNER_WORKSPACE_PROJECT`.
Поддерживаются зарегистрированные installations `sdlc1`, `sdlc2`, `pdlc1`, `pdlc2`, `pdlc3`, `pdlc4`.
Workspace и полный lowercase Base SHA должны точно совпадать с labels sources;
старый volume без provenance не присваивается автоматически новой установке.
Несовпадение daemon ID, отсутствие plugin или source provenance блокирует job.
Fallback на другой Docker context запрещён.

Каждый attempt получает собственные workspace/cache volumes и сеть. Sources
подключаются readonly. Transfer выполняется Compose-сервисом того же attempt.
Сохраняются seccomp, resource limits, exit code, timeout, cancellation, logs
и artifacts. Job не получает runner TLS, Docker endpoint или control journal.

Журнал и manifest находятся в `.compose-control` существующего volume,
смонтированного в backend как `/workspaces`. Каталог имеет mode 0700, файлы —
0600. Manifest может содержать job secrets; его нельзя публиковать как artifact.
После успешного `compose down --remove-orphans --volumes` environment удаляется
из сохранённого manifest. Runner сохраняет очищенный manifest до публикации
`cleaned` и переносит каталог в `.compose-control/.completed`. Retry и drain
читают ту же запись по идентификатору попытки. Регулярное восстановление
перебирает активные журналы. Удаляются только volumes данного attempt.
Immutable sources объявлены external и сохраняются.

Compose создаёт job-контейнер без запуска. Forge получает его ID из Engine и
вызывает `docker start --attach` по этому ID. Отмена и timeout останавливают
контейнеры текущей попытки. Перед подтверждением остановки адаптер удаляет
job-контейнер по его ID, закрывая возможность запоздавшего запуска. Cleanup
проверяет ownership контейнеров, volumes и сетей, затем свежий terminal receipt
своего attempt/job. Неизвестный completion не разрешает удаление.

Drop сохраняет `cleanup-required`. Если остановка ещё не подтверждена, runner
сохраняет reservation на исходную попытку. Запрос отмены хранится в
`job_leases.cancel_requested_at`. После прерывания штатный recovery доводит
остановку до подтверждения и освобождает lease. Ошибка остановки отменённой
попытки удерживает её исполнение для следующей проверки. Перед любым действием
адаптер сверяет владельца, проект, manifest и ресурсы.

Forge публикует манифест и журнал `prepared` одним переименованием каталога
до разрешения первого Docker-вызова. Ошибка записи при подготовке оставляет
только временный каталог без допуска к исполнению. Неполный журнал, манифест
или запись о создании конкретного deployment удерживает исходную попытку.
Остальные задания продолжают диспетчеризацию.

Отмена сборки образа останавливает группу процессов локального клиента Buildx.
Подготовка и клиент удерживают одну файловую блокировку попытки. До её
освобождения восстановление не делает выводов о запуске. Закреплённый Buildx
сохраняет исходный build ref до вызова solver. После освобождения блокировки
в том же сеансе загрузки Linux отсутствие ref подтверждает, что solver не
запускался. При наличии ref Forge
сверяет Docker-демон, метку попытки, хеш запроса и терминальную запись BuildKit.
Forge атомарно публикует подтверждение и удаляет временный контекст и выходные
файлы. Перед закрытием lease он подтверждает завершение исходного workspace по
attempt, lease и generation. Владение workspace и подтверждение сохраняются на
время очистки, поэтому после прерывания восстановление может её продолжить.
Неизвестный исход сохраняет lease. Остановка и очистка Compose, чтение истории
BuildKit и обход файлов контекста выполняются отдельно от выбора следующего задания.

В локальном режиме `host` Forge запускает команду в отдельной группе
процессов Linux. Закрытие канала владельца останавливает эту группу, в том
числе при аварийном завершении runner. Lease хранит PGID, boot ID и PID
namespace. Возобновлённый runner подтверждает завершение только после проверки
исходной группы в том же пространстве PID. При недоступном исходном пространстве
отмена остаётся открытой. Режим рассчитан на доверенные команды.

Retry API также читает существующий journal каждого embedded attempt своей job.
Сброшенная при рестарте память и умерший owner не разрешают новую attempt/queue:
до `cleaned` с `stopped=true` API возвращает `409`. Проверяются attempt/job,
daemon, control volume и manifest path; повреждение, symlink и неполный существующий
каталог блокируют retry. Чтение ограничено 64 KiB для journal и 1 MiB для manifest.
Отсутствующий каталог legacy/shell либо prelaunch failure не создаётся заново.
API не выполняет stop/cleanup: подтверждение по-прежнему публикует штатный recovery.

После прерывания backend сверяет journal, daemon, labels, execution attempt
и состояние БД при восстановлении исходной попытки. Попытка с принятой отменой получает
подтверждение `canceled`. Оборванная попытка без принятой отмены получает
`failed` с неизвестным результатом исполнения. После подтверждения ресурсы
очищаются через исходный Compose manifest. Для нового исполнения нужен
явный запрос к retry API.
Чужие labels, foreign volume users/network members или неправильный daemon
блокируют действия с затронутыми ресурсами. Новый запуск проверяет свой
настроенный daemon до первого действия.

Проверка backend и Trivy требуют явные `PDLC_WORKSPACE_DIR`,
`PDLC_DOCKER_CONTEXT` и `PDLC_TASK`. Для резервного копирования всего workspace
используйте [инструкцию Base](https://github.com/FerrPOINT/services-base/blob/main/deploy/LOCAL_GROUPS.md#scoped-backup-и-restore).

Backend gate и Trivy scanner используют отдельную временную сеть для загрузки
Rust-компонентов, зависимостей и базы уязвимостей. Сеть принадлежит QA-проекту
и удаляется при cleanup; к постоянным сетям workspace helpers не подключаются.

## Native QA Compose transport

Штатный task OCI transport передаёт snapshot через ограниченный stdin
`docker exec --interactive` в собственный writable tmpfs. Read-only rootfs,
отключённые capabilities, create-new staging и проверка hash сохраняются.
Docker archive upload отвергает такую rootfs даже для tmpfs; writable rootfs
для передачи данных не требуется. Input ограничен 1 MiB и общим deadline
дочернего процесса; неполная передача сохраняет исходную custody без replay.

`scripts/native_qa_compose.py` используется только для временной native QA.
Host harness передаёт `docker_context`, ожидаемый `daemon_id` и проверенный
`sdk_sha256` в `NativeComposeBridge` и `recover_session` явно. `load_sdk`
принимает тот же `sdk_sha256`. Значений по умолчанию для подключения нет;
hash берётся из квалифицированного SDK, а не вычисляется как разрешение
доверять произвольному текущему файлу. Эти поля не принимаются через RPC.

Все команды используют выбранный context. Изменение daemon за тем же context
блокирует выполнение. Журнал v2 сохраняет endpoint, daemon ID и hash SDK;
recovery требует точного совпадения с явно выбранным назначением, прежних
ownership/manifest guards, мёртвого владельца и возраста от 24 часов.
Старый журнал нельзя перепривязать к новому SDK или чужому daemon.

Если native backend и daemon используют разные файловые пространства, host
harness может явно передать `daemon_bind_volume` в bridge и recovery. Это
словарь с точными `project`, `volume`, `cleanup_id`, `purpose` и `mountpoint`
родительского disposable QA volume. Project имеет вид `sdlc-qa-forge-<hex>`,
volume — `<project>_delivery-qa`; mountpoint берётся из actual `volume inspect`
того же daemon. RPC не принимает и не меняет эту привязку.

Перед использованием adapter сверяет actual Name, Mountpoint и полные owner
labels с host binding. Только нормализованные абсолютные POSIX paths внутри
этого volume передаются в существующий SDK `daemon_bind_sources`; mounts
остаются read-only с `create_host_path=false`. Остальные пути проходят прежние
локальные проверки. Замена volume owner/mountpoint блокирует новый запуск или
переход до изменения manifest. Binding сохраняется в journal v2; recovery
требует той же явной привязки и повторного readback. Cleanup удаляет дочерние
ресурсы, сохраняя родительский volume.

Привязка проверяет принадлежность volume, а не содержимое удалённого файла.
Штатный OCI snapshot transport по-прежнему отвечает за отсутствие symlinks,
владельца, permissions, размер и hash файлов. Этот QA adapter не заменяет его
проверки и не предоставляет произвольный daemon path через native RPC.

Pure regression suite запускается отдельным процессом:
`python3 -B scripts/tests/test_native_qa_compose.py`, с явно заданными
`SDLC_MAINTENANCE_BASE` и `SDLC_MAINTENANCE_SDK_SHA256` в окружении host harness.
Она использует настоящий SDK и модель Docker, не запускает контейнеры и
не подтверждает native build/deployment или полную SDLC-приёмку.

## Host workload budget

Operator `CICD_RUNNER_CGROUP_PARENT` применяется к Compose transfer/job/deployment и к RUN-контейнерам typed image-build через штатный `buildx --cgroup-parent`. Job не выбирает и не переопределяет host budget. Без настройки сохраняется прежняя команда. На Firebat2 `pdlc4-workloads.slice` имеет 4 CPU/4 GiB и находится внутри общего `pdlc4.slice` 4 CPU/7 GiB. Это не заменяет admission через host execution slot и приёмку настоящего Forge/Fleet-задания.

## Отдельная сборка external runner

Для ограниченного хоста `scripts/prepare_standalone_runner.py` экспортирует
закреплённые Git blobs `forge-runner`, `runner_workspace` вместе с preparation
и его domain-моделями. Исходники этих модулей не урезаются. Неизменённый HTTP/DB
control plane и embedded runner в этот binary boundary не входят.

```sh
python3 scripts/prepare_standalone_runner.py --repository . --revision SOURCE_SHA --output /private/new-runner-context
python3 scripts/prepare_standalone_runner.py --check-lock --output /private/new-runner-context
```

После разрешения Cargo graph проверка lock обязательна до тестов/компиляции:
каждый registry package/version/checksum должен существовать в исходном lock.
Исходный lock, hashes всех экспортированных blobs и recipe сохраняются отдельно.
Сборка и весь test target `--release --locked --bin forge-runner` выполняются
в закреплённом Rust toolchain через отдельный Compose project и общий host slot.
Это scoped runner qualification, а не полный backend/server gate.

Проверенный binary копируется в отдельный runtime image поверх прежнего
квалифицированного Forge base; его SHA256, source и recipe входят в release.
Backend image и SDK pins при этом не меняются. Реальные timeout/cancellation,
отсутствие дочерних процессов, terminal acknowledgement и сохранность workspace
проверяются отдельно в целевом окружении. Shell executor остаётся только для
доверенных заданий и не является sandbox для произвольного кода.
