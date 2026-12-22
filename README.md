# HVK AI Bar (Rust)

Легкий оверлей-бар підказок слів (UA/EN) та локального навчання для **Hot Virtual Keyboard** на чистому Rust + Win32 API.

## Структура репозиторію

- `Cargo.toml` — залежності та release-оптимізації (`lto`, `strip`)
- `.github/workflows/build.yml` — автозбірка `hvk_ai_bar.exe` на Windows-раннері
- `.gitignore` — захист від заливання `config.ini` (з API-ключем), `target/` та баз
- `config.example.ini` — приклад налаштувань (перейменувати у `config.ini`, якщо треба)
- `src/` — вихідний код:
  - `main.rs` — DPI, лог панік (`crash.log`), автозавантаження словників на першому старті
  - `config.rs` — читання/запис `config.ini` та автозапуск Windows
  - `text.rs` — нормалізація слів/мов без regex
  - `dict_dl.rs` — завантаження OpenSubtitles + ВЕСУМ + Google 10k та стартова база фраз
  - `predictor.rs` — словники, лінивий кеш бакетів, 2/3/4-грами, OSA-пошук опечаток, SQLite WAL
  - `ai.rs` — підказки Gemini API (`ureq`, debounce, кеш, скасування застарілих запитів)
  - `win_hvk.rs` — пошук вікна HVK, `ToUnicodeEx`, `SendInput` із міткою `dwExtraInfo`
  - `overlay.rs` — Win32 оверлей (`WS_EX_NOACTIVATE`), GDI double-buffer, хуки `WH_KEYBOARD_LL`/`WH_MOUSE_LL`, меню ⚙

## Як завантажити на GitHub і зібрати `.exe`

1. Створіть новий (приватний або публічний) репозиторій на GitHub.
2. Розпакуйте вміст архіву в корінь репозиторію (увага: папка `.github` прихована на деяких системах — перевірте, що `.github/workflows/build.yml` теж завантажено).
3. Зробіть `push` у гілку `main` (або `master`).
4. Відкрийте вкладку **Actions** → останній запуск **Build HVK AI Bar (Rust)** → розділ **Artifacts** → завантажте `hvk_ai_bar-windows-x64`.
5. Розпакуйте `hvk_ai_bar.exe` у робочу папку поруч із вашими старими `config.ini`, `best_uk_custom.dic`, `best_en_custom.dic`, `custom.dic` і `hvk_context_memory.db` (або в порожню папку — словники завантажаться самі на першому запуску).

## Налаштування Gemini та параметрів

Натисніть **⚙ → Відкрити config.ini**, заповніть `gemini_api_key` (необов'язково) і параметри (`gemini_model`, `bar_height`, `num_suggestions`), збережіть і натисніть **⚙ → Перезавантажити config.ini та словники**.
