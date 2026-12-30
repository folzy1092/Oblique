# Contributing to Oblique

Выберите требование в [перечне](SCOPE.tsv) и проверьте его на вымышленных
данных. [Инструкция на русском](README.md) описывает первый запуск и
откат. Для стенда не нужны аккаунт Telegram, ключи API или личная папка
MawGram. Целевые платформы — Windows x64 и macOS на Apple Silicon (arm64).

## Как проверить изменение

1. Свяжите действие с [функцией](PARITY_MATRIX.tsv) или [правилом
   переноса](MIGRATION_MATRIX.tsv). Укажите ожидаемый результат и случай
   отказа. [Карта модулей](docs/RUST_PORT.md) поможет найти нужный код.
2. Выполните [проверки без сети](#run-the-offline-checks) из корня клона
   репозитория Oblique. Для проверки пакетов нужны Git и история текущего
   коммита, в архиве исходников этих данных нет. Используйте Python 3.11
   или новее. На Windows замените `python3` на
   `python`. Для сверки каталога укажите путь к репозиторию исходников
   MawGram. Сохраните параметр `--check`, иначе изменятся шесть таблиц.
3. Подготовьте [зависимости](docs/PACKAGING.md) и временную учётную запись
   ОС с графическим сеансом и OpenGL. Отключите доступ к сети. Запустите
   [стенд](#try-the-synthetic-migration) с параметром `--lab-wizard`.
   Запуск без аргументов открывает обычный профиль Oblique.
4. Нажмите «Открыть мастер переноса» → «Тестовый профиль • 7 аккаунтов» →
   «Отменить». Проверьте, что изменения не применились. Снова выберите
   тестовый профиль, затем «Перенести настройки» → «Продолжить». Ожидается
   место №7, диалог 601 и текст `Synthetic draft 6`. В «Аккаунтах» выберите
   «Аккаунт №1» и сверьте `Synthetic draft 0`. Все данные вымышленные.
5. Добавьте тест, который воспроизводит ошибку до исправления. Проверьте
   отмену и восстановление. Запустите [проверки Rust](#prepare-a-change-for-review).
   В описании укажите ревизию, ОС, архитектуру, шаги, фактический результат
   и пропуски. Ограничьте каждый коммит одним логическим изменением.
   Сохраняйте [авторство](AUTHORS.md) и [лицензии](THIRD_PARTY_NOTICES.md).
   О рисках для данных [сообщайте конфиденциально](SECURITY.md).

## English

Start with a user action. Find its ID in [SCOPE.tsv](SCOPE.tsv) and the
relevant [feature](PARITY_MATRIX.tsv) or [migration](MIGRATION_MATRIX.tsv)
rows. Describe the expected result and one way the action can fail.
The [porting guide](docs/RUST_PORT.md) maps each area to its Rust crate.

## Run the offline checks

Run from the root of a local Git checkout of Oblique with Git and Python
3.11 or newer installed. Packaging tests read the current commit and use
`git archive`. A source tarball lacks this Git metadata. On Windows, substitute
`python` for `python3`. These checks need no Rust build or Telegram access.

```sh
python3 -B qa/status.py
python3 -B qa/packaging_tests.py
python3 -B qa/capture_native_tests.py
python3 -B -m unittest discover -s qa/perf -p native_tests.py
```

The first command checks IDs and status fields. The others test packaging,
capture validation and performance counters with synthetic inputs. Check
installation, window behaviour and device performance separately.

For inventory changes, follow [the generator instructions](LEGACY_INVENTORY.md).
Replace `/path/to/MawGram` with a local **source repository** containing
both [pinned commits](docs/BASELINE.md). Keep `--check` for a read-only
comparison. Omitting it rewrites six tables in Oblique.

```sh
python3 -B qa/inventory/test_inventory.py
python3 -B qa/inventory/generate.py /path/to/MawGram --check
```

## Try the synthetic migration

Use a disposable OS account, Git, rustup, the [pinned toolchain](rust-toolchain.toml)
and [native build tools](docs/PACKAGING.md). On Windows, use a
[private local temporary directory](docs/WINDOWS_PROFILE.md). Prepare
dependencies before isolating the test machine from outbound traffic.
Use a graphical session with OpenGL.

```sh
cargo run --locked -p oblique --features lab -- --lab-wizard
```

1. Select **Открыть мастер переноса** and **Тестовый профиль • 7 аккаунтов**.
   Cancel with **Отменить**. The preview should close without applying changes.
2. Select the test profile again, then **Перенести настройки** and **Продолжить**.
   Slot 7 should open dialog 601 with `Synthetic draft 6`. In **Аккаунты**,
   switch to **Аккаунт №1** and check for `Synthetic draft 0`.

The lab uses a temporary directory. Keep the startup flag even with the
`lab` feature enabled. Launching without arguments opens the regular Oblique
profile. For restart and rollback coverage, see
`seven_slot_ui_preview_cancel_commit_restart_and_rollback` in
[the desktop tests](crates/desktop/src/app.rs). These slots have no live sessions.

## Prepare a change for review

Add a regression test for the affected action. Exercise cancellation, errors
and recovery where applicable. The [Rust checks](.github/workflows/ci.yml)
cover default and optional features.

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --locked
cargo test --workspace --locked --all-features
```

Keep one logical change per commit. Include the requirement ID, source
revision, OS and architecture, steps, expected and observed results, and
checks passed, failed or skipped. For sensitive findings, follow
[the security guidance](SECURITY.md). Exclude secrets, personal data and
build outputs from commits. Preserve the [GPL](LICENSE), [credits](AUTHORS.md)
and [upstream notices](LEGAL). Record the origin, version, SPDX licence and
changes for new third-party material in [the notices](THIRD_PARTY_NOTICES.md).
