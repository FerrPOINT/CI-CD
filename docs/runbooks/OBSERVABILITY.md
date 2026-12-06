# Runbook: Observability (K6.2)

Профиль `observability` в workspace-файле `/opt/dev/sdlc/docker-compose.local.yml` поднимает Prometheus (7790), Grafana (7791) и Alertmanager (7792) для Forge CI/CD. Запускайте команды из корня workspace, а не из checkout `CI-CD`.

```bash
cd /opt/dev/sdlc
docker compose -f /opt/dev/sdlc/docker-compose.local.yml --profile observability up -d
```

- Prometheus: http://127.0.0.1:7790 (scrape `forge-cicd` → `cicd-backend:22801/metrics`, rules из `deploy/observability/forge-alerts.yaml`)
- Grafana: http://127.0.0.1:7791 (anonymous, dashboard `Forge CI/CD — Base Platform` провижинится из `deploy/observability/forge-dashboard.json`, datasource → Prometheus)

## Alerts

### ForgeBackendDown
`up{job="forge-cicd"} == 0` 2m.
1. `docker ps | grep cicd-backend` — контейнер жив?
2. `docker logs sdlc-local-cicd-backend-1 --tail 50`
3. `curl -s http://127.0.0.1:7711/api/v1/health` — если 200, а scrape падает: проверь сеть `sdlc-local_cicd` (`docker network inspect`), /metrics не требует auth.

### ForgeHttp5xxSpiking
`increase(forge_http_5xx_total[15m]) > 10`.
1. `docker exec sdlc-local-cicd-postgres-1 psql -U cicd -d cicd -Atc "SELECT count(*) FROM execution_attempts WHERE error_tail LIKE 'internal%' AND created_at > now() - interval '15 minutes'"`
2. Лог backend с request_id из ошибок API; типовые причины — миграционный дрейф схемы (колонка добавлена, а SELECT старый) и sqlx-таймауты под нагрузкой.
3. Если 5xx идут от runner-маршрутов — см. `docs/runbooks/` CI_CD.

### ForgeJobsFailing
`forge_jobs_failed_24h > 20` 15m.
1. UI: Jobs → фильтр failed; или CLI `cicd-cli job attempts --id ...`.
2. Откройте страницу журнала попытки через `GET /api/v1/jobs/{job_id}/attempts/{attempt_id}/logs/page`.
3. Частые причины: seccomp-профиль запретил syscall (EPERM/ENOSYS в error_tail — сначала воспроизведи команду в том же image с профилем и без него; Node/pnpm используют `symlink`, `symlinkat` и `sendfile`; после обоснованного узкого изменения `deploy/forge-job-seccomp.json` повтори job), OOM по resource class (поднять `CICD_RUNNER_RESOURCE_CLASS`), инвалидный `.forge-ci.yml` (400 от parser).

### ForgeQueueStuck (critical)
queued > 0 и runners online = 0.
1. `docker logs sdlc-local-cicd-backend-1 | grep -i runner`
2. Embedded runner: env `CICD_EMBEDDED_RUNNER_ENABLED=true`? docker-сокет смонтирован?
3. `docker exec sdlc-local-cicd-postgres-1 psql -U cicd -d cicd -Atc "SELECT name,status,draining,disabled_at FROM runners"`
4. Если runner draining — снять флаг через UI/CLI (`cicd-cli runner update --drain false`).

### ForgeNoRunnersOnline
30 минут нет online external runner при выключенном embedded runner (`forge_runner_embedded_enabled == 0`). Если embedded runner включён, нулевое число registered runner-ов штатно и alert не срабатывает.

1. Для external-only режима проверьте heartbeat-цикл runner'а (outbox/listener в логах), затем как ForgeQueueStuck.
2. Для embedded режима проверьте `CICD_EMBEDDED_RUNNER_ENABLED=true`, Docker socket и группу `DOCKER_GID`; при наличии queued jobs основной сигнал — ForgeQueueStuck.

## Alertmanager + внешний мониторинг (K7.2)

Alertmanager (7792) входит в профиль observability и отправляет firing/resolved-алерты на внешний webhook:

```bash
FORGE_ALERT_WEBHOOK_URL=https://monitoring.example.com/hooks/forge \
  docker compose -f /opt/dev/sdlc/docker-compose.local.yml --profile observability up -d
```

Без переменной вебхук указывает на локальный `webhook-disabled` (алерты видны только в UI Alertmanager → http://127.0.0.1:7792). `send_resolved: true` — на вебхук уходят и закрытия.

## Изменение правил/дэшборда
Правила и дэшборд монтируются read-only; после правки — `docker compose restart prometheus grafana alertmanager` (с профилем).
