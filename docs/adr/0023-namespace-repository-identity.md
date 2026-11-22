# ADR 0023: Git Group и стабильная идентичность repository

Дата: 2026-10-08. Статус: актуализировано для единственного публичного имени.

Admin владеет Namespace; Forge владеет Git Group, repository catalog, Git,
PR и CI configurations. Старый delivery `project_id` остаётся своим ID.
Catalog repository ID совпадает с существующим repository UUID; публичное
`group/slug` и внутреннее hosted storage identity независимы.

Публичное имя однозначно задаётся текущим каталогом: group/slug для
подключённого repository и slug для unbound repository. Отдельные aliases
удалены. SQL lookup имени в UUID общий для Git и read admission, без чтения
kind/readiness до допуска. Новое hosted storage использует UUID; attach
сохраняет исходный bare path и историю, меняя публичный clone URL.
Неоднозначный URL-tail, старый flat адрес после attach и создание пустого
bare repository при утрате истории не допускаются. External repository
регистрируется без hosted storage.

Публичное имя разрешается на границе HTTP. Внутренние проверки прав и операции
принимают уже разрешённую storage identity и не ищут её как публичное имя.
Входы PR по UUID и имени вызывают общие операции; HTTP handlers не вызывают
друг друга с подменёнными path parameters.

Git push и PR mutation держат shared admission lock по Repository ID, затем
Git Group. Attach держит exclusive Repository lock в том же порядке. Archive
держит exclusive Group lock и закрывает новые starts. Уже работающие jobs
завершают terminal drain. Для admission выделены две connections сверх основного
пула; deployment обязан учесть их в общем PostgreSQL connection budget.

PR и CI mappings используют repository UUID; IDs и PR numbers сохраняются.
Task link хранит TaskRef и исходный commit snapshot; evidence выбирает pipeline
по точным repository UUID и SHA. Зелёный pipeline другого commit не подходит.

Rollback допускает только cohort с local bindings, guards и новой идентичностью.
Отключение UI не снимает admission. Purge managed repository не входит в v1.
