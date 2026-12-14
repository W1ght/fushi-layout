# 老挝文断行词典

对照环境为 Chrome for Testing 158.0.8127.88。[Chromium DEPS](https://chromium.googlesource.com/chromium/src/+/refs/tags/158.0.8127.88/DEPS) 锁定 ICU 提交 `c670d124c9b6aa92c0b492cf543808300e0e6103`（ICU 78.2）。

- [laodict.txt 原文件](https://chromium.googlesource.com/chromium/deps/icu/+/c670d124c9b6aa92c0b492cf543808300e0e6103/source/data/brkitr/dictionaries/laodict.txt) 按原始 UTF-8 字节整体压缩为 `laodict.txt.zlib`，保留原文件内的版权声明与词表许可（Lao Dictionary 项目，BSD 式条款）。解压后为 206045 字节，SHA-256 为 `d2c4f10b0e80abaa59ef7dcdac0d1adedb785e2f4f40f4f7ff79f87e36bb55f2`。单测 `matches_chromium_dictionary` 校验该值。
- [上游许可与第三方声明](https://chromium.googlesource.com/chromium/deps/icu/+/c670d124c9b6aa92c0b492cf543808300e0e6103/LICENSE) 原样保留在 [LICENSE](LICENSE)，与 [../khmer/LICENSE](../khmer/LICENSE) 相同。
- Chromium 的 [README.chromium](https://chromium.googlesource.com/chromium/deps/icu/+/c670d124c9b6aa92c0b492cf543808300e0e6103/README.chromium) 说明它沿用 ICU 69-1 的精简老挝文词表，不随 ICU 升级。ICU4X 与新版 ICU 带的是更新后的词表，会把「ການຕັດ」等组合当成一个词，而 Chromium 切成「ການ|ຕັດ」。
- 切分算法移植自同一提交的 [dictbe.cpp](https://chromium.googlesource.com/chromium/deps/icu/+/c670d124c9b6aa92c0b492cf543808300e0e6103/source/common/dictbe.cpp)（`LaoBreakEngine`）与 [dictionarydata.cpp](https://chromium.googlesource.com/chromium/deps/icu/+/c670d124c9b6aa92c0b492cf543808300e0e6103/source/common/dictionarydata.cpp)（`matches`），实现见 `src/text/dictbe.rs` 与 `src/text/lao.rs`。

更新浏览器时核对新版本 DEPS、README.chromium 中的词表说明、dictbe.cpp 的老挝文参数与许可。下载原文件后使用 Python 的 `zlib.compress(raw, 9)` 压缩字节，按未压缩文件计算并更新校验值。
