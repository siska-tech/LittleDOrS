# LittleSorcery Translator Guide — Adding a New Language Without Rust

You do **not** need to read Rust code, install an ARM toolchain, or understand LittleDOʳS Core internals to translate LittleSorcery or a third-party scenario into a new language.

## Step 1: Extract a Scenario Translation Template

Run `littlesorcery-cli extract-strings` on any scenario JSON + compiled `.LSC`:

```powershell
littlesorcery-cli extract-strings `
  scenarios\001-forgotten-sanctuary\scenario.json `
  target\out\SCEN001.LSC `
  scenarios\001-forgotten-sanctuary\lang\fr.json
```

This creates a clean JSON template containing all 61 scenario strings keyed by semantic IDs (`scenario.title`, `area.0.name`, `room.0.name`, `item.0.name`, `dlg.0.line1`, etc.).

## Step 2: Copy & Translate the Engine UI File

Copy `i18n/ui.en.json` to `i18n/ui.fr.json` and edit the header + `"strings"` map:

```json
{
  "format": "littlesorcery-ui-lang-v1",
  "lang": "fr",
  "native_name": "Français",
  "translator": "Your Name",
  "license": "MIT / Apache-2.0",
  "font": "LittleDO Text (OFL-1.1)",
  "strings": {
    "ui.menu.new_game": "Nouvelle Aventure",
    "ui.menu.continue": "Continuer"
  }
}
```

### Authoring Rules for Translators
1. **Use Unicode NFC** (precomposed accented letters such as `é`, `ệ`, `ừ`, `ắ` — never decomposed combining accents). The compiler checks NFC automatically.
2. **Preserve placeholders** (`{0}`, `%d`, `[F5]`, `[Del/C]`) if present in the English reference.
3. **Respect 320×176 UI width budgets**:
   - Top HUD area name (`area.*.name`): `<= 96 px` (~11 Latin chars or 5–6 CJK chars).
   - Inventory item name (`item.*.name`): `<= 128 px` (~15 Latin chars or 7–8 CJK chars).
   - Ability banner lines (`ability.*.desc1/2`): `<= 272 px` (~33 Latin chars or 16–17 CJK chars).
   - NPC dialogue lines (`dlg.*.line1/2`): automatically wrapped and paginated across 2-line pages with word boundaries and Japanese kinsoku rules!

## Step 3: Compile & Validate Your Language Pack (`.LSL`)

```powershell
littlesorcery-cli compile-lang `
  i18n\ui.fr.json `
  scenarios\001-forgotten-sanctuary\lang\fr.json `
  scenarios\001-forgotten-sanctuary\scenario.json `
  target\out\SCEN001.LSC `
  ..\..\sdk\template\assets\phase9\mixed.ldf `
  target\out\lang\FR.LSL
```

The compiler automatically performs **7 quality gates**:
1. Duplicate JSON key detection
2. Missing key & unused/unknown key detection
3. Placeholder parity verification
4. Unicode NFC validation
5. Automatic minimal glyph subsetting from `mixed.ldf` + 100% font coverage check
6. Per-slot UI pixel-width overflow warnings
7. CRC32 sealing & self-validation through the engine's untrusted `LangPack::parse`

## Step 4: Visually Inspect Real-Engine Screenshots

Capture real-engine screenshots (`render-shots-i18n`) and inspect every screen (Title, Language Select, Scenario Select, Village, NPC Dialogue, Inventory, Ability Banner, Automap, Boss Battle, Scenario Clear) before sharing your `.LSL` pack.

## Step 5: Deploy to SD Card

Put the compiled `.LSL` file into `lang/` on the SD card, beside `bin/LSORCERY.XAP` and `scenarios/SCEN001.LSC`. The engine needs no new build.
