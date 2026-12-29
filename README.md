<div align="center">
  <img src="assets/icons/seex.svg" alt="seex logo" width="160"/>
</div>

<h1 align="center">seex</h1>

<p align="center">
  <b>批量导出立创商城元件为 Altium Designer、KiCad、Cadence 可直接使用的库</b>
</p>

<div align="center">

[![release](https://img.shields.io/github/v/release/kurveno/seex?display_name=tag)](https://github.com/kurveno/seex/releases) [![license](https://img.shields.io/badge/license-Non--Commercial-blue)](LICENSE) [![CI](https://img.shields.io/github/actions/workflow/status/kurveno/seex/ci.yml)](https://github.com/kurveno/seex/actions/workflows/ci.yml) [![downloads](https://img.shields.io/github/downloads/kurveno/seex/total)](https://github.com/kurveno/seex/releases)

![Rust](https://img.shields.io/badge/Rust-2024-orange?logo=rust&logoColor=white) ![GPUI](https://img.shields.io/badge/UI-gpui_0.3_%2B_gpui--component_1.0-8b5cf6) ![Platform](https://img.shields.io/badge/Platform-Windows%20%7C%20Linux%20%7C%20macOS-0078D6?logo=windows&logoColor=white) ![tokio](https://img.shields.io/badge/Async-tokio-14b8a6) ![reqwest](https://img.shields.io/badge/HTTP-reqwest-2ea44f)

</div>

<p align="center">
  <a href="./README.en.md">English</a> | <a href="./README.md">简体中文</a>
</p>

## ✨ 功能与工作流

<div align="center">
  <img src="imgs/workflow-zh.svg" alt="npnp/seex 工作流：立创商城编号 → seex / npnp → KiCad、Altium、Cadence" width="900"/>
</div>

## 📸 界面预览

<details>
  <summary><b>seex 界面预览（点击展开）</b></summary>

<table align="center">
  <tr>
    <td align="center"><a href="imgs/seex_layout/zh/1.png"><img src="imgs/seex_layout/zh/1.png" alt="收集页" width="280" /></a></td>
    <td align="center"><a href="imgs/seex_layout/zh/2.png"><img src="imgs/seex_layout/zh/2.png" alt="导出页" width="280" /></a></td>
    <td align="center"><a href="imgs/seex_layout/zh/3.png"><img src="imgs/seex_layout/zh/3.png" alt="设置页" width="280" /></a></td>
  </tr>
  <tr>
    <td align="center"><sub>收集</sub></td>
    <td align="center"><sub>导出</sub></td>
    <td align="center"><sub>设置</sub></td>
  </tr>
</table>

</details>

## 🧩 导出示例

<details>
  <summary>KiCad 符号与封装示例</summary>

<table>
  <tr>
    <td><img src="imgs/showcase/kicad/sch_pcb/sch_pcb_1.png" alt="KiCad 符号与封装示例 1" width="280" /></td>
    <td><img src="imgs/showcase/kicad/sch_pcb/sch_pcb_2.png" alt="KiCad 符号与封装示例 2" width="280" /></td>
    <td><img src="imgs/showcase/kicad/sch_pcb/sch_pcb_3.png" alt="KiCad 符号与封装示例 3" width="280" /></td>
  </tr>
  <tr>
    <td><img src="imgs/showcase/kicad/sch_pcb/sch_pcb_4.png" alt="KiCad 符号与封装示例 4" width="280" /></td>
    <td><img src="imgs/showcase/kicad/sch_pcb/sch_pcb_5.png" alt="KiCad 符号与封装示例 5" width="280" /></td>
    <td><img src="imgs/showcase/kicad/sch_pcb/sch_pcb_6.png" alt="KiCad 符号与封装示例 6" width="280" /></td>
  </tr>
</table>

</details>

<details>
  <summary>KiCad 3D 模型示例</summary>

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
  <summary>Altium SCH + 3D 模型库示例</summary>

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
  <summary>Altium PCB 示例</summary>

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

## 🖥️ 支持的 EDA 版本

<div align="center">
  <img src="imgs/versions-zh.svg" alt="支持的 EDA 版本：KiCad 9.0 ~ Latest、Altium Designer 23.x ~ Latest、Cadence SPB 25.1 ~ 26.1" width="900"/>
</div>

> **Altium 原理图库（`.SchLib`）版本选择与转换**：普通导出和 BOM 导出的 EDA 目标为 Altium 时，新增 **AD 库版本** 选项。经真实库验证，`.SchLib` 的格式分界在 **AD 16**：`AD 8 – 15（旧版格式）` 写出 `MINORVERSION=1`、无 `%UTF8%` 伴随参数的 `.SchLib`；`AD 16 及以后（新版格式）` 写出 `MINORVERSION=2` + `%UTF8%` 参数（AD 16、17、18、21 等均适用）。两种档位都按真实 AD 8–17 库的约定写引脚头的 `1` 标志、文件头 `UNIQUEID`（仅新版）和 `INDEXINSHEET`，不写旧版不认识的 `SystemFont` / `AllPinCount`。`.PcbLib` 在各 AD 版本间格式一致，不受该选项影响。顶部导航另新增 **AD 版本转换** 页：拖入（或浏览选择）一个 `.SchLib` 即可识别其格式版本（如 `5.0 / MinorVersion 1`）和元件数，选好目标版本后点击 **开始转换**，会在原文件旁生成带版本后缀的转换副本，原库不会被修改。极早期（没有 `MinorVersion`）的库也能识别并转换。

## 📋 BOM 导出模式与 PCB 焊接图

顶部导航新增 **BOM 导出** 和 **焊接图** 两个功能页。

### BOM 导出

- 顶部导出按钮左侧的 **生成参考BOM** 会在用户桌面生成一份带时间戳的可编辑副本并打开；每次只生成这一份副本，不会另建参考表文件，也不会覆盖之前生成的副本。BOM 页面内置与生成文件相同布局的「BOM 填写说明」表格，两者使用同一套表头、实例和输入行。**第一行是表头（请保留），第二行是示例（请保留），第三行起才是实际输入数据**。
- Excel 四列依次为：**层次**、**嘉立创编号**、**管脚号命名**、**自定义名称（料号,具体参数）**。`管脚号命名`只需输入英文字母（例如端子填 `J`），软件会自动在末尾加上英文问号写成 `J?` 并作为原理图库的位号前缀；第四列在第一个英文或中文逗号处分割：前面是 `料号`，后面是 `具体参数`。旧的三列工作簿仍能读取。
- 选择 BOM Excel 后，**导出路径默认与所选 Excel 同目录**。点击 **打开该BOM** 会直接打开选中的 Excel 方便修改；修改后点 **刷新预览** 会重新读取表格、核对已有导出文件，并在后台初步检测 **原理图、封装、3D、规格书** 能否从嘉立创获取。原理图、封装、规格书不可获取的显示 `缺失`，可获取的显示 `待导出`，检测期间显示 `检测中`；已经成功导出的文件仍显示 `已导出`。3D 检测完成后，存在显示 `存在`，不存在显示 `缺失`，导出后仍保持 `存在`。预览检测只检查下载可用性（元数据/接口是否可获取），不会导出任何文件。
- 写入五个自定义原理图参数：`层次`（第一列）、`尺寸规格`（商品封装）、`料号`、`物料描述`、`重量`（商品毛重，**只写数字，不带 g**）。其中 `物料描述` 保存第一处逗号后的全部文字：例如 `20123923,贴片IC,电压检测芯片,ME2808A22M3G,MICRONE(南京微盟)` 会完整写入 `贴片IC,电压检测芯片,ME2808A22M3G,MICRONE(南京微盟)`，后面的逗号不会被截断。不再限制只能导出一个器件，每一行都会独立处理。
- BOM 导出的原理图不再带入嘉立创规格书链接和商品附加参数。Altium 符号的 **Design Item ID（库条目名）** 直接复制第四列的完整内容（例如 `20123923,贴片IC,电压检测芯片,me2808a22m3g,MICRONE(南京微盟)`）；符号的 **Description** 也不再从嘉立创获取，而是取第四列第二个逗号前的内容（例如 `贴片IC`）。输出文件名仍保持 `<料号>_A`，KiCad 原理图的 Description 同样使用该字段，并清空规格书链接。
- 每次导出会先在导出路径下**新建一个批次文件夹**（`BOM导出_日期_时间`），再在它里面创建三个文件夹：`原理图库`、`封装库`、`规格书`。每个物料的库与规格书统一以 `<料号>_A` 命名；Altium 输出 `.SchLib` / `.PcbLib`，KiCad 输出 `.kicad_sym` / `.pretty`，规格书为 `<料号>_A.pdf`。**3D 不单独输出模型文件，但 Altium 的 `.PcbLib` 封装库会内嵌可下载的 3D 模型**，在 Altium Designer 中使用封装即可看到 3D 模型；刷新预览会显示 3D 是 `存在` 还是 `缺失`。
- BOM 导出会按「并行任务数」设置同时处理多行（默认 4 行），并并行获取同一行的商品信息、符号和规格书，明显缩短多器件 BOM 的等待时间。结果会给出三项导出完成数量、3D 存在数量、缺失/失败原因和本次耗时。
- Windows 安装包的语言页选择会传递给首次启动：选择中文安装后首次打开即为中文，选择 English 则首次为英文。之后始终以应用内保存的语言设置为准，覆盖升级不会重置已有设置。

### 焊接图（Interactive HTML BOM）

- 直接选择 Altium Designer 的 `.PcbDoc` 文件和导出目录即可生成离线可用的交互式焊接图，**不需要打开 Altium Designer**。
- 选择 PCB 后，**导出路径默认与所选 PCB 同目录**；每次导出会先在该目录下新建一个批次文件夹，再放入 `<PCB 文件名>_焊接图.html`。可在浏览器中高亮器件、勾选核对并导出 BOM。
- 读取器件位号、封装、焊盘、板框、丝印和底层信息，并修复旧式中文 Windows/GBK 文本显示；已修正如 `SOD-323 双向` 的乱码。
- 读取 `Polygons6` 多边形铺铜和 `Regions6` 实际灌铜区域（含焊盘避让/热焊盘孔洞），正反面铜皮都能完整显示；走线绘制在铜皮之上，「铺铜」勾选可随时显示或隐藏铜皮。
- 显示效果设置补全：支持顶部/底层走线、过孔、铜皮填充（走线/铺铜显示开关），页面顶部单独显示 **清除所有勾选** 按钮（点击后先弹出确认，确认后清除本网页保存和当前的全部勾选）。
- 高亮改为**点击选中**：只是鼠标移到 BOM 行、走线、焊盘或过孔上不会高亮，移开也不会取消；点击 BOM 行会选中并高亮该行包含的全部器件，点击板图上的元件、走线或网络同样可选中（网络会把走线、焊盘、铺铜一起高亮，网络表也可按名称查看），只有点击其他位置或空白处才会切换/清除选中。选中只会改变高亮，不会改变板图当前的缩放和平移位置；勾选 BOM 的复选框不会改变当前选中。
- 页面上的 **打开导出目录** 和结果区的 **打开焊接图** 可直接打开输出。
- 焊接图设置新增 **常规设置** 和 **HTML 默认设置** 两页（参考 `InteractiveHtmlBomForAD` 的 General / HTML defaults）：可设置是否包含走线/实心铺铜、过孔、网络；元件黑名单（注释为 `DNP`/`~`、单焊盘、插件通孔 TH）；板框取 Keep-Out 层或 Mechanical 1 层；深色模式、焊盘、制造层、丝印、第 1 引脚高亮、拖动连续重绘、板旋转角度（-180°～180°）、BOM 复选框列名、BOM 视图（仅 BOM / 左右 / 上下）、层视图（仅顶层 / 顶层和底层 / 仅底层）以及生成后自动打开浏览器或文件夹。设置会保存到配置并在下次生成时写入 HTML；网格铺铜与参考插件一样不支持，选项置灰。兼容旧配置：未保存过这些设置时沿用原有默认行为。其中「拖动时连续重绘」控制平移板图时是否实时重绘：开启后拖动过程中画面跟着鼠标平滑移动；关闭后拖动时画面暂不更新，松开鼠标才重绘，可减少大板图的 CPU 占用。

### 更新源与自动检查

- 「设置 → 关于与更新」的更新源可以选择 **原网址**（GitHub）或 **镜像源**（gh-proxy.com）；检查和下载更新安装包都会使用所选来源，切换后立即按新来源重新检查，并保存到配置。
- 每次启动软件都会自动检查是否有更新（启动约 5 秒后检查，之后每 6 小时一次），发现新版本会在状态栏提示；**检查更新** 按钮仍可随时手动检查。

### 其他界面调整

- 原「导出」导航更名为「普通导出」；顶部「GitHub 点个 Star」按钮已取消。
- 设置页移除赞助二维码，改为 **请关注原作者 kurveno** 与 **本版本作者：沐飞** 两个链接按钮，分别跳转到原作者项目与 `https://github.com/mufei01/seex`。
- 库查看页左侧增加名称搜索框，支持大小写不敏感的连续子串、按顺序的字符模糊匹配（如 `rp40` 可找到 `RP2040`）和中文名称搜索；结果保留原库条目索引。
- BOM 状态提示等页面内长文本会自动换行，不再被截断。

## 📖 项目历程

<div align="center">
  <img src="imgs/family-zh.svg" alt="npnp/seex 家族树：nlbn 已停止维护，npnp 与 seex 仍在维护" width="900"/>
</div>

### 💬 一点吐槽

<div align="center">
  <img src="imgs/grumble-zh.svg" alt="一点小吐槽：市面上多了许多“相似”项目，但换皮售卖基础工具真的太没品了" width="900"/>
</div>

## 🤝 贡献

<div align="center">
  <img src="imgs/contributing-zh.svg" alt="你可以来帮忙：设计师、维护者、Token 花不完、每个人；提交 PR 的作者必须是现实存在的活人" width="900"/>
</div>

## 🙏 致谢

以下排名不分先后，仅按照软件开发时的时间线进行排序。

### 📚 参考

- [`easyeda2kicad`](https://github.com/uPesy/easyeda2kicad.py)@[uPesy](https://github.com/uPesy) — 虽然只支持 `KiCad`，但给了我一部分灵感；市面上绝大多数 `KiCad` 的 `easyeda` 导入插件都是基于它开发的。
- [`IPC-7352(2023)`](https://dokumen.pub/qdownload/ipc-7352-generic-guideline-for-land-pattern-design.html) — 用于 `3D` 模型重建。

### 💛 感谢

- **菊猫大佬** — 赠送给我一部分 `TOKEN`；虽然也自费购买了一部分，但是最后算下来也属于半买半送了。那个时候 `opus 4.6` 还很好用，猛蹬 `opus 4.6`，实现了很多功能，打下了好的基础。
- [**emoji 老弟**](https://github.com/z217-cpu) — 帮忙测试了多平台兼容性，从项目伊始直至现在都一直在帮我测试，非常感谢！
- [**🐏🐏**](https://github.com/Cloud-Lightning) — 曾在多个项目里使用 `seex`，并且给了我非常多的实用建议，非常感谢！
- [**c大佬**](https://github.com/linHx54) — 为软件提供了导出 `Cadence` 的支持，同时还提供了 `3D` 模型的重建功能，`3D` 模型不再附带云纹或者文字 `Logo`；非常感谢！
- **微信 `1` 群和 `2` 群的所有群友** — 并没有反感我在群里发布 `seex` 和 `npnp` 的更新事宜，相反却十分捧场，非常感谢！
- **所有用户** — 如果没有你们的下载与 `star`，可能这个项目会被我搁置，非常感谢！

## 📄 许可证

本项目采用自定义的 **seex Non-Commercial Share-Alike License 1.0**：允许学习、修改与再分发，但**禁止任何形式的商业使用**，且修改后的作品需以相同许可共享。完整条款请参阅 [LICENSE](LICENSE)。

> [!NOTE]
> 项目源码虽已完全公开，但请务必遵循 [LICENSE](LICENSE) 进行使用。

## ©️ 版权声明

`Altium`、`Altium Designer` 是 Altium Limited 的商标；`Cadence`、`OrCAD`、`Allegro` 是 Cadence Design Systems, Inc. 的商标；`立创商城`、`立创EDA`、`嘉立创` 是深圳嘉立创科技集团股份有限公司的商标。`KiCad` 是 KiCad 项目及其开发者社区的名称与标识，代码以 GPL 发布。本项目与上述公司及项目均无隶属或关联关系，相关名称仅用于说明兼容性。

## ⭐ Star History

[![Star History Chart](https://api.star-history.com/chart?repos=kurveno/seex&type=date&legend=top-left)](https://www.star-history.com/?repos=kurveno%2Fseex&type=date&legend=top-left)
