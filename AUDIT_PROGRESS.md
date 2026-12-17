# Ход аудита 1.1.0

Рабочий журнал для продолжения после потери контекста. Итоговый отчёт: `docs/AUDIT_FINAL_1.1.0.ru.md`.

## Этап 1 — исходное состояние (2026-12-17)

- Ветка `main`, 129 изменённых или новых файлов от предыдущего агента. Ничего не откатывалось.
- Инструменты: Rust 1.100.1 stable, 1.89.0, nightly (установлен для cargo-fuzz). Через Homebrew установлены shellcheck, gitleaks, cargo-audit 0.23.0. Через `cargo install --locked` установлен cargo-fuzz 0.13.2.
- `cargo test --locked --workspace`: 186 пройдено, 0 упало, 1 пропущен, 19.9 с.
- `cargo deny --locked check`: успешно, 34 предупреждения.
- `cargo audit`: 10 уязвимостей (все под исключениями deny.toml), 4 unmaintained, 3 yanked: serde, serde_core, serde_derive 1.0.229.
- `cargo tree -d` (aarch64-apple-darwin, normal): 69 строк версий-дубликатов.
- Размеры Release: Quantloadly.app 15 МБ, `quantloadlyd` 8 524 944 Б, GUI 4 774 496 Б, helper 247 776 Б, DMG 7 060 334 Б, PKG 6 359 217 Б.
- `quantloadlyd cli status --json` в изолированном HOME: 0.00–0.02 с, пик RSS 7.57–7.86 МБ.

## Статус этапов

| Этап | Статус |
| --- | --- |
| 1 Инвентаризация | готово |
| 2 P0 | готово |
| 3 P1 | готово (P1.3/P1.4 — анализ, повторные проверки на этапе 9) |
| 4 P2 | готово |
| 5 P3 | готово |
| 6 P4 | готово |
| 7 Повторный аудит | готово |
| 8 Исправления | готово |
| 9 Полная матрица | готово (`just ci` exit 0) |
| 10 Подготовка 1.1.0 | готово (артефакты в build/, не опубликованы) |
| 11 Итоговый отчёт | готово: docs/AUDIT_FINAL_1.1.0.ru.md |

## Этап 2 — P0 (выполнено)

- P0.1: ql-sign. Проверка соответствия ключа и сертификата; выбор листового сертификата из P12 с цепочкой (apple-codesign берёт последний мешок — подтверждено тестом с OpenSSL); срок действия сертификата для сборок с профилем; Team ID профиля против сертификата; единая команда для всех профилей; префикс Bundle ID вложенных бандлов. Новые коды ошибок `SIGNING_CERTIFICATE_INVALID`, `SIGNING_PROFILE_INVALID`. Тесты: `signing_certificate_must_match_private_key`, `expired_signing_certificate_is_rejected`, `nested_bundles_must_share_the_container_identifier_and_team`, `rsa_p12_identity_matches_and_a_trailing_chain_certificate_is_detected`, `truncated_or_foreign_cms_envelopes_are_rejected`, расширен `profile_eligibility_checks_expiry_device_and_certificate`. Реальных профилей Apple на машине нет → 🟡.
- P0.2: после начала установки откат журнала только при вердикте installd (`raw_code = INSTALLD`), иначе `unknown` + pending. Тесты `only_an_installd_verdict_rolls_back_a_started_install`, `only_installd_responses_are_reported_as_installation_verdicts`.
- P0.3: первопричина DeviceBusy — `flock` снимался только закрытием дескриптора; порождаемый параллельно процесс держит копию описания до exec. Воспроизведено: 119/143/125 ложных отказов из 6000. После явного `unlock()` в Drop (InstallGuard, RefreshGuard, open.lock, VaultLock) — 0 в 5 прогонах. Тест `guards_release_their_locks_while_other_threads_spawn_processes`.

## Этап 3 — P1

- P1.1 Vault: ошибки нечитаемого хранилища теперь `VAULT_UNREADABLE`; `quarantine_unreadable()` переименовывает vault.enc/.vault_key/.vault_key.v2 в `*.unreadable-<ts>` (ничего не удаляет); CLI `quantloadlyd cli vault-recover --confirm`. Тест `unreadable_vault_is_quarantined_without_deleting_anything`. Модель угроз: ключ выводится из IOPlatformUUID + соль в файле — от процесса того же пользователя не защищает (честно отразить в SECURITY.md).
- P1.2 SQLite 2→3: перед миграцией `VACUUM INTO <db>.schema<v>-<ts>.bak` (0600) + `quick_check`, хранится 3 последних. Фикстура точной схемы v2 из тега v1.0.1. Тесты в `crates/ql-store/tests/audit_storage.rs`. Живая проверка: БД, созданная собранной 1.0.1, мигрирована новой сборкой; бэкап читается, старая версия отказывается открывать v3.
- P1.3: блокирующие операции GUI вынесены в Task.detached (проверено чтением); остаток: `launchctl getenv` до 2 с при инициализации, синхронный SQLite в async-путях ql-core.
- P1.4: launchd — повторная проверка на этапе 9 (`launchd_wake.py`).

## Этап 4 — P2

- P2.1 App Groups: группы читаются из подписи IPA (`signed_app_groups`, тонкие и универсальные Mach-O), показываются в GUI («Groups in the IPA»); запрошенные группы передаются только тем расширениям, которые использовали группы; проверка гранта для каждого профиля расширения. Регистрации Apple не изменялись. Тесты `signed_app_groups_are_read_from_thin_and_universal_signatures`, `requested_groups_reach_only_extensions_that_used_app_groups`.
- P2.2 DEB: относительные символические ссылки внутри `.framework`/`.bundle` (лексическая проверка + физическая `canonicalize` в приватном stage; запрещены выход из бандла, висячие ссылки, циклы); жёсткие ссылки запрещены; конфликты имён внутри пакета (два источника одного имени) — ошибка; повторное применение того же пакета/dylib сохраняет идентичную копию, отличающуюся — ошибка без перезаписи (раньше одиночный .dylib молча перезаписывался); библиотеки без arm64 отклоняются до добавления load command. Скрипты пакета не исполняются (читается только data.tar). Тесты: `keeps_relative_links_inside_a_framework`, `rejects_framework_links_that_leave_the_bundle_dangle_or_loop`, `rejects_hard_links_and_name_conflicts_inside_the_package`, обновлён `keeps_resources_and_rejects_replacement`, `tweak_libraries_need_arm64_code_and_never_replace_a_different_library`. Подписание фреймворков с версиями на устройстве — 🟡.
- P2.3 ProtocolProfile: несколько закреплённых ключей (до 4, через запятую) — ротация; необязательное поле `expires_at` (RFC 3339) и проверка `published_at`; повреждённая/нечитаемая запись в settings больше не останавливает демон (раньше `?` прерывал запуск любой команды); повреждённая запись не блокирует новый импорт; CLI `profile-reset --confirm`. Тесты `corrupt_unsigned_and_foreign_envelopes_are_rejected`, `a_build_can_trust_the_next_key_during_rotation`, `expired_profiles_are_rejected`, `a_damaged_profile_record_does_not_block_a_new_import`. Сквозная проверка: тестовый демон с одноразовым ключом (scratchpad/profile-e2e, ключ вне репозитория) — импорт v3, откат v2 отклонён, подделка/неподписанный отклонены, повреждённая строка → встроенный профиль, reset + реимпорт. Официальные сборки ключ и URL не задают (проверено grep по CI/justfile). Документация docs/protocol-profile.md.
- P2.4 Anisette/Apple ID: проверено чтением + существующими тестами: согласие на Remote Anisette, привязка 2FA к серверу/устройству Anisette, срок жизни вызова 5 мин, ≤5 операций, ≤8 вызовов, отмена, SMS не отправляется повторно автоматически (тесты gsa `sms_already_sent_by_apple_waits_for_an_explicit_resend`, `sms_precondition_response_does_not_send_again`), 503-повторы ≤3. Исправлено: повторный вход сбрасывал счётчик App ID бесплатной команды на 10 (теперь сохраняется значение Apple моложе 7 дней для той же команды; подпись без значения не затирает кэш) — тест `signing_in_again_keeps_a_recent_free_team_app_id_count`; `VAULT_UNREADABLE` при Auto-Refresh → `needs_reauth` (возобновляется после входа) вместо `fatal_error` — тест `refresh_failures_pause_for_sign_in_when_the_saved_session_is_gone`. Живой вход с реальным Apple ID не выполнялся (нет разрешения) → 🟡.
- TODO этап 10: usage.md/usage.ru.md — добавить `vault-recover`, `profile-reset`, строку troubleshooting про хранилище.
- Toolchain: `export PATH="$HOME/.rustup/toolchains/stable-aarch64-apple-darwin/bin:$HOME/.cargo/bin:$PATH"`.

## Этап 5 — P3

- P3.1: найдено ~60 строк интерфейса, которые в русском UI оставались английскими (литералы в String-контексте: QLSpecBadge, sectionSubheader, NSAlert, тернарники, Button(var), footer-конкатенации, отсутствующие ключи). Исправлено, добавлено ~130 переводов (каталог 510 записей). Ошибки демона: `QLErrorText` (45 кодов → локализованный текст + «Подробности: <диагностика демона>»), `QLStageText` (этапы и итоги задач). Цвет проверки Anisette больше не зависит от английского префикса. Новые проверки: `tests/audit/check_swift_strings.py` (литералы в локализуемых вызовах есть в каталоге; литералы в verbatim-компонентах запрещены), `tests/audit/check_error_codes.py` (все ErrorCode Rust покрыты). Обе добавлены в `scripts/check-hygiene.sh`. Swift-тесты `LocalizedDaemonErrorTests` (3). Остаток: диагностический текст демона и CLI — на английском (показывается как «Подробности», машинные идентификаторы не переводятся).
- P3.2: иконки приложений рядом с названием скрыты от VoiceOver; иконочные кнопки уже имели accessibilityLabel; reduceMotion учитывается. Ручная проверка VoiceOver — 🟡.
- P3.3: UX — локализованные объяснения ошибок с рекомендацией, обнаруженные группы IPA, корректный остаток App ID, подсказка восстановления хранилища.
- SwiftLint strict: 0 нарушений; Swift tests 21/21 (демон собран с `--features test-rpc`).

## Этап 6 — P4

- P4.1: `cargo update` (56 пакетов, все в пределах MSRV 1.89), serde 1.0.229 (yanked) → 1.0.230. `cargo audit`: те же 10 уязвимостей под исключениями, 4 unmaintained, yanked нет. Попытка ed25519-dalek 3.0 (закрыла бы curve25519 для ql-apple) — spake2 из apple-codesign всё равно держит curve25519-dalek 4.1.3, откачено. Каждое исключение в deny.toml расписано: цепочка, почему не достижимо, путь исправления, почему не сейчас. Новых исключений нет. deny: 31 предупреждение (было 34). cargo-machete: неиспользуемых зависимостей нет. Rust 1.89 `cargo check --workspace --all-targets` OK; CI MSRV-шаг расширен до `--all-targets`. Cargo.lock до обновления: scratchpad/Cargo.lock.before-update.
- P4.2: удалён неиспользуемый `AppViewModel.addAccount(appleId:isPaid:)` (RPC `accounts.add` и метод клиента остались). `launchctl getenv` при init оставлен (ограничен 2 с) — остаточный риск.
- P4.3: фаззинг nightly + ASan, по 150 с на цель, сид-корпуса (corpus/ в .gitignore). Новая цель `protocol_profile` (подписывает вход тестовым ключом → проверяются JSON/даты/версии за подписью + сырой конверт). **Найдено**: `deb` — паника в крейте `ar` 0.9.0 (индекс GNU-имени за пределами пустой таблицы), при `panic = "abort"` роняла демон. Исправлено собственным строгим разбором ar-контейнера (`next_ar_member`, `skip_ar_member`), `ar` оставлен только dev-зависимостью; регрессия `crates/ql-ipa/tests/fixtures/fuzz/deb-gnu-name-index.bin` + тесты `damaged_ar_headers_are_errors_not_crashes`, `reads_gnu_style_member_names_and_odd_padding`. ipa 513k запусков, macho, profile, protocol_profile, ipc 490k — без падений.
- P4.4: CI — MSRV `--all-targets`; check-hygiene запускает check_license_versions.py.
- P4.5: THIRD_PARTY_LICENSES.md — rcgen 0.14.10 → 0.14.12 (расхождение с Cargo.lock), добавлена проверка `tests/audit/check_license_versions.py`.
- Gitleaks: по коммитируемым файлам (230) и по истории git — утечек нет; находки только в игнорируемых target/, fuzz/target, build/, fuzz/corpus.
- Доп. исправления повторного аудита: SQL водяной метки профиля переписан через CASE (не зависит от порядка вычисления OR); `ensure_arm64_library` теперь проверяет и runtime-библиотеку твиков.

## Этап 10 — сделано заранее

- Версия 1.1.0: Cargo.toml (+ Cargo.lock workspace), project.yml MARKETING_VERSION. gsa.rs `"Version": "1.0.1"` — версия протокола GSA (как в 1.0.0), не менялась.
- CHANGELOG [1.1.0] (Unreleased), docs/release-notes/v1.1.0.md, README + 10 переводов (без слова «публичный»), STATUS.md, SECURITY.md (vault-recover, профиль, DEB), usage.md/usage.ru.md (CLI, восстановление БД), manual-tests.md (раздел 1.1.0), audit-followup.ru.md помечен как промежуточный.
- STATUS.md «Local verification of 1.1.0» заполнен фактическими числами.
- P4.3 итог: deb после исправления 1 214 247 запусков / 300 с без падений, повтор крэш-входа проходит. Покрытие целевых файлов (llvm-cov, корпус после прогона): deb.rs 70% строк, archive.rs 25%, lib.rs (macho) 15%, provision.rs 2% → 25% после затравки CMS (OpenSSL, одноразовый самоподписанный ключ; глубже не пускает проверка цепочки к корню Apple — по замыслу), profile.rs (протокол) 36%, ql-ipc lib.rs 1% (цель покрывает только serde-разбор RpcRequest). Логи: scratchpad/fuzzlogs.
- Этап 7 (повторный аудит) найдено/исправлено: подсказка VAULT_UNREADABLE не говорила, где лежит CLI → путь внутри бандла (+2 строки каталога, 511). `launchctl getenv` измерен: ≤10 мс (5 замеров), предел 2 с — остаток приемлем.
- Этап 8: после `cargo update` упал `signing_certificate_must_match_private_key` — rcgen 0.14.12 сменил `KeyPair::generate()` с P-256 на P-384, а `InMemoryPrivateKey` (apple-codesign) P-384 не загружает. Боевые ключи — RSA (крейт rsa), rcgen там только разбирает PEM; затронуты только фикстуры. Исправлено: фикстуры ql-sign явно используют P-256 (`p256_key()`); rcgen оставлен 0.14.12. Подтверждено откатом на 0.14.10 (тест проходит) и обратно.
- Этап 9, первый прогон `just ci` выявил две регрессии моих правок P3 (исправлены): (а) `tests/audit/smoke_bundle.py` компилировал только `IPC*.swift` из IPCClient — новые QLErrorText/QLStageText не попадали → маска `*.swift`; (б) `AnisetteCheckResult` в модели зависел от `QLTone` из Design (view-model probe собирается без Design) → собственный `Outcome`, цвет выбирает представление. Probe ожидал сырой текст ошибки демона — теперь сравнивает с `QLErrorText.describe(code:detail:)` для того же кода (проверка не ослаблена).
- Матрица (до этих правок Swift): cargo test ×3 параллельно и ×2 `--test-threads=1` — 212 пройдено, 0 упало, 1 пропущен (live Wi-Fi) каждый раз; Rust 1.89 test — 212/0/1; keychain check + test (30); fuzz check; launchd_wake PASS; shellcheck; diff --check; cargo audit — 10 известных (exit 1, ожидаемо).

## Итог (2026-12-17)

- `just ci` exit 0: 212 Rust, 21 Swift, 16 smoke, SwiftLint 0, hygiene OK. Стресс: P0.3 ×30, workspace ×5 — без отказов.
- Артефакты: build/Quantloadly-arm64.dmg (e61d75a8…), build/Quantloadly-arm64.pkg (269d8d04…), build/SHA256SUMS. Ad-hoc, arm64, версия 1.1.0, секретов и путей нет.
- `.gitignore`: добавлен /fuzz/coverage/.
- Ничего не коммитилось и не публиковалось. Следующий шаг — решение владельца: ручные проверки на устройстве, коммит, push, тег, релиз.
