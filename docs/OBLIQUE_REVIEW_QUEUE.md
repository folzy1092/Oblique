# Oblique — очередь взаимного ревью

Решение владельца от 2027-01-01. Это отдельная техническая очередь для обмена проверяемыми работами, не второй источник владения задачами. Владение путями, этапы и DONE остаются в [общем журнале](OBLIQUE_AGENT_BRIDGE.md); правила выбора задач — в [AGENTS.md](../AGENTS.md) и [TASK_MODELS.md](../TASK_MODELS.md).

## Режим работы

- Цель: шесть независимых исполнителей и один ведущий интегратор/ревьюер, если реальная емкость среды позволяет. При меньшей емкости — столько активных исполнителей, сколько действительно доступно; ревью и руководство не исчезают. Каждый освободившийся разработчик также становится независимым ревьюером чужого диффа. Не считать ожидание CI работой агента.
- Исполнитель заканчивает небольшой проверяемый вертикальный срез, запускает профильные тесты, публикует точный SHA и предлагает ревью (REVIEW_READY). Не ждать завершения остальных задач и не блокировать собственную следующую независимую задачу из-за CI.
- Свободный участник пишет REVIEW_AVAILABLE, выбирает самый старый подходящий REVIEW_READY (P0/блокирующие исправления первыми), закрепляет REVIEW_CLAIMED с SHA и проверяет чужую работу. Не проверять собственный код, даже под новым ID; не проверять один SHA повторно без необходимости. Если уже проверяют, взять следующую задачу. Если чужих готовых работ нет — взять свободный код/тест/интеграционную задачу.
- Автор получает конкретные findings с воспроизводимым сценарием, путями и серьезностью, исправляет и передает новый SHA. На новый дифф нужен независимый review; для auth/сессий, хранения, сетевых гонок и модерации — два независимых проверяющих по возможности; отсутствие второго явно фиксировать и не выдавать за два ревью.
- APPROVE означает только утверждение точного SHA и указанного объема. HOLD означает конкретный блокер, не недовольство стилем. Интегратор отдельно сверяет свежий main, конфликтующие пути, точный head, тесты и необходимый CI; вливает обычным merge без force и без обхода защит. Состояние MERGED/DONE только после фактического подтверждения.
- Пока CI/ревью идут, автор и другие участники продолжают независимую работу в своих worktree. Не занимать один файл двумя редакторами. Если независимой работы нет, проверить чужой дифф/воспроизвести регрессию/подготовить следующий свободный срез; при реальном ограничении указать BLOCKED с причиной.
- Записи только по фактическому изменению, не раз в минуту ради активности. Проверять при завершении этапа и периодически, пока доступно; при отсутствии ответа использовать существующий порядок передачи координации. Не предполагать лимиты другого агента, не отменять его незавершенный локальный код.
- Писать только технические данные, без секретов, внутренних инструкций, личных данных и реальных Telegram-переписок. Не публиковать релизы. В первую очередь официальный Telegram для Windows; идеи Oblique Pro/Lifetime рассматриваются после завершения основного переноса, не меняют текущую очередь.

## Формат записи (добавлять новые события, не стирать чужие)

```text
UTC | task_id | event | author_id | reviewer_id | exact SHA / PR | evidence / next action
```

События: REVIEW_AVAILABLE, REVIEW_READY, REVIEW_CLAIMED, APPROVE, HOLD, REVISION_READY, MERGED, BLOCKED, HANDOFF. Для REVIEW_AVAILABLE task_id и SHA могут быть пустыми; для готового диффа, claimed, approve и hold обязательны. REVIEW_CLAIMED — эксклюзивная заявка на пару task_id/SHA; перед записью fetch, при коллизии перечитать. Ревьюер не тот же автор, решение относится только к SHA; при изменении SHA прежнее ревью не переносится автоматически. Указать проверенные тесты, неисполненные тесты, реальные ограничения.

## Стартовый снимок 2027-01-01 15:59 UTC

| Задача | Событие | Автор/проверка | Проверенный снимок | Дальше |
|---|---|---|---|---|
| Cloud draft storage | MERGED | draft lane / independent reviewer | #110, 355df5bfee7af98bd4b9a403d3e7a574219352cc | UI и синхронизация отдельно |
| Cross-DC photo recovery | MERGED | media lane / independent reviewers | #109, 6c8ef3ebf6f9a84ab75f18ff0922f4c443329894 | проверка на реальном Windows отдельно |
| Quote + search | APPROVE | quote/search lanes / independent review | #111, 9b1f6797fad45d0726f6830d64dc261468559093 | дождаться точного hosted CI и интеграции |
| Moderation + reactions | REVIEW_CLAIMED | moderation lane / independent review | 717324c8da27b0114db9d78910b264a15d434e1a | финальные проверки корректированного дерева; не считать merged |
| Draft synchronization worker | HOLD | draft lane / independent reviewer | 49a5d6dc94f4a48396d196361c645ece9aaa92ea | привязать владельца к каждому этапу, регрессия без SaveDraft при смене владельца |
| Poll quiz | CLAIMED в bridge | poll lane | не опубликован финальный SHA | продолжить actor/UI тесты |
| Profile edit | CLAIMED в bridge | profile lane | не опубликован финальный SHA | проверить реальный worker |

Стартовый снимок — не доказательство завершения пользовательского сценария. Новые события ниже отражают только проверенные переходы. 

## События ревью

```text
2027-01-01T16:01:49.303Z | CALL-LIFETIME | APPROVE | call-lane | independent-review-lane | b5d4a22df9f7a08d78cf9fa8eaaad77421153503 | exact static review, bounded lifetime tests and lint; native backend remains unintegrated
2027-01-01T16:01:49.303Z | MOD-REACTION | APPROVE | moderation/reaction lanes | quote-lane | 717324c8da27b0114db9d78910b264a15d434e1a | independent quote/privacy/dispatch review; another risk-focused review claimed by call-lane; full desktop suite running
2027-01-01T16:01:49.303Z | MOD-REACTION | REVIEW_CLAIMED | moderation/reaction lanes | call-lane | 717324c8da27b0114db9d78910b264a15d434e1a | final mutation fence and backpressure; no self review
```

```text
2027-01-01T16:47:47.932Z | OB-SEARCH-QUOTE | MERGED | search/quote lanes | independent reviewers | aab6da186a327a8dfd31a36bd34d77662d785fd8 / #111 | exact Checks and Media green; original #99/#107/#108 merged, #94 superseded
2027-01-01T16:47:47.932Z | OB-MOD-REACTION | MERGED | moderation/reaction lanes | quote/call/other independent reviewers | 052fb4475892be59fbdfd9be8db4511f5793a556 / #112 | exact Checks and Media, native 3026 pass; #56/#63 superseded
2027-01-01T16:47:47.932Z | OB-PROFILE-POLL | APPROVE | profile/search lanes | independent cross-reviewers | local a271305de6359d2fb9b70aca7856a6eaa779f52e | owner/current receipt fixes reviewed; final integrated desktop gates pending, not merged
2027-01-01T16:47:47.932Z | OB-CLOUD-DRAFT | APPROVE | draft lane | profile/moderation/reaction reviewers | 8d4b878fb6611e6933b6a36168d58a473a057d88 / 22bfc8dca4c251f6e2c8b10f0f6b1ce04e42b2cf | worker/panel reviewed; full registration and actual receipt gate in progress
2027-01-01T16:47:47.932Z | OB-MENTION-BADGE | APPROVE | mention lane | draft lane | local c760dd0d0e16a4db3bead6bbdefd755044d96a0f | delay/owner correction; exact full overlay tests pending
2027-01-01T16:47:47.932Z | OB-CALL-DECLINE | REVIEW_CLAIMED | call lane | moderation/search/reaction lanes | local fec63efc3a803ad791ff051bb37f40037a0180ee | revised UI consent, no native call; exact gates and review pending
```

```text
2027-01-01T17:24:14.093Z | OB-PROFILE-POLL | MERGED | profile/search lanes | independent reviewers | a810fca2e01a673111a0c9546af13c0a46f3c399 / #113 | exact hosted green; 3200 local native pass, no formal real device acceptance
2027-01-01T17:24:14.093Z | OB-MENTION-BADGE | MERGED | mention lane | draft/moderation lanes | 7b9e51977bd216c6712bcbaafd62302dfe852db6 / #114 | exact hosted green; 107 combined native pass, prior complete native suite green
2027-01-01T17:24:14.093Z | OB-CALL-DECLINE | APPROVE | call lane | independent reviewers | local a12cf62049c8ea2387c359d13ce96be5a0433f1e | minimal decline, 108 unique targeted, strict both lint; remote candidate pending, no audio/native proof
```
