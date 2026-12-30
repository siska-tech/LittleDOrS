# LittleSorcery Art Direction

**Target Platform:** PicoCalc RP2350 GENERAL — Native `320×320` RGB565 (scanline-streamed, `0 B` PSRAM, `0 B` dynamic heap)  

---

## 1. Visual Philosophy

LittleSorcery targets the aesthetic of **"a late-1980s to early-1990s Golden Age Japanese PC fantasy action RPG faithfully evolved for a modern 320×320 microcontroller handheld"**:

- **Reference Era & Sensibility:** *Sorcerian*, *Dragon Slayer IV*, *Xanadu*, *Ys I & II*, *Maze of Galious*, *Castlevania* (16-bit gothic architecture & figure-ground contrast), and *P/ECE Black Wings* (expressive dialogue bust portraits alongside crisp dark-fantasy HUD/windows).
- **100% Original Execution:** All palettes, characters, 48×48 NPC portraits, boss sprites, 40-tile architectural tilesets, parallax layers, VFX, and UI ornaments are authored originally for LittleSorcery—zero copied sprites, backgrounds, logos, or private-game assets.
- **Craft over Brute-Force Resolution:** Every visual asset is palette-indexed (`4bpp`, 16 colors per slot, index `0` transparent, index `1` crisp dark ink outline `#0e0a14`) so silhouettes remain immediately readable at PicoCalc physical display scale (`~4 inches`).

---

## 2. Character & Boss Design Language

To resolve the small relative scale of 16×16 sprites on a full `320×320` canvas without breaking existing physics hitboxes (`10×15` player, `22×26` boss) or room geometry:

- **Composite `16×24` Hero & NPCs:**
  - **Hero Spellblade:** Upgraded to `16×24` (`0..8` lower body/cloak/boots + `45..53` upper cobalt hood, windswept brown hair, crimson scarf collar). Feet stay anchored identically on the floor (`y + 15`) while silhouette height grows by +50%.
  - **Village NPCs:** Elder Rowan (`29+56`, crimson hood, silver beard, gilded staff), Blacksmith Bram (`30+57`, crimson bandana, brawny arms, leather apron, forge hammer), Herbalist Mira (`31+58`, emerald cloak, chestnut hair, glowing herb vial), Sage Orin / Crypt Keeper (`32+59`, indigo hood, silver beard, rune staff). Each sprite visually matches its dedicated `48×48` dialogue portrait.
- **Standard Enemies (`PAL_ENEMY`):**
  - Forest Slime (`16×16`, glossy emerald dome + specular highlight), Thorn Bat (`16×16`, wide violet membranous wings + fangs), Aqueduct Wisp (`16×16`, ethereal cyan flame + orbiting motes).
  - **Towering `16×24` Heavy Foes:** Moss Golem (`15..16 + 60..61`, moss-crowned stone crag shoulders + glowing amber eyes) and Sanctuary Sentinel (`19..20 + 62..63`, crimson helmet plume + gothic winged steel helm + kite shield + halberd).
- **Towering `48×48` (`3×3` Sub-Tile) Bosses (`PAL_BOSS`):**
  - **Bramble Warden (`64..72`):** Hand-polished `48×48` antlered elder treant wrapped in emerald thorn vines, glowing crimson eyes, and a pulsing crimson ribcage heart (`scenarios/001-forgotten-sanctuary/art/sprites/bramble_warden_48.px`).
  - **Sanctuary Aegis (`73..81`):** Hand-polished `48×48` winged obsidian-and-gold seraph guardian with radiant golden rune halo, glowing azure visor and chest diamond, swept feathered wings, and golden greatsword (`scenarios/001-forgotten-sanctuary/art/sprites/sanctuary_aegis_48.px`).
  - **Readable Attack Telegraph (`flash == 2`):** Instead of washing out the boss to a solid yellow block, telegraphs pulse the silhouette outline (`index 1`) crimson (`0xF842`) and accent runes/blades (`indices 11..15`) radiant gold (`0xFFE8`), keeping every pixel of boss detail legible during combat.

---

## 3. Data-Driven `48×48` Bust Portraits

- **Size & Format:** `48×48` pixels, `4bpp` indexed with a **dedicated per-portrait 16-color RGB565 palette** (`1,200 B` total per portrait inside optional `SEC_PORTRAITS` at `LSC1` header bytes `176..184`).
- **Streamed Directly from `SEC_PORTRAITS`:** Zero RAM copy, zero SD reads during rendering, zero audio interference.
- **Expression Support:** Elder Rowan includes both serious (`id: 29`, `elder_serious.px`) and joyful/relieved (`id: 129`, `elder_happy.px` shown upon victory) portraits; Hero Spellblade (`id: 0`, `hero.px`) appears in the gold-framed Inventory Status header.
- **Dialogue Framing (`y = 208..312`):** `52×52` double-gold frame on the left (`x = 16..68, y = 232..284`) with speaker name, gold divider, and 3 unclipped 16px UTF-8 lines (`228 px` text width) on the right—tested cleanly across EN, JA (with kinsoku), and VI (with stacked diacritics).
- **Backward Compatibility:** Legacy `LSC1` scenarios without `SEC_PORTRAITS` (e.g., `LittleSorcery 0.1.0`) and NPCs without a custom `.px` automatically fall back to a centered `2×` `16×16` sprite inside the same gold frame.

---

## 4. Five-Area Architectural & Parallax Identity

Each of the 5 areas uses its own curated 16-color palette (`PAL 0..4`), bespoke architectural tileset (`40` unique `16×16` 4bpp tiles total), and multi-layer PC-98 parallax background—while preserving 100% identical collision grids (`TileKind`):

| Area | Palette Mood | Architectural Tileset (`SEC_TILES`) | Parallax Composition |
| --- | --- | --- | --- |
| **Frontier Village** | Warm twilight slate, timber brown, amber lantern gold | Cobblestone + twilight grass (`1`), half-timber masonry (`2`), timber-framed wall (`3`), carved wooden balcony railing (`4`), iron streetlamp (`11`), timber eave (`12`) | Twinkling stars, crescent moon, mountain range, gabled cottages with stone chimneys, belltower steeples, and warm `2×2` paned amber windows |
| **Whispering Woods** | Deep emerald canopy, gnarled bark, sunlit gold | Mossy root turf (`16`), root-laced loam (`17`), gnarled cedar bark wall (`18`), organic mossy tree-branch platform (`19`), firefly blossom (`20`), canopy arch (`21`) | Scalloped leaf canopy, soft diagonal golden sunbeams, flared ancient cedar trunks with bark ribs, floor ferns, and 4 drifting animated golden fireflies |
| **Forgotten Aqueduct** | Wet cool teal stone, verdigris bronze, turquoise water | Wet moss-rimmed flagstone (`22`), bevelled damp ashlar (`23`), water-stained stone pier (`24`), moss-draped stone sluice bridge (`25`), bronze wall torch (`26`), keystone arch (`27`) | Vaulted brick ceiling, arched stone viaducts with keystone highlights, and animated cascading waterfalls with foam crests and base mist |
| **Ancient Sanctuary** | Amethyst marble, antique & royal gold, ruby/cobalt glass | Gilded amethyst marble floor (`28`), carved temple marble (`29`), fluted gilded column (`30`), ornate gilded cornice platform (`31`), hanging golden censer (`32`), pointed gothic arch (`33`) | Vaulted gilded cornice, muted luminous Gothic ruby/cobalt/amethyst stained-glass rose & lancet windows with antique bronze tracery, and fluted marble columns with gold capitals |
| **Guardian Chamber** | Volcanic obsidian, crimson embers, molten gold runes | Rune-etched obsidian floor (`34`), crimson-veined basalt (`35`), rune monolith (`36`), levitating arcane altar slab (`37`), flickering ritual brazier (`38`), obsidian seal arch (`39`) | Pulsing double-ring octagonal arcane seal mandala, stepped central obsidian altar, twin symmetrically placed flickering molten-gold ritual braziers, and glowing rune monoliths |

---

## 5. Combat VFX, Title Crest & Ending Dawn Vista

- **Combat & Magic VFX:** 2-frame gleaming cyan-white crescent Sword Slash Arc (`9`, `54`), 2-frame pulsing Flame Bolt comet (`10`, `55`), crimson-gold rim boss telegraph, and bounded particle bursts (`<= 32` active particles).
- **UI & Windows:** All gold-trimmed RPG windows feature jewel-corner filigree glints (`0xFFE8`).
- **Title Screen:** Double-height 3-tone shaded medieval gold `LITTLESORCERY` serif banner flanked by crossed golden swords over a moonlit Gothic sanctuary citadel.
- **Scenario Clear Screen:** Dedicated lightweight pixel-art **Dawn Over the Restored Sanctuary** vista (`262×66 px` golden-amber rising sun over silhouetted Frontier Village cottages and the purified Sanctuary spire) framed directly above Clear Time, Map Explored, and Foes Vanquished.

---

## 6. Reproducible Asset Pipeline

Raw AI-generated concept sheets are **never** blindly downscaled into runtime assets:

1. **Concept Sheets (Reference Only):** Not part of this source tree.
2. **Editable Indexed `.px` Sources:** Converted via `littlesorcery-cli quantize-portrait` (border flood-fill background removal, tight bust crop, sharp area resampling, 14-color perceptual k-means RGB565 quantization + reserved `#0e0a14` ink outline + despeckling) or hand-sculpted pixel-by-pixel (`bramble_warden_48.px`, `sanctuary_aegis_48.px`), then visually audited at `4×` (`192×192`) via `littlesorcery-cli preview-px`.
3. **Deterministic Binary Compilation:** `littlesorcery-cli compile` packs all `.px` portraits into `SEC_PORTRAITS`, splits `48×48` boss `.px` sources into 9×`16×16` 4bpp sub-tiles in `SEC_SPRITES`, compiles all 40 architectural tiles into `SEC_TILES`, and validates every offset, dimension, and CRC32 through the exact `#![no_std]` runtime parser.
