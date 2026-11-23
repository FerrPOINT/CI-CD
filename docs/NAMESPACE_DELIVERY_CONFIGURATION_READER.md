# Namespace delivery-configuration readback

Source-only additive route использует существующий registered-reader auth.
Нет нового issuer, scope, controller, migration или исключения для human catalog.
Rust/PG execution, установка и live credential publication не заявлены.

## Exact request

```text
GET /api/v1/namespace-repositories/{repository_id}/source?registry_instance_id={registry_id}&namespace_id={namespace_id}&base_ref={encoded_full_branch}&delivery_configuration_name={encoded_exact_name}
```

`delivery_configuration_name` optional. Если указан, требуется непустое имя,
не более 256 UTF-8 bytes, без окружающих пробелов и control characters, вместе с
обоими обязательными exact source fields. Это equality selector, не search/pattern,
произвольный SQL или authority от агента. Duplicate query fields и неизвестные
query keys по-прежнему не допускаются.

Для `development_workspace_id` обязательны `tracker_instance_id` и `project_id`
того Tracker project, который сохраняет source policy. Forge сравнивает этот
`ProjectRef` с зарегистрированным workspace и exact repository под row lock,
затем подтверждает его связь с выбранным `SpaceRef` через существующий Tracker
owner readback. Workspace другого проекта в том же пространстве отклоняется.
Без workspace эти поля не передаются. Формат сохранённых source receipts
не меняется; это текущие входы проверки, а не новый historical field или permit.

Общий `namespace::reader_auth` требует подтверждённый центральным Auth
сервисный PAT со scope `ci-cd:read` и subject из
`CICD_NAMESPACE__READER_SUBJECTS`. Токен должен действовать на момент
ответа. Human session, local SAT и task grant не дают доступ.
Регистрация subject и credentials остаются отдельными operator-owned inputs;
этот source change их не выдаёт и не публикует. Delegated parent P отличен от
owner O и scheduler S, и не используется вместо отдельного reader R.

## Readback и custody

Без selector source bytes/порядок девяти полей не меняются. Optional поле
отсутствует, а не сериализуется как null. Прежний GET без `/source` возвращает
только `VerifiedRepository` с `kind`; его query не переключает response variant.
С selector в source observation добавляется:

```json
{
  "delivery_configuration": {
    "id": "configuration UUID",
    "name": "exact configured name",
    "repository_id": "same verified repository UUID",
    "repository_name": "same verified public group/repository name"
  }
}
```

Прежние source/namespace validation и native Git observation сохранены.
Bounded parameterized projects lookup выполняется в ТОЙ ЖЕ catalog/namespace
transaction до commit, по verified repository UUID и exact name, максимум две
строки. Нет fallback в чужой repository или общий каталог. Missing даёт 404,
ambiguity 409, несовпадение retained identity 403. URLs, storage paths,
tenant/user records, credentials и прочие поля config не выбираются и не
возвращаются. Прежний `Cache-Control: no-store` сохранён.

Последующая Fleet caller integration должна читать этот вложенный объект вместо
human `/delivery-configurations`, сохранив context/repository/source и lease
checks. Reader authority не выводится из delegation parent.
Producer меняет только URL suffix на `/source`, сохраняя query и reader token.
Обычный Fleet execution-context catalog reader остаётся на прежнем URL.

## Тесты и оставшаяся qualification

Четыре новых теста проверяют query bounds, exact projection с missing/duplicate/
foreign rows, byte equality с прежним nine-field source DTO и настоящий reader
middleware с synthetic central Auth/JWKS. Последний проверяет registered PAT
allow, foreign/write-only/task-child/revoked/absent/SAT deny и verified human
admin session deny даже для зарегистрированного subject. Projection использует
synthetic rows. Настоящий namespace handler отдельно проверяется до missing-DB
fail-closed boundary, включая duplicate/empty query rejection.

Это не PostgreSQL integration или native acceptance. Main владеет последующей
Rust qualification, global OpenAPI/schema publication и operator-owned reader
configuration. Default APIs и human auth не изменяются.
