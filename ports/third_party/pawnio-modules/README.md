# PawnIO modules (third-party, LGPL-2.1-or-later)

These two files are the **official signed builds, unmodified**, from
[namazso/PawnIO.Modules](https://github.com/namazso/PawnIO.Modules), release **0.2.11** (2026-08-30):

| File | Size | SHA-256 | Used for |
| --- | ---: | --- | --- |
| `AMDFamily17.bin` | 10 652 | `dae74615761b78bdf064dfb3e136252ddcc6fc727d88f14738d0e5800d427a91` | AMD Zen (families 17h–1Ah): SMN reads (Tctl, Tccd), RAPL energy MSRs |
| `IntelMSR.bin` | 5 324 | `d6ed85d65ab17a22f813ef98207d6d537155ee2ded5976a21cb48413c9b92e5f` | Intel: thermal status / TjMax / RAPL MSRs |

- Release asset: <https://github.com/namazso/PawnIO.Modules/releases/download/0.2.11/release_0_2_11.zip>
  (SHA-256 `43608cb89bc84247fef1368a139013f7d043e17db6d6c8dfc9b46bf0905a81f4`, matches GitHub's asset digest).
- Source of exactly these modules: <https://github.com/namazso/PawnIO.Modules/tree/0.2.11>
  (`AMDFamily17.p`, `IntelMSR.p`). Corresponding source must stay available with any distribution
  (LGPL-2.1 §4/§6): ship this README with the modules, or a copy of the two `.p` files.
- Licence: GNU LGPL v2.1 or later — full text in [`COPYING`](COPYING) (copied from the release zip).
- The `.bin` format is a 4-byte little-endian signature length, a 512-byte signature by the PawnIO
  author's key, then the compiled Pawn image. The official PawnIO driver refuses any module whose
  signature does not verify, so these files must not be modified, re-compiled or stripped.

Thermo pins both hashes in `crates/thermo-sys/src/pawnio_proto.rs` and refuses to load any other file.
They are small (16 KB together), so they are committed here rather than downloaded at build time.

## How Thermo uses them

Thermo talks to the PawnIO driver **only through its device IO control interface** (`DeviceIoControl` on
`\\?\GLOBALROOT\Device\PawnIO`), implemented independently in `crates/thermo-sys/src/windows/pawnio.rs`.
It does not link, load or include PawnIOLib or any PawnIO source. PawnIO's driver licence (GPL-2.0+) has an
explicit exception for programs that communicate with it solely through that interface; the modules
themselves run inside the driver and are LGPL-2.1+, which that licence requires of modules.

The PawnIO driver is **not** in this directory and is not bundled: the user installs the official signed
`PawnIO_setup.exe` (see `Reports/ports/pawnio-cpu-temperature.md`).

## Shipping (installer)

Install both `.bin` files, `COPYING` and this README to `%ProgramFiles%\Thermo\pawnio\` (next to the service
executable, in a `pawnio` subfolder). The collector looks there first; the hash pin makes the location safe
even if it were writable.
