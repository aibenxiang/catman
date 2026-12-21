# catman

> Lingvoj: [Esperanto](README.eo.md) · [English](README.en.md) · [中文](README.md)

Loka administrilo de retumilaj profilaroj kun fingrospuroj, kun du motoroj por macOS (arm64): Rust-daemon, REST API, CLI, Playwright/CDP-sesia konservado kaj Tauri 2 labortabla GUI, bazita sur **Camoucat (Firefox)** kaj **fingerprint-chromium (Chrome)**.

`catman` estas unue loka kaj konstruita por facila aŭtomatigo fare de agentoj. Ĝi elmetas `127.0.0.1`-an REST API kun Bearer-akreditilo, CLI-komandojn, Playwright/CDP-sesiajn helpilojn kun aŭtomata konservado de stato, kaj malpezan Tauri 2 labortablan GUI.

> 🎬 Video (AI 本相 EP18, ĉine): [自动化接口要付费？我们用 Agent 做了一个开源浏览器管理器](https://www.youtube.com/watch?v=q9vNCID8rrw)

---

## Trajtoj

- **Unueca administrado de du motoroj**: ĉiu profilo elektas sian motoron per la kampo `engine`:
  - `camoucat` (apriora, bazita sur Firefox / Camoucat): eltiras kaj konservas fingrospurajn presetaĵojn per Python-flanka servilo kaj elmetas Playwright WebSocket (`ws://127.0.0.1:<port>/camoucat`).
  - `chrome` (bazita sur `fingerprint-chromium` 148 arm64): lanĉata rekte de la Rust-daemon en aparta proceza grupo, kun determinisma `chrome_seed` kaj CDP-fina punkto (`http://127.0.0.1:<port>`).
- **Loka REST API + CLI**: `catman serve` aŭskultas ĉe `127.0.0.1:41080` kaj servas `/v1/*`; la ĵetono estas konservata ĉe `~/.config/catman/token` kun permesoj `0600`. CLI kaj GUI estas malpezaj klientoj.
- **Fail-closed prokuro**: profilo kun prokuro rulas `proxy-check` antaŭ `launch` por kontroli konekteblon kaj geo-metadatumojn; neatingebla prokuro redonas `409 PROXY_UNREACHABLE` kaj neniam falas al rekta konekto.
- **Sesia konservado trans restartoj**:
  - Motoro `camoucat` konservas kaj restarigas kuketojn/`localStorage` per `GET/PUT/DELETE /v1/profiles/{id}/storage-state` kaj `scripts/catman_session.py`.
  - Motoro `chrome` uzas apartan uzantdosierujon `<data_dir>/chrome-profiles/<id>/` kaj gracan `SIGTERM`-halton, por ke Chromium elskribu denaskajn kuketojn/`localStorage`.
- **Komparo de detektestoj kaj stabilec-kontroloj**: `scripts/detector_check.py` vizitas plurajn detektestojn kaj subtenas du-ranĝan `--compare`-kontrolon.
- **Malpeza Tauri 2 labortabla GUI**: sen antaŭaĵa pakilo (nur HTML/CSS/JS), kun profil-administrado, prokur-kontroloj, lanĉo/halto, unuklika kopiado de finpunktoj kaj forigo de konservita stato.

---

## Arkitekturo

```text
Aŭtomatiga kliento / uzanto
  ├─ CLI:        catman profile new / launch / stop / status ...
  ├─ Tauri GUI:  catman-gui.app (senkoda fasado + malpeza Rust-prokuro)
  └─ Playwright:
        ├─ engine=camoucat → playwright.firefox.connect(ws://127.0.0.1:<port>/camoucat)
        └─ engine=chrome   → playwright.chromium.connect_over_cdp(http://127.0.0.1:<port>)
                                ▲
                                │ HTTP (127.0.0.1:41080, Bearer token)
                                ▼
                    catman serve (Rust / axum)
                      ├─ engine=camoucat → spawn $CATMAN_PYTHON sidecar/catman_sidecar.py
                      └─ engine=chrome   → spawn Chromium-148 (process_group=0, poll /json/version)
```

---

## Antaŭkondiĉoj

- **Operaciumo**: macOS arm64 (Apple Silicon)
- **Rust**: Cargo ≥ 1.78 (`Cargo.lock` uzas formaton 4; pli alta MSRV ne estis aparte kontrolita)
- **Python**: ≥ 3.11 (la fiksita aro estis kontrolita sur macOS arm64 / CPython 3.14). `requirements.lock` fiksas Camoucat 0.5.12, camoucore 0.8.3, Playwright 1.62.0 kaj iliajn transitajn dependaĵojn; elektu la interpretilon per `CATMAN_PYTHON` (`catman` apriore uzas `python3`)
- **Node.js**: ≥ 18 (**nur bezonata por konstrui la Tauri-GUI el fontokodo**; ne bezonata por CLI/daemon/Playwright)
- **curl**: sistema `curl` (uzata de flanka `proxy-check` kaj GeoIP-elira serĉo)

---

## Rapida Komenco

Konstruu `catman`, preparu almenaŭ unu motoron (Camoucat per Python-medio aŭ la `fingerprint-chromium`-dosiero), lanĉu la daemonon per `catman serve`, kreu profilon, lanĉu ĝin, poste konektiĝu per Playwright aŭ la Tauri-GUI.

### 1. Konstrui la ĉefan dosieron kaj ruli senretajn kontrolojn

```bash
cargo build --release
cargo test
```

### 2. Prepari retumilan motoron (unu aŭ ambaŭ)

#### Motoro A: Camoucat (apriora)

Uzu apartan Python-medion, por ne malpurigi la sisteman Python:

```bash
python3 -m venv .venv
source .venv/bin/activate
pip install -U pip
pip install -r requirements.lock
camoucat fetch

export CATMAN_PYTHON="$(pwd)/.venv/bin/python"
```

#### Motoro B: Chrome (`fingerprint-chromium` 148)

> Ĉi tiu deponejo **ne distribuas** ajnajn retumilajn dosierojn. Elŝutu ilin de la supra fonto.

1. Iru al [`adryfish/fingerprint-chromium` Releases](https://github.com/adryfish/fingerprint-chromium/releases) kaj elŝutu la macOS arm64-pakaĵon por **`148.0.7778.215`** (`148.0.7778.215-1.1_macos.dmg`).
2. Kontrolu la SHA-256-kontrolsumon (atendata):
   ```text
   b72f091e2e1a7583eed389c4b8e3534ed355e568af8c8bbf8fc30a25e23ca679
   ```
   ```bash
   shasum -a 256 148.0.7778.215-1.1_macos.dmg
   ```
3. Muntu la `.dmg` kaj kopiu `Chromium.app` al iu ajn apriora serĉloko (konservante la plenumrajton de `Contents/MacOS/Chromium`):
   - Rekomendate en la deponejo: `engines/Chromium-148.app`
   - Aŭ tutmonde: `$HOME/.local/share/catman/engines/Chromium-148.app`
   - Aŭ eksplicite per: `export CATMAN_CHROME_BIN="/path/to/Chromium-148.app/Contents/MacOS/Chromium"`

   `catman` serĉas en ĉi tiu ordo (se `CATMAN_CHROME_BIN` estas agordita sed mankas, ĝi malsukcesas per `500 ENGINE_NOT_FOUND` kaj neniam silente fallas):
   1. `$CATMAN_CHROME_BIN`
   2. `<exe_dir>/../engines/Chromium-148.app/Contents/MacOS/Chromium`
   3. `<exe_dir>/../../engines/Chromium-148.app/Contents/MacOS/Chromium`
   4. `$HOME/.local/share/catman/engines/Chromium-148.app/Contents/MacOS/Chromium`

> **Kial Chrome bezonas `--use-mock-keychain --password-store=basic`**: en macOS Chromium aliras la sisteman ŝlosilaron `Chromium Safe Storage` por ĉifri kuketojn kaj akreditilojn. Seninterakcia lanĉo de aparta `--user-data-dir` montras modalan sisteman dialogon kaj blokas la retumilon. Ambaŭ flagoj evitas la dialogon, dum graca halto (`SIGTERM`) elskribas lokajn kuketojn.

### 3. Lanĉi la daemonon kaj krei profilojn

Lanĉu la daemonon en terminalo 1 (se vi uzas Camoucat, eksportu `CATMAN_PYTHON` en ĉi tiu terminalo):

```bash
export CATMAN_PYTHON="/path/to/venv/bin/python"
./target/release/catman serve --port 41080
```

Uzu la CLI-on en terminalo 2 (anstataŭigu la prokuron per via propra; ĉi-sube estas lokokupiloj):

```bash
# Statuso
./target/release/catman status

# Krei Camoucat-profilon
./target/release/catman profile new --name work-ff --engine camoucat --os macos --proxy socks5://127.0.0.1:1080

# Krei Chrome-profilon
./target/release/catman profile new --name work-chrome --engine chrome --os macos --proxy socks5://127.0.0.1:1080

# Lanĉi profilon (redonas ws aŭ cdp finpunkton)
./target/release/catman launch <profile_id>
```

### 4. Konektiĝi per Playwright

Uzu la enkonstruitan sesian helpilon (aŭtomate traktas `ws`/`cdp` kaj konservas `storage_state` ĉe eliro):

```bash
$CATMAN_PYTHON scripts/catman_session.py <profile_id> --url https://example.com --stop-on-exit
```

Aŭ rekte uzu `open_session` en Python:

```python
from scripts.catman_session import open_session

with open_session("<profile_id>", url="https://example.com", stop_on_exit=True) as sess:
    print(sess.engine, sess.page.title())
```

### 5. Konstrui kaj malfermi la Tauri-GUI (laŭvola)

```bash
cd gui
npm ci
npx tauri build
open src-tauri/target/release/bundle/macos/catman-gui.app
```

`catman-gui.app` estas **malpeza kliento**: ĝi ne pakas la daemonon, la Python-flankan servilon aŭ retumilajn nukleojn. Antaŭ lanĉo, certigu ke `catman` estas trovebla per `CATMAN_BIN`, `~/.local/bin` aŭ `PATH`; la daemono ankoraŭ devas trovi la Camoucat-servilon per `CATMAN_PYTHON` / `CATMAN_SIDECAR` (aŭ apudaj dosierujoj de la plenumebla dosiero). `CATMAN_DEV_ROOT` nur bezonatas ene de fontokoda laborkopio. Se la daemono mankas, la GUI montras klaran eraron; vi ankaŭ povas mane ruli `catman serve --port 41080`.

---

## Konataj Limigoj

- **La kapabloj de la motoroj malsamas**:
  - `camoucat` (Firefox): konservas kuketojn kaj `localStorage` per `storage_state`; la preseta resumo de `GET /v1/profiles/{id}/fingerprint` povas iomete malsami de la efektivigaj valoroj post enmeto.
  - `chrome` (Chromium): dependas de aparta `user-data-dir` por denaska konservado; ĝi ne subtenas la Firefox-presetan strukturon de Camoucat, kaj `GET /v1/profiles/{id}/fingerprint` redonas `chrome_seed` kaj klarigan tekston.
- **WebGL-metadatumoj ne estas ŝajnigeblaj en macOS**: sur Apple Silicon macOS, `fingerprint-chromium` ankoraŭ malkaŝas la realan GPU-dekodilon de la gastiganto (ekzemple `Google Inc. (Apple)` / `ANGLE Metal Renderer: Apple M2`).
- **Chromium fiksita al 148**: `fingerprint-chromium` 150 ne havas macOS-konstruaĵon; la projekto estas fiksita al `148.0.7778.215`.
- **ad-hoc subskribo, ne atestita**: elŝutita `Chromium-148.app` kaj loke konstruita `catman-gui.app` estas ad-hoc subskribitaj kaj ne atestitaj de Apple Developer; traktu Gatekeeper-alvertojn aŭ resubskribu loke laŭ bezono.
- **Unuuzanta loka ilo**: sen nuba sinkronizado, multuzanta aŭtentikigo aŭ teameco.
- **stato-snapŝotoj ne estas denaskaj retumilaj datumoj**: `DELETE /storage-state` nur forigas la JSON-snapŝoton de Camoucat kaj pliigas la revizion (malnova sesio kun `If-Match` ricevas `412`); ĝi ne fermas kurantan retumilon aŭ ne forigas la denaskan `chrome-profiles/<id>/` de Chrome.
- **Aplikeblo de `start_urls`**: Chrome malfermas la agorditajn `start_urls` ĉe `launch` (eksplicita `url` en peto prioritatiĝas); krudaj Camoucat-WebSocket-klientoj mem devas navigi, dum `scripts/catman_session.py` malfermas ilin en nova kunteksto.
- **GUI-distribuado**: konstruita GUI ne inkluzivas la daemonon/servilon/motoron; kiam vi distribuas aŭ movas `.app`, provizu tiujn dependaĵojn kaj agordu vojojn.
- **Elirkodoj de la detekta skripto**: `detector_check.py` redonas `0` kiam la specimenoj estas kompletaj kaj samaj en ambaŭ ranĝoj, `2` kiam kompletaj sed ŝanĝiĝis, kaj `3` kiam necesaj specimenoj aŭ detektestoj malsukcesas kaj la rezulto estas `inconclusive`.

---

## Jura kaj Responsema Uzado

- Uzu ĉi tiun ilon **nur** por administri apartajn profilojn de kontoj kiujn vi laŭleĝe posedas, aŭ por testado kaj esplorado kun eksplicita skriba permeso.
- Ĉi tiu projekto ne promesas "preterpasi ĉiun riskokontrolon" aŭ "preterpasi kontraŭ-botajn/kontraŭ-rampajn sistemojn"; detektaj rezultoj nur priskribas fingrospuran konsistencon observitan je aparta tempo kaj medio.
- Uzantoj portas ĉian juran kaj konformecan respondecon por sia uzado de ĉi tiu ilo.

---

## Dokumentaro

| Dokumento | Enhavo |
|---|---|
| [docs/overview.md](docs/overview.md) | Projekt-pozicio, du-motora modelo kaj ĉefaj principoj |
| [docs/architecture.md](docs/architecture.md) | Havenoj/ĵetono/datumdosierujoj, mediaj variabloj kaj motoraj argumentaroj |
| [docs/cli-api.md](docs/cli-api.md) | Kompleta referenco de CLI kaj REST API (`/v1/*`) |
| [docs/cookbook.md](docs/cookbook.md) | `open_session`, CDP-konektoj, fail-closed prokuro kaj detektaj komparoj |
| [docs/limits.md](docs/limits.md) | Mezuritaj detektaj bazlinioj, atendataj malsukcesoj kaj inĝenieraj limigoj |
| [docs/development-log.md](docs/development-log.md) | Evoluo, teknologiaj elektoj, kaptiloj kaj etapaj resumoj |
| [CHANGELOG.md](CHANGELOG.md) | Eldona historio |
| [CONTRIBUTING.md](CONTRIBUTING.md) | Testaj pordegoj kaj kontribua gvidilo |
| [SECURITY.md](SECURITY.md) | Sekureca arkitekturo kaj raportado de vundeblecoj |

---

## Permesilo

La fontokodo de ĉi tiu deponejo estas sub la [MIT License](LICENSE) (Copyright (c) 2026 catman contributors).  
Triapartaj komponantoj kaj aparte elŝutitaj retumilaj nukleoj restas sub siaj propraj permesiloj; vidu [NOTICE](NOTICE).
