# 自动断字词典（`hyphens: auto`）

对照环境为 Chrome for Testing 158.0.8127.88。Chromium 在 Windows / Linux / ChromeOS 上用 `HyphenationMinikin`
读取 `hyph-<locale>.hyb`（Android minikin 二进制格式）。这些文件在
[third_party/hyphenation-patterns/hyb/](https://chromium.googlesource.com/chromium/src/+/refs/tags/158.0.8127.88/third_party/hyphenation-patterns/hyb/)，
构建目标 `bundle_hyphen_data`（[BUILD.gn](https://chromium.googlesource.com/chromium/src/+/refs/tags/158.0.8127.88/third_party/hyphenation-patterns/BUILD.gn)）
把它们原样复制到 `<输出目录>/hyphen-data/`，Chrome for Testing 安装目录里的 `hyphen-data` 即是这一份；正式版 Chrome 经组件更新器下载同一批文件。
数据由 [build-hyb.sh](https://chromium.googlesource.com/chromium/src/+/refs/tags/158.0.8127.88/third_party/hyphenation-patterns/build-hyb.sh)
用 minikin 的 `mk_hyb_file.py` 从 Android [external/hyphenation-patterns](https://android.googlesource.com/platform/external/hyphenation-patterns/)
（修订 `06ce8d348f9145e41e8f52ff9f83470fe3563084`，见 [README.chromium](https://chromium.googlesource.com/chromium/src/+/refs/tags/158.0.8127.88/third_party/hyphenation-patterns/README.chromium)）的
`src/<语言>/hyph-<locale>.pat.txt` 编译而来，模式源自 TeX hyph-utf8。

本目录只收 Fushi 界面语言里 Latin 文字用得到、且许可宽松的词典，文件逐字节取自上述标签，未作修改，编进引擎二进制（`src/hyphenation.rs` 的 `BUILTIN`）。
单测 `builtin_dictionaries_match_chromium_files` 校验 SHA-256。

| 文件 | 字节 | git blob（与 Chromium 树一致） | SHA-256 | 许可 | 许可全文 |
|---|---:|---|---|---|---|
| hyph-de-1996.hyb | 120412 | `9880a9c3c44a48a458d5ac17d825c7ab9e122fbf` | `d673805547a0228d2f57a5ad551b8760cfcc521f38c49284ed3976e3515bca49` | MIT | [LICENSE.de-1996](LICENSE.de-1996)（src/de/NOTICE） |
| hyph-en-gb.hyb | 46607 | `8b2ca3395de7a390675c9fbaa004ebcfc809560f` | `ae4b78009d18e849d87458677151ee3aad1608ad72ec050dfd2421d22e7d031f` | Unicode-DFS-2015 | [LICENSE.en-gb](LICENSE.en-gb)（src/en-GB/NOTICE） |
| hyph-en-us.hyb | 59802 | `db1469a5488088df1c3eae0ca9669db5269bb399` | `03727cd6f4aa71b203c4c74ca6987ac7d87f13037337ac6f4b6996c2a0dc5f8c` | FSFAP（异常词表 ushyphex.tex：自由使用、修改、分发） | [LICENSE.en-us](LICENSE.en-us)（src/en-US/NOTICE） |
| hyph-es.hyb | 14995 | `1ef23304b7e6919e67d8bdcc7e308f9db1876f16` | `137461792537a2e56a6475e81e2b9ad7a2bdabf1f4738fae186dca3022357349` | MIT | [LICENSE.es](LICENSE.es)（src/es/NOTICE） |
| hyph-fr.hyb | 8165 | `b24b5a2a392660a47bc355d1d66b8fe9fca5d6da` | `00bd8b2d398d77575da2bfbbc5ec641aad7f2a87d4a31186ec169e85a27de5b7` | MIT | [LICENSE.fr](LICENSE.fr)（src/fr/NOTICE） |
| hyph-it.hyb | 2512 | `aadffdf6641779dad6903ce9245c8518da25414c` | `f9c027d7fd44b01cd5e1cdf802e20c63560673098af18bea0930ba9af334e0f7` | MIT | [LICENSE.it](LICENSE.it)（src/it/NOTICE，上游文件末行即截断于此） |
| hyph-nl.hyb | 77080 | `09b81c57c765d5865b31f954d7ada79910669818` | `5ebde398944b461cf940f0520c5a49c0882b6f36f9ac5cda0538c8c8b44fb7ca` | BSD-3-Clause 和/或 CC-BY-3.0（OpenTaal，二者任选；本仓库按 BSD-3-Clause 使用） | [LICENSE.nl](LICENSE.nl)（src/nl/NOTICE） |
| hyph-pt.hyb | 1414 | `10a669be509a58d17ccf52ba7e7fa7f43dfe36c0` | `f6fbf1bcb260cc86256fc494f388f7b27d10865fbf8f61517dee25af4d58d6e8` | BSD-3-Clause | [LICENSE.pt](LICENSE.pt)（src/pt/LICENSE） |

许可全文从同一标签的 `third_party/hyphenation-patterns/src/<语言>/NOTICE`（葡萄牙语为 `LICENSE`）逐字节复制，
`tools/third_party_notices.mjs` 把每个 `LICENSE.*` 登记进仓库根目录的 THIRD_PARTY_NOTICES。

俄语词典是 LGPL-2.1，单独放在 [../hyphenation-ru](../hyphenation-ru/README.md)，默认不编入。

## locale 回退

`lang` 按 Blink `hyphenation_minikin.cc` 的 `MapLocale` 映射：`en` 精确匹配用 en-us，其余 `en-*`（除美属地区）用 en-gb；
`de` 用 de-1996；其它标签从右逐段截掉子标签再查（`pt-BR` → `pt`、`fr-CA` → `fr`）。没有 `lang` 时按参考端默认区域设置 en-US。

## 更新

更新浏览器时核对新标签 `third_party/hyphenation-patterns` 的 README.chromium、`hyb/` 的 blob id 与 `src/<语言>/` 的许可；
用 `https://chromium.googlesource.com/chromium/src/+/refs/tags/<版本>/third_party/hyphenation-patterns/hyb/hyph-<locale>.hyb?format=TEXT`
下载（base64），解码后核对 `git hash-object` 与上表 blob 一致，再更新本表与单测里的 SHA-256。
对照时 `--hyphen-data` 指向参考端 Chromium 的 `hyphen-data`，同名词典以该目录为准。
