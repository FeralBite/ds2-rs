# Dark Souls II: Scholar of the First Sin — Exact RPG Math Specification

This specification documents the exact *Dark Souls II: Scholar of the First Sin* (SotFS) RPG formulas, piecewise breakpoints, IEEE-754 `f32` precision rules, and integer rounding/truncation behavior implemented in `ds2-core`.

---

## 1. Primary Attributes & Derived Character Pools

### 1.1 Starting Class Baseline (Deprived, SL 1)
All nine primary attributes (`VGR`, `END`, `VIT`, `ATN`, `STR`, `DEX`, `ADP`, `INT`, `FTH`) start at `6` for Deprived (Soul Level 1, 54 total attribute points).

### 1.2 Maximum HP (`u32`)
Max HP is an exact integer sum of a `500` base, `VGR` tiers, and passive contributions from all other 8 attributes:

- **Base HP**: `500`
- **Vigor (`VGR`, clamped to `0..=99`)**:
  - `1..=20`: `+30` HP per point
  - `21..=50`: `+20` HP per point
  - `51..=99`: `+5` HP per point
- **Each of the 8 non-Vigor attributes (`END`, `VIT`, `ATN`, `STR`, `DEX`, `ADP`, `INT`, `FTH`, each clamped to `0..=99`)**:
  - `1..=20`: `+2` HP per point
  - `21..=50`: `+1` HP per point
  - `51..=99`: `+0` HP per point

**Checkpoints**:
- Deprived (all `6`): `500 + 6*30 + 8*(6*2) = 500 + 180 + 96 = 776`
- All `10`: `500 + 10*30 + 8*(10*2) = 960`
- All `20`: `500 + 20*30 + 8*(20*2) = 1420`
- All `50`: `500 + 600 + 30*20 + 8*(40 + 30*1) = 2260`
- All `99` (SL 838): `500 + 600 + 600 + 49*5 + 8*70 = 2505`

### 1.3 Maximum Stamina (`u32`)
Governed by `END` (clamped to `0..=99`):
- **Base**: `80`
- `1..=20`: `+2` per point (`120` at `END = 20`)
- `21..=98`: `+1` per point (`198` at `END = 98`)
- `99`: `+2` (`200` at `END = 99`)
- Deprived (`END = 6`): `80 + 12 = 92`

### 1.4 Maximum Equip Load (`f32`)
Governed by `VIT` (clamped to `0..=99`) in single-precision `f32`:
- **Base**: `38.5_f32`
- `1..=29`: `+1.5_f32` per point (`47.5_f32` at Deprived `VIT = 6`; `82.0_f32` at `VIT = 29`)
- `30..=49`: `+1.0_f32` per point (`102.0_f32` at `VIT = 49`)
- `50..=70`: `+0.5_f32` per point (`112.5_f32` at `VIT = 70`)
- `71..=98`: `+0.5_f32` per 2 levels (`((vit - 70) / 2) as f32 * 0.5_f32`, `119.5_f32` at `VIT = 98`)
- `99`: `120.0_f32`

Equipment-load-boosting rings and gear (e.g., Royal Soldier's Ring `+10% / +15% / +20%`, Dragon Rings `+5% / +7.5% / +12.5%`) stack **multiplicatively** in `f32`:
```
max_equip_load = base_max_equip_load * prod_i(1.0_f32 + bonus_ratio_i)
```

### 1.5 Natural Poise (`f32`)
Natural poise is governed by `n = min(END, ADP).min(99)`, evaluated in integer tenths and divided by `10.0_f32` to avoid `0.1_f32` accumulation drift:
- `1..=30`: `+3` tenths (`+0.3`) per point (`9.0_f32` at `n = 30`; `1.8_f32` at Deprived `6`)
- `31..=50`: `+2` tenths (`+0.2`) per point (`13.0_f32` at `n = 50`)
- `51..=99`: `+1` tenth (`+0.1`) per point (`17.9_f32` at `n = 99`)

### 1.6 Natural Physical Defense (`u32`)
Governed by `sum = END.min(99) + VIT.min(99) + STR.min(99) + DEX.min(99)` (`4..=396`), piecewise linear in `f32` and truncated with `.floor() as u32`:
- `sum <= 4`: `50.0_f32`
- `4 < sum <= 84`: `50.0 + (sum - 4) * (20.0 / 80.0)` (at `sum = 24`, Deprived: `55.0 -> 55`; at `sum = 84`: `70`)
- `84 < sum <= 160`: `70.0 + (sum - 84) * (65.0 / 76.0)` (at `sum = 160`: `135`)
- `160 < sum <= 200`: `135.0 + (sum - 160) * (20.0 / 40.0)` (at `sum = 200`: `155`)
- `200 < sum <= 396`: `155.0 + (sum - 200) * (45.0 / 196.0)` (at `sum = 396`: `200`)

### 1.7 Powerstance Requirements
Powerstance requires `1.5x` the weapon's `STR` and `DEX` requirements using integer floor division:
```
can_powerstance = STR >= (req_str * 3) / 2 && DEX >= (req_dex * 3) / 2
```

---

## 2. Agility (`ATN`/`ADP`) & Exact 60 FPS Roll / Backstep I-Frame Tables

### 2.1 Piecewise Agility Formula (`f32` -> `u32`)
Clamp `atn = ATN.min(99)` and `adp = ADP.min(99)`. Let `x = (atn + 3 * adp) as f32` (`0.0..=396.0`):

- **`x <= 20.0`**: `agility_f32 = 85.0_f32`
- **`20.0 < x <= 120.0`**: `agility_f32 = 80.0_f32 + x * 0.25_f32` (reaches `110.0` softcap at `x = 120.0`)
- **`120.0 < x <= 396.0`**: `agility_f32 = 110.0_f32 + (x - 120.0_f32) * (10.0_f32 / 276.0_f32)` (reaches `120.0` exclusively at `ATN = 99, ADP = 99` where `x = 396.0`; `98/99` yields `119.96377 -> 119`)

Displayed/table-lookup integer Agility is `agility_f32.floor().clamp(85.0, 120.0) as u32`.
For Deprived (`ATN = 6, ADP = 6`): `x = 24.0 -> 80.0 + 6.0 = 86`.

### 2.2 Roll I-Frames (Active from Frame `0`)
SotFS runs its simulation at 60 FPS while internal animation i-frame steps follow the 30 Hz engine table (`frames_60fps = frames_30fps * 2`). Roll invulnerability begins on **frame 0**.

| Agility (`AGL`) | 30 Hz Engine Frames | 60 FPS Frames | Duration (s) |
| :--- | :---: | :---: | :---: |
| `<= 85` | 5 | 10 | 0.1667 |
| `86..=87` | 8 | 16 | 0.2667 |
| `88..=91` | 9 | 18 | 0.3000 |
| `92..=95` | 10 | 20 | 0.3333 |
| `96..=98` | 11 | 22 | 0.3667 |
| `99..=104` | 12 | 24 | 0.4000 |
| `105..=110` | 13 | 26 | 0.4333 |
| `111..=113` | 14 | 28 | 0.4667 |
| `114..=115` | 15 | 30 | 0.5000 |
| `>= 116` | 16 | 32 | 0.5333 |

### 2.3 Backstep I-Frames (8 Vulnerable Startup Frames @ 60 FPS)
Backstep invulnerability begins after **4 vulnerable startup frames @ 30 Hz** (**8 frames @ 60 FPS**, `0.1333s`), i.e., active on 0-indexed 60 FPS frames `[8, 8 + backstep_iframes_60fps)`.

| Agility (`AGL`) | 30 Hz Engine Frames | 60 FPS Frames | Active Window @ 60 FPS | Duration (s) |
| :--- | :---: | :---: | :---: | :---: |
| `<= 86` | 3 | 6 | `[8, 14)` | 0.1000 |
| `87..=90` | 5 | 10 | `[8, 18)` | 0.1667 |
| `91..=99` | 6 | 12 | `[8, 20)` | 0.2000 |
| `100..=107` | 7 | 14 | `[8, 22)` | 0.2333 |
| `108..=112` | 8 | 16 | `[8, 24)` | 0.2667 |
| `>= 113` | 9 | 18 | `[8, 26)` | 0.3000 |

---

## 3. Weapon Attack Rating (AR) & Stat Bonus (`BNS`) Curves

### 3.1 Single-Stat Bonus Curve (`STR`, `DEX`, `Magic/INT`, `Lightning/FTH`)
Let `s = stat.clamp(1, 99) as f32`. The bonus (`50..=200`) is piecewise linear in `f32` and truncated with `.floor() as u32`:
- `(1.0, 50.0) -> (10.0, 57.5)`: `6 -> 54`, `10 -> 57`
- `(10.0, 57.5) -> (20.0, 80.0)`: `20 -> 80`
- `(20.0, 80.0) -> (30.0, 102.5)`: `30 -> 102`
- `(30.0, 102.5) -> (40.0, 140.0)`: `40 -> 140` *(primary softcap)*
- `(40.0, 140.0) -> (50.0, 155.0)`: `50 -> 155`
- `(50.0, 155.0) -> (99.0, 200.0)`: `99 -> 200`

### 3.2 Fire Attack Bonus Curve (`(INT + FTH) / 2`)
Let `avg = (INT.min(99) + FTH.min(99)) as f32 * 0.5_f32` (clamped to `1.0..=99.0`), floored to `u32`:
- `avg <= 1.0`: `50.0`
- `1.0 < avg <= 2.0`: `50.0 + (avg - 1.0) * 4.5`
- `2.0 < avg <= 10.0`: `54.5 + (avg - 2.0) * 2.25` (`avg = 6 -> 63`, `avg = 10 -> 72`)
- `10.0 < avg <= 20.0`: `72.0 + (avg - 10.0) * 4.5` (`avg = 15 -> 94`, `avg = 20 -> 117`)
- `20.0 < avg <= 30.0`: `117.0 + (avg - 20.0) * 3.0` (`avg = 30`, i.e., `INT + FTH = 60` softcap -> `147`)
- `30.0 < avg <= 40.0`: `147.0 + (avg - 30.0) * 0.8` (`avg = 40 -> 155`)
- `40.0 < avg <= 50.0`: `155.0 + (avg - 40.0) * 0.75` (`avg = 50 -> 162`)
- `50.0 < avg <= 99.0`: `162.5 + (avg - 50.0) * (37.5 / 49.0)` (`avg = 99 -> 200`)

### 3.3 Dark Attack Bonus Curve (`min(INT, FTH)`)
Let `d = INT.min(FTH).clamp(1, 99) as f32`, floored to `u32`:
- `d <= 1.0`: `50.0`
- `1.0 < d <= 2.0`: `50.0 + (d - 1.0) * 4.5`
- `2.0 < d <= 10.0`: `54.5 + (d - 2.0) * 2.25` (`d = 6 -> 63`, `d = 10 -> 72`)
- `10.0 < d <= 30.0`: `72.0 + (d - 10.0) * 4.5` (`d = 20 -> 117`, `d = 30` softcap -> `162`)
- `30.0 < d <= 50.0`: `162.5 + (d - 30.0) * 0.75` (`d = 40 -> 170`, `d = 50 -> 177`)
- `50.0 < d <= 99.0`: `177.5 + (d - 50.0) * (22.5 / 49.0)` (`d = 99 -> 200`)

### 3.4 Weapon AR Calculation & Unmet Requirements
- **Base Damage at Reinforcement Level `L`** (`0..=max_level`):
  ```
  base(L) = base_0 + (base_max - base_0) * (L as f32 / max_level as f32)
  ```
- **Scaling Multipliers**:
  - `WEAPON_STATS_AFFECT_PARAM` provides per-level `f32` scaling ratios (values `> 5.0` are normalized by `/ 100.0`).
  - Canonical letter-grade baseline multipliers (`ScalingGrade`):
    - **STR**: `S = 1.00`, `A = 0.80`, `B = 0.55`, `C = 0.35`, `D = 0.20`, `E = 0.05`, `None = 0.00`
    - **DEX**: `S = 0.60`, `A = 0.45`, `B = 0.35`, `C = 0.25`, `D = 0.15`, `E = 0.05`, `None = 0.00`
    - **Elemental (Magic/Fire/Lightning/Dark)**: `S = 1.00`, `A = 0.75`, `B = 0.50`, `C = 0.30`, `D = 0.15`, `E = 0.05`, `None = 0.00`
- **Channel AR**:
  - `phys_ar = base_phys + str_bns * str_mult + dex_bns * dex_mult`
  - `elem_ar[c] = base_elem[c] + elem_bns[c] * elem_mult[c]`
- **Two-Handing & Unmet Requirements**:
  - Two-handing doubles effective `STR` (`STR * 2`) for the **requirement check** (`effective_str >= req_str`), without altering `STR BNS`.
  - If physical requirements (`STR` or `DEX`) are unmet, physical scaling is replaced by `-0.40 * base_phys * missing_ratio.clamp(0.0, 1.0)` (clamped to `>= 0.0`). Similarly for `INT` (Magic/Fire/Dark) and `FTH` (Lightning/Fire/Dark).

---

## 4. Defense Mitigation, Counter Damage, & Sweet-Spot Multipliers

### 4.1 Physical Defense (Flat Reduction)
- `raw_phys = packet.physical.max(0.0) * packet.motion_multiplier`
- `def = target.defense.physical_def_for(packet.physical_type).max(0.0)`
- `flat_reduction = 0.2_f32 * def` (`2` damage reduced per `10` physical defense)
- Chip-damage floor (prevents 100% physical immunity): if `raw_phys > 0.0`,
  ```
  mitigated_phys = (raw_phys - flat_reduction).max(raw_phys * 0.10_f32)
  ```

### 4.2 Elemental Defense (Linear Percentage Mitigation)
- Total defense points for channel `c` (`Magic`, `Fire`, `Lightning`, `Dark`):
  ```
  total_pts = (target.defense.innate_elemental_def + target.defense.elemental_def[c]).max(0.0)
  ```
  where player `innate_elemental_def = 100.0_f32` (`10%` baseline mitigation).
- `mitigation_ratio = (total_pts / 1000.0_f32).clamp(0.0_f32, 0.99_f32)` (`10` points = `1%`; `990+` total points = `99%` hard cap).
- `mitigated_elem[c] = packet.elem[c].max(0.0) * packet.motion_multiplier * (1.0_f32 - mitigation_ratio)`.

### 4.3 Post-Defense Counter & Sweet-Spot Multipliers
- **Counter Hit**: active when `target.fsm.state()` is `ActionState::Attack { .. }` (or explicitly forced).
  - `counter_mult = (counter_strength.max(100) as f32 / 100.0_f32) * leo_mult`
  - `leo_mult = 1.125_f32` when `leo_ring_active && physical_type == Thrust`, else `1.0_f32`.
- **Sweet-Spot Zone**:
  - `Standard` / `CloseShaft`: `1.0_f32`
  - `SweetSpot` (e.g., Halberd blade): `1.125_f32` (`9/8`)
  - `LateSourSpot` (shaft/whiff): `0.8_f32` (`4/5`)
- **Final Damage**:
  - `final_phys = mitigated_phys * counter_mult * sweet_spot_mult`
  - `final_elem = sum_c(mitigated_elem[c]) * sweet_spot_mult`
  - `hp_damage = if has_positive_damage { (final_phys + final_elem).floor().max(1.0_f32) as i32 } else { 0 }`

---

## 5. Equip Load Percentage Curves

Let `load_pct = if max_equip_load > 0.0 { (equipped_weight.max(0.0) / max_equip_load) * 100.0_f32 } else { 120.0_f32 }`.

### 5.1 Roll Tiers
- `load_pct <= 70.0_f32`: `Fast` (`70.0%` inclusive is fast/normal roll)
- `70.0_f32 < load_pct < 100.0_f32`: `Fat` (slow recovery, reduced distance)
- `100.0_f32 <= load_pct < 120.0_f32`: `Overburdened` (rolling disabled)
- `load_pct >= 120.0_f32`: `Encumbered` (rolling and sprinting disabled)

### 5.2 Roll Distance Multiplier (`f32`)
- `0%..=10%`: linear `1.00 -> 0.95`
- `10%..=30%`: linear `0.95 -> 0.90`
- `30%..=50%`: linear `0.90 -> 0.80`
- `50%..=70%`: linear `0.80 -> 0.65`
- `70% < pct < 100%`: `0.65` (fat-roll animation)
- `>= 100%`: `0.0` (cannot roll)

### 5.3 Stamina Recovery Rate (`f32` points/sec)
Base stamina recovery at `0%` equip load is `51.9_f32` points/sec. The equip-load penalty multiplier `mult` is continuous piecewise linear:
- `0%..=30%`: `1.0 - 0.0025 * pct` (`0.925` at `30%` -> `48.0075/s`)
- `30%..=70%`: `0.925 - 0.006875 * (pct - 30.0)` (`0.7875` at `50%` -> `40.87125/s`; `0.65` at `70%` -> `33.735/s`)
- `70%..=100%`: `0.65 - 0.01 * (pct - 70.0)` (`0.35` at `100%` -> `18.165/s`)
- `100%..=120%`: `0.35 - 0.0075 * (pct - 100.0)` (`0.20` at `120%` -> `10.38/s`)
- `> 120%`: `0.20` floor (`10.38/s`)

With additive stamina-recovery gear bonuses (`bonus_ratio`, e.g. Chloranthy Ring):
```
stamina_regen_per_sec = 51.9_f32 * mult * (1.0_f32 + bonus_ratio)
```

---

## 6. Poise, Hyper-Armor, & Regeneration Timers

- **Hyper-Armor**: When `hyper_armor_active && fsm.is_attack_active()`, incoming `poise_damage` is multiplied by `0.5_f32`.
- **Poise Break**: When `effective_poise_damage > 0.0` reduces `target.poise <= 0.0`, `poise_broken = true`, `target.poise` immediately resets to `target.defense.max_poise`, and `target.fsm` transitions to `ActionState::Stagger { remaining_frames: 24 }`.
- **Passive Regeneration**: While alive and `target.poise < target.defense.max_poise`, poise regenerates continuously at **`0.56_f32` poise/sec** (`0.56_f32 / 60.0_f32` per 60 Hz frame) with no post-hit delay timer.
