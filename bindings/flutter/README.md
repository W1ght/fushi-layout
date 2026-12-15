# Flutter 宿主原型

`FlView` 接收一张已解码的 CPU 位图、`fl-display/2` 元数据、可选高亮层和阅读节点。示例用 [fl_host](../../docs/host-api.md) 的真实静态会话生成元数据，并用同版本的 fl-engine 绘制原图。支持切换横竖排、平移和缩放、首句高亮开关、点按坐标、长按与语义操作。组件不执行网页脚本，不打开链接。整张位图未做分块，尚未接入正式 FFI、Fushi 页面、设备字体或连续章节。

## 输入和所有权

- 宿主持有 `ui.Image`，控件销毁或替换且旧帧不再显示后释放。位图宽高为视口 CSS 尺寸乘 DPR 后四舍五入。
- `document` 与 `revision` 绑定到每次交互及高亮。换页中断旧手势；外部传入的 TransformationController 由调用方管理。坐标先逆变换回 CSS px，再交回宿主。
- 高亮只接受 `Session::overlay_commands` 输出的 push、纯色矩形、pop 子集。绘制顺序由列表决定，同层相交区域不重复叠加透明度。
- 语义按 DOM 阅读顺序暴露正文、标题、链接、图片替代文本。注音与基文分离，aria-hidden 子树不读。激活链接只传元素路径和版本，调用方仍须判权。未实现完整的浏览器可访问树。

## 验证

从本目录执行 `flutter pub get`、`flutter analyze --no-pub lib test example/lib` 和 `flutter test --no-pub`。测试对比两张高亮截图、清空后与原帧逐像素比较、验证坐标变换、过期手势、协议拒绝和分段语义。进入 `example/` 后再运行 `flutter test --no-pub`，验证真实资源包加载、横竖切换和首句高亮。正常测试不要传更新参考图的参数。

在 `example/` 中通过 Flutter 工具生成目标平台的壳后可运行示例。Windows 使用 `flutter create --platforms=windows --no-pub .` 后执行 `flutter run -d windows`。平台壳只用于本机运行，无须提交。

## 重建样本

仅在确认引擎变化后重建，检查差异并单独复核参考图。在仓库根用 PowerShell 运行以下命令。默认 FreeType 度量，输入取仓库日文冒烟页。

```powershell
node conformance/fonts/fetch_fonts.mjs
cargo build --locked -p fl_engine --bin fl-engine
$env:FL_GLYPH_METRICS='freetype'
cargo run --locked -p fl_host --example flutter_fixture
foreach ($name in 'horizontal','vertical') {
  ./target/debug/fl-engine.exe "conformance/corpus/smoke/japanese/$name.html" --glyph-metrics freetype --dpr 1 --viewport 360x640 --out "target/fixture-$name.json" --png-out "bindings/flutter/example/assets/$name.png"
}
```

另见[离屏性能试验](../../docs/display.md)。截图测试通过仅涵盖仓库里的两个示例，不能替代 Android TalkBack、iOS VoiceOver、Impeller 最终帧和产品交互测试。
