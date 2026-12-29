<div align="center">
  <img src="assets/icons/seex.svg" alt="seex logo" width="160"/>
</div>

<h1 align="center">seex</h1>

<p align="center">
  <b>Batch-export LCSC components into ready-to-use Altium Designer, KiCad and Cadence libraries</b>
</p>

<div align="center">

[![release](https://img.shields.io/github/v/release/kurveno/seex?display_name=tag)](https://github.com/kurveno/seex/releases) [![license](https://img.shields.io/badge/license-Non--Commercial-blue)](LICENSE) [![CI](https://img.shields.io/github/actions/workflow/status/kurveno/seex/ci.yml)](https://github.com/kurveno/seex/actions/workflows/ci.yml) [![downloads](https://img.shields.io/github/downloads/kurveno/seex/total)](https://github.com/kurveno/seex/releases)

![Rust](https://img.shields.io/badge/Rust-2024-orange?logo=rust&logoColor=white) ![GPUI](https://img.shields.io/badge/UI-gpui_0.3_%2B_gpui--component_1.0-8b5cf6) ![Platform](https://img.shields.io/badge/Platform-Windows%20%7C%20Linux%20%7C%20macOS-0078D6?logo=windows&logoColor=white) ![tokio](https://img.shields.io/badge/Async-tokio-14b8a6) ![reqwest](https://img.shields.io/badge/HTTP-reqwest-2ea44f)

</div>

<p align="center">
  <a href="./README.en.md">English</a> | <a href="./README.md">简体中文</a>
</p>

## ✨ Features & Workflow

<div align="center">
  <img src="imgs/workflow.svg" alt="npnp/seex workflow: LCSC part numbers → seex / npnp → KiCad, Altium, Cadence" width="900"/>
</div>

## 📸 Screenshots

<details>
  <summary><b>seex GUI (click to expand)</b></summary>

<table align="center">
  <tr>
    <td align="center"><a href="imgs/seex_layout/en/1.png"><img src="imgs/seex_layout/en/1.png" alt="Collect page" width="280" /></a></td>
    <td align="center"><a href="imgs/seex_layout/en/2.png"><img src="imgs/seex_layout/en/2.png" alt="Export page" width="280" /></a></td>
    <td align="center"><a href="imgs/seex_layout/en/3.png"><img src="imgs/seex_layout/en/3.png" alt="Settings page" width="280" /></a></td>
  </tr>
  <tr>
    <td align="center"><sub>Collect</sub></td>
    <td align="center"><sub>Export</sub></td>
    <td align="center"><sub>Settings</sub></td>
  </tr>
</table>

</details>

## 🧩 Export examples

<details>
  <summary>KiCad symbol and footprint examples</summary>

<table>
  <tr>
    <td><img src="imgs/showcase/kicad/sch_pcb/sch_pcb_1.png" alt="KiCad symbol and footprint example 1" width="280" /></td>
    <td><img src="imgs/showcase/kicad/sch_pcb/sch_pcb_2.png" alt="KiCad symbol and footprint example 2" width="280" /></td>
    <td><img src="imgs/showcase/kicad/sch_pcb/sch_pcb_3.png" alt="KiCad symbol and footprint example 3" width="280" /></td>
  </tr>
  <tr>
    <td><img src="imgs/showcase/kicad/sch_pcb/sch_pcb_4.png" alt="KiCad symbol and footprint example 4" width="280" /></td>
    <td><img src="imgs/showcase/kicad/sch_pcb/sch_pcb_5.png" alt="KiCad symbol and footprint example 5" width="280" /></td>
    <td><img src="imgs/showcase/kicad/sch_pcb/sch_pcb_6.png" alt="KiCad symbol and footprint example 6" width="280" /></td>
  </tr>
</table>

</details>

<details>
  <summary>KiCad 3D model examples</summary>

<table>
  <tr>
    <td><img src="imgs/showcase/kicad/3d_models/SOT-89-3.png" alt="SOT-89-3" width="280" /></td>
    <td><img src="imgs/showcase/kicad/3d_models/TSSOP-20.png" alt="TSSOP-20" width="280" /></td>
    <td><img src="imgs/showcase/kicad/3d_models/QFN-80.png" alt="QFN-80" width="280" /></td>
  </tr>
  <tr>
    <td><img src="imgs/showcase/kicad/3d_models/SOIC-8.png" alt="SOIC-8" width="280" /></td>
    <td><img src="imgs/showcase/kicad/3d_models/SOIC-14.png" alt="SOIC-14" width="280" /></td>
    <td><img src="imgs/showcase/kicad/3d_models/LQFP-48.png" alt="LQFP-48" width="280" /></td>
  </tr>
</table>

</details>

<details>
  <summary>Altium SCH + 3D model examples</summary>

<table>
  <tr>
    <td><img src="imgs/showcase/ad/sch_3d/2N2222AU.png" alt="2N2222AU" width="280" /></td>
    <td><img src="imgs/showcase/ad/sch_3d/CH32V003F4P6.png" alt="CH32V003F4P6" width="280" /></td>
    <td><img src="imgs/showcase/ad/sch_3d/ESP32-S31NRV16.png" alt="ESP32-S31NRV16" width="280" /></td>
  </tr>
  <tr>
    <td><img src="imgs/showcase/ad/sch_3d/NE555DR.png" alt="NE555DR" width="280" /></td>
    <td><img src="imgs/showcase/ad/sch_3d/SN74HC04DR.png" alt="SN74HC04DR" width="280" /></td>
    <td><img src="imgs/showcase/ad/sch_3d/STM32F103C8T6.png" alt="STM32F103C8T6" width="280" /></td>
  </tr>
</table>

</details>

<details>
  <summary>Altium PCB examples</summary>

<table>
  <tr>
    <td><img src="imgs/showcase/ad/pcd/sot89-3.png" alt="sot89-3" width="280" /></td>
    <td><img src="imgs/showcase/ad/pcd/tssop-20.png" alt="tssop-20" width="280" /></td>
    <td><img src="imgs/showcase/ad/pcd/qfn-80.png" alt="qfn-80" width="280" /></td>
  </tr>
  <tr>
    <td><img src="imgs/showcase/ad/pcd/soic-8.png" alt="soic-8" width="280" /></td>
    <td><img src="imgs/showcase/ad/pcd/soic-14.png" alt="soic-14" width="280" /></td>
    <td><img src="imgs/showcase/ad/pcd/lqfp-48.png" alt="lqfp-48" width="280" /></td>
  </tr>
</table>

</details>

## 🖥️ Supported EDA Versions

<div align="center">
  <img src="imgs/versions.svg" alt="Supported EDA versions: KiCad 9.0 ~ Latest, Altium Designer 23.x ~ Latest, Cadence SPB 25.1 ~ 26.1" width="900"/>
</div>

> **Altium schematic library (`.SchLib`) version selection and conversion**: when the EDA target of the ordinary export or BOM export is Altium, a new **AD library version** option picks the format. Verified against real libraries, the format split is at **AD 16**: `AD 8 – 15 (legacy format)` writes `MINORVERSION=1` with no `%UTF8%` companion parameters; `AD 16+ (current format)` writes `MINORVERSION=2` with `%UTF8%` parameters (covers AD 16, 17, 18, 21 and later). Both profiles follow what real AD 8–17 libraries write: the pin header flag byte is `1`, the file-level `UNIQUEID` is written for the newer profile only, `INDEXINSHEET` is present, and the newer-only `SystemFont` / `AllPinCount` parameters are omitted. `.PcbLib` is the same across AD versions and is unaffected. A new **AD version** page in the top bar accepts a dropped (or browsed) `.SchLib`, reports its format version (for example `5.0 / MinorVersion 1`) and component count, and writes a converted copy with a version suffix next to the source when **Convert** is pressed; the original is left untouched. Very old libraries without `MinorVersion` are detected and converted too.

## 📖 Project History

<div align="center">
  <img src="imgs/family.svg" alt="npnp/seex family tree: nlbn is retired, npnp and seex are still maintained" width="900"/>
</div>

### 💬 A little grumbling

<div align="center">
  <img src="imgs/grumble.svg" alt="A little grumbling: many “similar” projects appeared lately, but reskinning a basic tool for sale is tasteless" width="900"/>
</div>

## 🤝 Contributing

<div align="center">
  <img src="imgs/contributing.svg" alt="You can help: designers, maintainers, token-rich, everyone; PR authors must be real living humans" width="900"/>
</div>

## 🙏 Acknowledgements

The entries are in no particular order; they follow the development timeline.

### 📚 References

- [`easyeda2kicad`](https://github.com/uPesy/easyeda2kicad.py)@[uPesy](https://github.com/uPesy) — only supports `KiCad`, but it gave me part of the inspiration; the vast majority of `KiCad` EasyEDA import plugins on the market are built on top of it.
- [`IPC-7352(2023)`](https://dokumen.pub/qdownload/ipc-7352-generic-guideline-for-land-pattern-design.html) — used for rebuilding the `3D` models.

### 💛 Thanks

- **菊猫** — gave me part of my `TOKEN`; I also paid for some of it myself, but in the end it worked out as roughly half bought and half donated. `opus 4.6` was still very good at the time, and I leaned on it heavily to implement a lot of features and lay a good foundation.
- [**emoji 老弟**](https://github.com/z217-cpu) — helped me test multi-platform compatibility from the very start of the project until now; thank you very much!
- [**🐏🐏**](https://github.com/Cloud-Lightning) — has used `seex` in several projects and gave me a great deal of practical advice; thank you very much!
- [**c大佬**](https://github.com/linHx54) — provided the `Cadence` export support, and the `3D` model rebuild feature so that models no longer carry the cloud-pattern or text `Logo`; thank you very much!
- **Everyone in WeChat groups `1` and `2`** — they did not mind me posting `seex` and `npnp` updates in those groups; on the contrary, they were very supportive. Thank you very much!
- **All users** — without your downloads and `star`s this project might have been shelved; thank you very much!

## 📄 License

This project uses the custom **seex Non-Commercial Share-Alike License 1.0**: studying, modifying and redistributing are allowed, **commercial use of any kind is not**, and modified works must be shared under the same license. The full terms are in [LICENSE](LICENSE).

> [!NOTE]
> Although the source code is fully public, please follow the [LICENSE](LICENSE) when using this project.

## ©️ Copyright Notice

`Altium` and `Altium Designer` are trademarks of Altium Limited; `Cadence`, `OrCAD` and `Allegro` are trademarks of Cadence Design Systems, Inc.; `LCSC`, `LCEDA` and `JLC` are trademarks of Shenzhen JLC Technology Group Co., Ltd. `KiCad` is the name and mark of the KiCad project and its developer community, released under the GPL. This project is not affiliated with or endorsed by any of these companies or projects; the names are used only to describe compatibility.

## ⭐ Star History

[![Star History Chart](https://api.star-history.com/chart?repos=kurveno/seex&type=date&legend=top-left)](https://www.star-history.com/?repos=kurveno%2Fseex&type=date&legend=top-left)
