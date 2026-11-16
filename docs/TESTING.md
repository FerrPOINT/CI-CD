# Стратегия тестирования Forge CI/CD — Moved

> **Redirect.** Этот документ объединён в [DEVELOPMENT_GUIDE.md ](DEVELOPMENT_GUIDE.md) и больше не поддерживается здесь.
> Историческая версия доступна в git history. Полная карта консолидации — `docs/DOCUMENTATION_GOVERNANCE.md`; удаление stub-ов запланировано в следующем release-цикле (см. `CHANGELOG.md`).

## Общая база

Подключение версий, границы контрактов и проверки описаны в [BASE_INTEGRATION](BASE_INTEGRATION.md).

## Проверка генератора OpenAPI

Адресная команда: pnpm --dir frontend test:openapi-generator.
При одинаковых итоговых декларациях генератор сохраняет файл и его mtime.
Изменённый, отсутствующий или повреждённый output пересоздаётся; ошибка чтения
схемы не затирает существующий output. Переменная SPEC и относительные внешние
ссылки схемы сохраняют прежний контракт openapi-typescript.
