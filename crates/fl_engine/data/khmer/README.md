# 高棉文断行词典

对照环境为 Chrome for Testing 158.0.8127.88。[Chromium DEPS](https://chromium.googlesource.com/chromium/src/+/refs/tags/158.0.8127.88/DEPS) 锁定 ICU 提交 `c670d124c9b6aa92c0b492cf543808300e0e6103`。

- [khmerdict.txt 原文件](https://chromium.googlesource.com/chromium/deps/icu/+/c670d124c9b6aa92c0b492cf543808300e0e6103/source/data/brkitr/dictionaries/khmerdict.txt) 按原始 UTF-8 字节整体压缩为 `khmerdict.txt.zlib`，保留原文件内的版权声明。解压后为 381276 字节，SHA-256 为 `d06150c5e27b1852f89198de7e84f5b71fb9250f0735acd6d0526f343226bed5`。单测 `matches_chromium_dictionary` 校验该值。
- [上游许可与第三方声明](https://chromium.googlesource.com/chromium/deps/icu/+/c670d124c9b6aa92c0b492cf543808300e0e6103/LICENSE) 原样保留在 [LICENSE](LICENSE)。
- Chromium 采用 [精简词表](https://chromium.googlesource.com/chromium/deps/icu/+/c670d124c9b6aa92c0b492cf543808300e0e6103/README.chromium) 和 [匹配阈值补丁](https://chromium.googlesource.com/chromium/deps/icu/+/c670d124c9b6aa92c0b492cf543808300e0e6103/patches/khmer-dictbe.patch)。ICU4X 内置的完整词典会把部分本应分开的词识别为一个词。切分算法移植自同一提交的 [dictbe.cpp](https://chromium.googlesource.com/chromium/deps/icu/+/c670d124c9b6aa92c0b492cf543808300e0e6103/source/common/dictbe.cpp)（`KhmerBreakEngine`，阈值按上述补丁取 10 与 5）与 [dictionarydata.cpp](https://chromium.googlesource.com/chromium/deps/icu/+/c670d124c9b6aa92c0b492cf543808300e0e6103/source/common/dictionarydata.cpp)（`BytesDictionaryMatcher::matches`，`--transform offset-0x1780`），实现见 `src/text/dictbe.rs` 与 `src/text/khmer.rs`。引擎在首次遇到高棉文字段时加载该精简表，沿用 ICU4X 处理标点与其它文字的边界。

更新浏览器时核对新版本 DEPS、词表、阈值与许可。下载原文件后使用 Python 的 `zlib.compress(raw, 9)` 压缩字节，按未压缩文件计算并更新校验值。
