# fushi-layout

**A Rust HTML/CSS layout & text engine for [Fushi](https://github.com/hajisensai/Fushi), held to a fully automatic, multi-language conformance standard.**
Fushi 用的 Rust 排版引擎：替代应用里「我们自己生成的 HTML」与词典条目用到的 WebView（查词弹窗、歌词、Anki 模板预览、EPUB 阅读器），由全自动多语言、多词典格式对照来保证正确。

> 状态：**起步阶段**。目前仓库里有的是对照框架（布局树格式、比对、守卫、参考端提取器、锁定字体、冒烟语料），引擎本体由第一批 PR 建立。

## 为什么

第三方网页（在线源、浏览器、视频站、Cloudflare 验证）继续用系统 WebView。我们自己生成的内容和词典条目不需要兼容任意网页（词典自带的脚本由内嵌 JS 引擎 + 词典用 DOM 子集执行），换成 Rust 排版核心 + Flutter（Impeller）绘制以后：不再起 WebView 进程、没有焦点 / 快捷键桥接问题、五个平台渲染一致、分页和高亮可以测试。

## 「完美」怎么判定

一切以自动对照为准，标准见 [docs/conformance.md](docs/conformance.md)：

| 层 | 比什么 | 通过条件 |
|---|---|---|
| L1 布局几何 | 每个盒子、每个字素簇的矩形 | 与参考引擎相差 ≤ 1/64 px |
| L2 像素 | 最终画面 vs 参考截图 | 非字形边缘像素零差异 |
| L3 规范自测 | WPT reftest | 像素完全相等 |

某类内容只有在它的语料 × 全部矩阵组合 × 全部 T0 文字上 **100% 通过** 才会在 Fushi 里从 WebView 切过来。

## 语言

Fushi 全部界面语言（17 种）用到的文字是 **T0**：拉丁、西里尔、阿拉伯、泰、日文（含竖排 / ruby / 禁则 / 纵中横）、简体中文、繁体中文（港）、韩文。另有 18 种主要文字列为 **T1**（希伯来、天城、孟加拉、泰米尔、高棉、缅甸、蒙古、藏……）。唯一登记源是 [conformance/scripts.toml](conformance/scripts.toml)，进度见 [docs/scripts.md](docs/scripts.md)。

## 词典

Fushi 能导入的 MDX/MDD、Yomitan、DSL、StarDict 词典要绝大多数显示与交互一致，**包括 MDX 条目自带的脚本**（内嵌 JS 引擎 + 词典用 DOM 子集）。登记源 [conformance/dictionaries.toml](conformance/dictionaries.toml)，说明见 [docs/dictionaries.md](docs/dictionaries.md)。

## 快速开始

```sh
cargo test                                         # 框架自测 + 语言覆盖守卫
node conformance/fonts/fetch_fonts.mjs             # 下载锁定字体（校验 sha256）
node conformance/reference/extract.mjs             # 用本机 Chrome / Edge 生成冒烟语料的参考答案
cargo run -p fl_conformance -- diff <参考.json> <被测.json>
```

## 参与

欢迎认领一个文字或特性。流程见 [CONTRIBUTING.md](CONTRIBUTING.md)，角色与决策见 [GOVERNANCE.md](GOVERNANCE.md)。Issues and PRs in English are welcome too.

## 许可

GPL-3.0-only，见 [LICENSE](LICENSE)。对照字体为 OFL-1.1（不入库，由脚本下载）。
