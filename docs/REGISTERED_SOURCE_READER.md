# Проверка источника registered reader

Route split проверен локально на source `6072c5158a16c518d8f00446059085760ed64d2e`:
129 PostgreSQL cases, строгий Clippy, канонический image и release workspace
build. Rust OpenAPI/codegen/compatibility проверены отдельно на неизменных
контрактах. [Точный состав и ограничения](FORGE_TASK_DEPLOYMENT_LOCAL_20261017.md).
Runtime не изменён; локальная qualification не означает установленный rollout
или завершённый producer/deployment сценарий.

Прежний `GET /api/v1/namespace-repositories/{id}` сохраняет reader auth и обычный
catalog JSON с `kind`. Отдельный `GET /api/v1/namespace-repositories/{id}/source`
с тем же registered-reader auth проверяет обязательную полную ветку
`base_ref` в формате `refs/heads/...`. Короткое имя, tag, HEAD, revision
expression и SHA в запросе отклоняются.
Новых scopes, credentials, registry, таблиц или миграций нет. Старый endpoint
никогда не возвращает source DTO вместо своего catalog object.

Ответ `VerifiedSource`: namespace, Forge instance/repository UUID, public name,
base ref, default ref, protected refs и время наблюдения. Catalog UUID определяет
hosted ready storage. Существующий catalog/namespace admission удерживается до
конца native readback. Forge проверяет, что указанная ветка существует и указывает
на коммит. Default читается из symbolic HEAD, detached или неизвестный
default не подменяется `main`. Guard включает native default и ВСЕ default/
protected branches связанных проектов, в том числе ещё не созданные ветки.
Некорректная/слишком большая policy закрывает ответ, а не усекается.

Операция не создаёт ветки, hooks, pipeline, PM run или Git grant и не меняет
исходную задачу/assignment. Прежние receive guards остаются авторитетными при
каждом push. Историческое наблюдение не заменяет current Developer/run/fence/
lease после owner confirmation. Tracker HTTP adapter поставляется отдельно;
native/DB/auth gates выполняет Main в существующей QA, без новых fixtures как live.
