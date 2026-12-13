# 词典宿主的锁定字体

每个文件的地址、版本、SHA-256 和所属样式表都登记在 [fonts.json](fonts.json)。普通语料只需 [fonts.css](fonts.css)。宿主页面和定格的 iframe 还加载 [supplemental.css](supplemental.css)，将 `var(--fl-font-supplemental)` 接在原有文字栈之后、图标字体之前。这样普通语料不会多读三个大字体文件，宿主也保留原有日中韩等字体的优先级。两个表情字体的 `@font-face` 登记在 fonts.css，供链接 fonts.css 的表情语料通过 `var(--fl-font-emoji)` 使用（每个文件只属于一份样式表）；宿主仍按下表次序把它们接入 `--fl-font-supplemental`。

| 追加次序 | 文件及上游许可 | 负责的字符 |
|---|---|---|
| 1 | [Noto Emoji](https://github.com/google/fonts/blob/0971bed9ebd93c249db44ee5a31ec097da47fe24/ofl/notoemoji/OFL.txt) | 单色表情、肤色修饰符、组合表情 |
| 2 | [Noto Color Emoji](https://github.com/googlefonts/noto-emoji/blob/f3ae03f5e9b3b8516fa151f7168159ca1a3e7515/fonts/LICENSE) | 显式要求表情呈现的变体序列，如 ❤️（U+2764 U+FE0F）。使用不带 SVG 副本的 COLRv1 版 |
| 3 | [Noto Sans Math](https://github.com/google/fonts/blob/0971bed9ebd93c249db44ee5a31ec097da47fe24/ofl/notosansmath/OFL.txt) | 数学字符与词典列表标记 ⧉（U+29C9） |
| 4 | [Noto Sans Symbols 2](https://github.com/google/fonts/blob/0971bed9ebd93c249db44ee5a31ec097da47fe24/ofl/notosanssymbols2/OFL.txt) | 其他符号，如盲文 |
| 5 | [Plangothic P1](https://github.com/Losketch/Plangothic-Project/blob/V2.9.5795/LICENSE-OFL.txt) | 在 U+20000–2EE5F 范围内覆盖扩展 B–F/I 的 60,972 个码位（含扩展 B 全部 42,720 个码位），防止字体中的私用区字形遮住图标 |

以上文件均按 SIL OFL 1.1 发布。下载文件留在已忽略的 files/ 目录，重分发时保留相应版权与许可文本。

## 验证

在仓库根目录运行，设置 CHROME 为无头 Chromium 可执行文件路径即可同时运行真实宿主字体栈检查。

~~~sh
node conformance/fonts/fetch_fonts.mjs
node --test conformance/reference/font_coverage.test.mjs conformance/reference/font_coverage.locked.test.mjs
cargo test -p fl_engine --test font_ranges -- --include-ignored
~~~

Chromium 检查页面实际用到的平台字体。WebKit 的静态检查还会按文件核对哈希、字族、样式表、cmap、声明范围和加载状态。对于默认采用文本呈现的符号后接 VS16，静态检查要求对应字体的 cmap format 14 提供该序列。WebKit 会分批解析后备字体，因此报告在字体加载稳定后取样。系统回退、加载失败或无法判定仍判红。

字体覆盖只说明参考端能否使用锁定字体。WebKit 的静态守卫不能还原全部字形替换和平台回退细节，CPU 端仍缺少 COLRv1 彩色图层绘制。能找到字形并不意味着像素比对已通过。
