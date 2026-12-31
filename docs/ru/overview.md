<div lang="ru">

<div align="center">

<img src="../assets/banner.svg" width="887" alt="skill_issue: Stop blaming the model. It's a skill issue.">

# skill-issue

</div>

[Сайт документации](https://izevg.github.io/skill_issue/) · [English](../../README.md) · [Карта документации](../index.md) · [Матрица интеграций](../harness/matrix.md)

**Непрерывная динамическая активация навыков для ИИ-агентов разработки.**

Внешний stateful runtime в виде одного статического Rust-бинарника (`skill-issue`, Rust edition 2024): хранит одну каноническую библиотеку навыков вне промпта, компактно рекомендует применимые навыки через нативные хуки и выдаёт полные оригинальные инструкции через stdio MCP или CLI JSON. Инварианты ядра верифицированы в Lean 4, Z3/Z3py и Specular (TLA+/TLC).

## Проблема

Нативное обнаружение навыков подгружает имена и описания всех навыков в каждый запрос модели. По мере роста библиотеки нерелевантные метаданные тратят токены, снижают точность выбора и заставляют поддерживать копии или симлинки для разных харнессов. Полагаться только на самостоятельный поиск моделью тоже ненадёжно: агент пропускает смену задачи, забывает о каталоге или повторно читает уже загруженную инструкцию.

## Решение

`skill-issue` работает как внешний stateful runtime динамической активации навыков, а не как маркетплейс, мета-скилл или отдельная векторная БД с демоном.

Один статический бинарник со встроенным SQLite (WAL + FTS5, схема `v8`) и единым протоколом оценки `/v1/systemone` объединяет push и pull поверх общего реестра, трекера контекста и состояния доставки:

- **Push (нативные хуки):** оценивает контекст диалога и проекта (`AGENTS.md`, `README.md`) по мере смены задачи и добавляет компактные дедуплицированные рекомендации (устойчивый ID, краткая причина применимости, вызов загрузки с `session_token`) без автоматической выгрузки полного `SKILL.md`.
- **Pull (stdio MCP и CLI JSON):** возвращает полный оригинальный `SKILL.md` и связанные ресурсы (`references/`, `scripts/`, `assets/`), фиксируя подтверждённую доставку, чтобы та же пара `(skill_id, version)` не рекомендовалась повторно в активном поколении контекста.
- **Никаких конфигов в проектах:** все настройки пользователя и проектные переопределения (только ужесточение политик) хранятся централизованно в `~/.config/skill-issue/config.toml` (`$XDG_CONFIG_HOME/skill-issue/config.toml` на Unix/macOS; `%APPDATA%\skill-issue\config.toml`, запасной путь `%LOCALAPPDATA%\skill-issue\config.toml` на Windows).

## Живая демонстрация

<div align="center">

<img src="../assets/demo.gif" width="960" alt="Живая работа skill-issue: выпуск session_token на SessionStart, рекомендация на UserPromptSubmit, подтверждение доставки через непривязанный MCP load_skill по SSE, смена темы с дедупликацией и вкладка Governance">

</div>

*Запись реального запуска `skill-issue` (`hook codex` + непривязанный stdio `mcp` + `skill-issue ui` по локальному SSE): привязка доставки через `session_token` (`Recommended -> Delivered`), подавление дубликатов при смене темы, честный учёт экономии контекста и здоровье каталога в Governance.*

## Когда `skill-issue` реально окупается (а когда нет)

`skill-issue` решает конкретную инженерную задачу и не нужен в каждом сценарии:

- **Когда реально окупается:** библиотеки на **50–200+ навыков**, мультиязычные запросы (например, русские промпты к англоязычным скиллам), длинные сессии со сменой темы и compaction, работа с единым каталогом из нескольких харнессов (Codex, Antigravity, Claude Code, Cursor, Orca) и потребность в аудите/governance библиотеки.
- **Когда это оверкилл:** небольшой набор из **5–15 навыков в одном харнессе** — встроенный сканер проще и не добавляет задержку внешнего скорера.
- **Честный учёт токенов и изоляция нативного сканера:**
  - `net_tokens_saved_est` отражает экономию **оверхеда обнаружения в контексте агентской LLM** (`static_baseline_est - runtime_recommendations_est`). Реальная экономия достигается при изоляции или отключении встроенного сканирования навыков харнесса; если хост по-прежнему добавляет весь список описаний в системный промпт на каждый ход, показатель отражает *потенциальную* экономию.
  - `loaded_skills_est` (полные тексты загруженных `SKILL.md`) и `scorer_tokens_est` (токены внешнего классификатора `/v1/systemone`, обычно +1.0–1.7 с на кэш-миссе) учитываются **отдельно** и не вычитаются из `net_tokens_saved_est`: полные инструкции нужны при любом способе загрузки, а внешний скорер не расходует контекстное окно основной LLM.
- **Формальные пруфы ≠ живое качество маршрутизации:** Lean 4, Z3/Z3py, Specular TLC и офлайн-бенчмарк гарантируют корректность механики и Stage 1 recall, но практическую точность отбора на ваших задачах стоит проверять по живым сессиям и `skill-issue eval`.

## Возможности релиза `v0.1.0`

### Все 11 харнессов и anti-bypass политика на `SessionStart`

В бинарнике реализованы адаптеры для всех 11 харнессов: **Codex CLI**, **Antigravity CLI (`agy`)**, **Claude Code**, **Cursor**, **Qoder**, **ZCode**, **Kimi Code**, **opencode**, **Hermes Agent**, **Pi** и **OpenClaw**.

На событиях `SessionStart` (`startup`, `resume`, `clear`, `compact`, `fork`) и `Compact` (`PreCompact` / `compact`) все 11 адаптеров передают каноническую anti-bypass инструкцию: сообщают модели, что активна лексико-семантическая непрерывная активация навыков `skill-issue` на основе `noul`, и запрещают прямое сканирование каталогов навыков или чтение `SKILL.md` напрямую (с сохранением однократного уведомления об обновлении `update_notice`).

Полная таблица событий, каналов обратной связи и ограничений ведётся в [матрице совместимости](../harness/matrix.md).

| Интеграция | Уровень проверки `v0.1.0` | Механизм |
| --- | --- | --- |
| [Codex CLI](../harness/hooks/cli/codex.md) | `Live E2E + Contract` | Нативные хуки + stdio MCP |
| [Antigravity CLI (`agy`)](../harness/hooks/cli/antigravity.md) | `Live E2E + Contract` | Нативные хуки (`SessionStart`, `PreInvocation`, инструменты) + stdio MCP |
| [Orca](../harness/plugins/orca.md) | `Live E2E + Contract` | Плагин боковой панели (`trusted-worker`, SSE, WSL + Remote SSH) |
| [T3 Code](../harness/plugins/t3code.md) | `Live E2E + Contract` | Действие в `t3.json`, открывающее локальный дашборд в панели Browser |
| [VS Code / Cursor](../harness/plugins/vscode-cursor.md) | `Live E2E + Contract` | Workspace-расширение (`extensionKind: ["workspace"]`) |
| [Claude Code](../harness/hooks/cli/claude-code.md), [Cursor](../harness/hooks/ide/cursor.md), [Qoder](../harness/hooks/cli/qoder-kimi.md#qoder-cli), [ZCode](../harness/hooks/ide/zcode.md), [Kimi Code](../harness/hooks/cli/qoder-kimi.md#kimi-code) | `Contract + Fixture + Setup` | Командные хуки + stdio MCP |
| [opencode](../harness/plugins/runtime-plugins.md#opencode), [Hermes Agent](../harness/plugins/runtime-plugins.md#hermes-agent), [Pi](../harness/plugins/runtime-plugins.md#pi), [OpenClaw](../harness/plugins/runtime-plugins.md#openclaw) | `Contract + Fixture + Setup` | Встроенные плагины/расширения + stdio MCP |

### Атрибуция доставки MCP через `session_token`

Хуки сессии выпускают непрозрачный токен поколения `session_token` (`st_<32 hex>`), привязанный к активной сессии и поколению контекста. Передача `session_token` работает как в прямых stdio MCP-процессах, так и через централизованные MCP-шлюзы (например, Orca MCP Gateway и режим Codex JS `exec` code-mode):

- Поддерживает проектные области видимости в `search_skills`, `load_skill`, `read_skill_resource` и `load_skill_reference`, приводя связанные Git worktree к каноническому корню проекта.
- Фиксирует `load_requested` до записи ответа полного `load_skill` и переводит запись в `delivered` (`delivered_via: "mcp"`) строго после успешной записи и `flush()` в `stdout` (что подтверждает полную передачу по транспорту; привязанные через лаунчер сессии без токена по-прежнему требуют доверенной квитанции видимости от хоста).
- Устаревший, пост-компакционный или неизвестный токен на непривязанном шлюзе безопасно переходит в режим fail-open к глобальным корням (`session_binding: "unbound"`, `session_token_stale: true`) без изменения состояния доставки. Диапазонные чтения и чтения ресурсов строго read-only.

### Компаньоны и дашборды

- **Плагин боковой панели Orca:** переработанная панель с тихим loopback SSE, поддержкой **WSL и Remote SSH хостов**, нативными кольцами статуса, таблицами управления библиотекой, явным выбором активной сессии и режимом установки `suggest` по умолчанию ([`docs/harness/plugins/orca.md`](../harness/plugins/orca.md)).
- **Локальный Web UI (`skill-issue ui`):** локальный интерфейс на `127.0.0.1` со строгой CSP для просмотра состояния сессий, причин маршрутизации, здоровья скорера и управления библиотекой ([`docs/specs/interfaces/companion-ui-protocol.md`](../specs/interfaces/companion-ui-protocol.md)).
- **Расширение VS Code / Cursor:** панель уровня рабочего пространства (`extensionKind: ["workspace"]`) для локальной среды, Remote SSH, WSL и контейнеров ([`docs/harness/plugins/vscode-cursor.md`](../harness/plugins/vscode-cursor.md)).
- **Интеграция T3 Code:** устанавливает действие `Skill Issue Dashboard` в `t3.json`, сохраняя существующие сценарии Hookah и пользователя ([`docs/harness/plugins/t3code.md`](../harness/plugins/t3code.md)).

### Управление локальной библиотекой `~/.agents` и 3-осевая стратификация

- **Единый глобальный корень `~/.agents`:** индексирует `SKILL.md`, frontmatter, `references/`, `scripts/` и `assets/` с устойчивыми ID, отпечатками содержимого, корректной обработкой UTF-8 BOM и аддитивными корнями проекта, детерминированно перекрывающими глобальные навыки.
- **3-осевые фасеты (`domain`, `roles`, `scope_tier`):** детерминированный рекомендательный вывод домена и структурированные фасеты без вмешательства в отбор Stage 1.
- **Переносимый слой алиасов (`skill-issue library aliases`):** хранит RU/EN-алиасы отдельно от оригинальных `SKILL.md`, не меняя `delivery_identity`; устаревшие или неоднозначные записи автоматически помещаются в карантин.
- **Управляемый ремонт (`skill-issue skills repair --apply`):** среда выполнения и индексатор работают с оригиналами в `~/.agents` строго на чтение. Явный ремонт редактирует только frontmatter (включая ключевые слова автора) и сохраняет долговременную резервную копию вне `~/.cache/skill-issue`.
- **Аудит и изоляция путей:** winner-scoped аудит здоровья библиотеки, handle-bound защита от выхода симлинков, локальные межскилловые ссылки внутри корня и полный запрет на выполнение скриптов из навыков.

## Обязательная настройка `/v1/systemone`

Для семантической оценки используется единый протокол `/v1/systemone`. Обе переменные окружения обязательны при запуске, `doctor`, CLI и инициализации MCP:

```sh
export SYSTEMONE_MODEL_URL="http://127.0.0.1:8080/v1/systemone"
export SYSTEMONE_MODEL_PIN="<pinned-model-identifier>"
```

Для провайдеров с другим API (например, OpenRouter) нужен внешний прокси, предоставляющий `/v1/systemone`. Скореру передаётся только минимизированный контекст, разрешённый политикой (секреты, учётные данные, дампы приватных репозиториев и полная история диалога исключены по умолчанию).

Вызовы `/v1/systemone` регулируются `InvocationGovernor` (`profile = "adaptive"`, лимиты POST на ход, минуту и сессию, debounce, монотонный backoff HTTP 429 `Retry-After` и кеш `scores.sqlite3`). При сетевом сбое, таймауте или недоступном индексе во время живого хука срабатывает circuit breaker и хук продолжает работу в режиме fail-open без выдуманных оценок; в `stdout` всегда остаются только валидный JSON хука или кадры stdio MCP.

## Измеренный офлайн-бенчмарк Stage 1

Фактические результаты из [отчёта Phase 2](../benchmarks/phase2-retrieval-benchmark.md) на зафиксированном парном EN/RU holdout-наборе ([`phase2-en-ru-holdout-v1.json`](../benchmarks/fixtures/phase2-en-ru-holdout-v1.json), 158 видимых победителей, 34 парных запроса, включая 32 базовых и 2 разговорных перефраза, 8 сложных негативов, 10 нейтральных реплик):

| Метрика (158 победителей, парный EN/RU holdout) | Baseline | Promoted default |
| --- | ---: | ---: |
| EN Recall@5 | `0.9412` | `0.9412` |
| RU Recall@5 | `0.2353` | `0.9412` |
| Разрыв RU/EN Recall@5 | `0.7059` | `0.0000` |
| Grounded Recall@M (`M = 64`, EN / RU) | `1.0000` / `0.2500` | `1.0000` / `1.0000` |
| Общий Recall@M (`34` пары с 2 разговорными перефразами) | `0.9412` / `0.2353` | `0.9412` / `0.9412` |
| Ложные срабатывания на сложных негативах (`8` кейсов) | `0.1250` | `0.0000` |
| Вытесненные лексические победители (EN / RU) | `0` / `0` | `0` / `0` |

Холодная последовательная задержка CLI и пиковый RSS измерены на macOS arm64 (по 20 свежих процессов release-сборки на размер каталога, `skill-issue skills lookup "<query>" --offline --json` под `/usr/bin/time -l`):

| Размер каталога | Холодный p95 | Порог | Пиковый RSS | Порог |
| --- | ---: | ---: | ---: | ---: |
| `158` победителей | `20.41 ms` | `<= 80 ms` | `12.97 MiB` | `<= 64 MiB` |
| `1,000` победителей | `25.75 ms` | `<= 150 ms` | `14.39 MiB` | `<= 64 MiB` |

> **Граница применимости:** указанные числа относятся к офлайн-измерениям Stage 1 на macOS arm64. Живое оценивание `/v1/systemone`, учёт биллинговых токенов и физическая сертификация на 2-vCPU оборудовании выделены в отдельные проверки ([методика](../benchmarks/methodology.md)).

## Формальная верификация и контроль качества

Перед слиянием продуктового кода проходят все ворота качества (подробно в [`AGENTS.md`](../../AGENTS.md)):

- **Lean 4:** `61` доказанная теорема (`0 sorry`, `0` пользовательских аксиом).
- **Z3 / Z3py:** `41` SMT-обязательство (`unsat`) в 7 моделях, `38` теорем Z3py (`unsat`), `41` негативный контроль (`sat`) и `7` позитивных свидетельств (`sat`).
- **Specular (TLA+/TLC):** `7` моделей, `8` позитивных конфигов TLC и `12` негативных fault-конфигов на Java 21 (`temurin-21`).
- **Автотесты:** `1,314` тестов Rust + `180` тестов компаньонов и Chromium + `14` тестов Orca SDK.
- **Anti-slop и мутации:** Hookah Sloppiness Index `0`, Polyscan `0`, правило четырёх (`4` файла / `8` подкаталогов), `shellcheck`, `actionlint`, проверка ссылок и шардированный `cargo-mutants` в CI ([рецепт](../recipes/testing-and-mutants.md)).

## Явные ограничения

- **Нет физической выгрузки:** `skill-issue` не удаляет `SKILL.md` из уже отправленных сообщений, если сам хост не предоставляет API сжатия истории; деактивация останавливает текущие и будущие рекомендации.
- **Не security sandbox:** инструмент не изолирует права, сеть или секреты и не исполняет скрипты из навыков.
- **Один протокол `/v1/systemone`:** сторонние API требуют внешнего прокси.
- **Честная семантика доставки:** при отсутствии надёжного transcript деградация указывается явно; нативные чтения повышаются до `delivered` только через `ReadGuard` при подтверждённой квитанции хоста; post-flush подтверждение по `session_token` на непривязанном MCP-шлюзе подтверждает полную передачу в `stdout`, а не независимую вставку в контекст модели хостом.

## Установка, настройка и удаление (`v0.1.0`)

```sh
# Проверяемая сборка из исходников
cargo install --git https://github.com/izevg/skill_issue --tag v0.1.0 --locked --bin skill-issue skill-issue-cli
```

Для готовых сборок скачайте архив и `SHA256SUMS` со страницы [релизов](https://github.com/izevg/skill_issue/releases) и проверьте контрольную сумму и аттестацию в каталоге загрузки:

```sh
(
  archive='skill-issue-<platform>.<extension>'
  checksum_row=$(LC_ALL=C awk -v f="$archive" '
    $2 == f || $2 == "*" f {
      matches++
      suffix = substr($0, 65)
      if (length($1) == 64 && $1 ~ /^[0-9a-fA-F]+$/ &&
          (suffix == "  " f || suffix == " *" f)) row = $0
    }
    END {
      if (matches == 1 && row != "") print row
      else exit 1
    }
  ' SHA256SUMS) || {
    printf 'error: expected one valid checksum for %s in SHA256SUMS\n' "$archive" >&2
    exit 1
  }
  printf '%s\n' "$checksum_row" | sha256sum -c -
)
gh attestation verify 'skill-issue-<platform>.<extension>' --repo izevg/skill_issue
```

```sh
# Диагностика, индексация, подключение и дашборд
skill-issue doctor
skill-issue index refresh
skill-issue setup --detect
skill-issue setup codex
skill-issue ui

# Обновление и неразрушающее удаление
skill-issue update --check
skill-issue update
skill-issue uninstall --all
```

Самообновление запускается неблокирующе на `SessionStart` (`skill-issue update --background`, троттлинг 24ч, после ошибки 1ч, проверка `SHA256SUMS` и `--version`, атомарная замена на Unix и двухшаговый обмен с откатом `.exe.old` на Windows; сборки `0.0.0` и каталоги пакетных менеджеров пропускаются). Глобальное отключение: `SKILL_ISSUE_NO_UPDATE=1` или `[update] check = false` в `~/.config/skill-issue/config.toml` (`[update] auto = false` оставляет только уведомления). Удаление не трогает `~/.agents` и сторонние хуки.

## Лицензия

[Apache License 2.0](../../LICENSE).

</div>
