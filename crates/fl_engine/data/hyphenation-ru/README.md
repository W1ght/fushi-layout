# 俄语自动断字词典（LGPL-2.1）

`hyph-ru.hyb` 逐字节取自 Chromium 158.0.8127.88 的
[third_party/hyphenation-patterns/hyb/hyph-ru.hyb](https://chromium.googlesource.com/chromium/src/+/refs/tags/158.0.8127.88/third_party/hyphenation-patterns/hyb/hyph-ru.hyb)，
即 Chrome for Testing 158 `hyphen-data` 目录里的同名文件。来源与编译方式见 [../hyphenation/README.md](../hyphenation/README.md)。

| 文件 | 字节 | git blob（与 Chromium 树一致） | SHA-256 |
|---|---:|---|---|
| hyph-ru.hyb | 19886 | `eddd313a06df4ed5d786a75d8deb2cc4766dbbc5` | `336ce2048ffd31b7bcaf435e53badfaf0579e405042d49adbc0823f6be5f9614` |

许可：GNU LGPL-2.1（Android `src/ru/LICENSE`，模式由 Peter Novodvorsky 从 TeX 断字表转换）。全文从同一标签的
`third_party/hyphenation-patterns/src/ru/LICENSE` 逐字节复制到 [LICENSE](LICENSE)。

LGPL-2.1 要求接收者能替换该库（此处为数据文件）。因此它**默认不编进引擎二进制**：

- 启用 cargo feature `hyphenation-lgpl` 时以 `include_bytes!` 编入（`src/hyphenation.rs` 的 `BUILTIN_LGPL`），分发者需按 LGPL-2.1 提供替换途径；
- 不启用时，把本目录的 `hyph-ru.hyb` 作为独立文件随应用分发，并用 `--hyphen-data <目录>`（`RenderOptions::hyphen_data_dir`）在运行时加载，用户可直接替换该文件。

对照时 `--hyphen-data` 指向参考端 Chromium 的 `hyphen-data`，俄语照常断字。
