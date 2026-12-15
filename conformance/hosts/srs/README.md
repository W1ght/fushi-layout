# 本机复习卡面复测

使用与 Fushi 主仓库相同的 Dart SDK 和原生库。选定 Fushi 支持目录后，Node 24 以只读方式打开 srs4.db，使用 SQLite 在线备份接口创建临时副本。Dart 仅以 secondary 模式打开副本。脚本在独立 QuickJS 会话执行，不提供本地脚本、网络或媒体文件。原始数据库、笔记、模板和脚本异常均不得上传。临时目录需要能容纳数据库副本，正常退出和捕获到失败时清理，强制终止进程后须检查系统临时目录。

先准备 Fushi 工作区的包解析与同版本 fushi_fsrs 动态库。以下命令从本仓库根目录运行。

```powershell
node conformance/fonts/fetch_fonts.mjs
cargo build --locked --release -p fl_host --example card_probe
$env:FUSHI_REPO = '<Fushi 仓库绝对路径>'
$env:FUSHI_FSRS_LIB = '<fushi_fsrs 动态库绝对路径>'
$env:FL_DART = '<Dart 可执行文件绝对路径>'
$env:FL_CORPUS_ROOT = '<含 srs4.db 的支持目录绝对路径>'
node conformance/hosts/srs/run.mjs 8 2
```

第一项参数控制每个集合每个模板按二进制卡片 ID 顺序复测的数量，0 代表全部。第二项控制其中前多少张另外绘制两面，0 关闭真实卡面绘制。默认值分别为 8 和 2。每面输入上限 8 MiB。整批子进程最多运行一小时。

- raw 对比当前生效的模板与数据库模板定义。先按集合还原字段别名，再用内存摘要确认模板对应关系。额外的内置模板独立计数。只有原始模板按字节去重。
- filled 用 Fushi 的 templateIdsToNames、renderAnkiCard 和 ankiResolveTypeAnswer 复测。对每个字段填入原创短文本或挖空样例，正面为空时依次试单字段。该组会绘制每面，不代替真实卡片测量。
- live 逐张调用 SrsDbStore.renderCard，按实际正反面运行脚本。native 统计同时生成原生卡片定义的数量。这里只看生成的 HTML，未切换应用路由。
- 绘制使用静态快照和宿主后备字体，视口 360 × 640。text 统计提取到非空正文的面数，nonUniform 统计存在不同像素值的面数。纯图片、媒体卡和没有文字的页面应另行检查。结果无法证明字形、译文、音频、输入答案或视觉一致性。

退出码 2 表示测量不完整，1 表示存在错误或空白候选，0 表示已选检查没有报告异常。卡面外壳、媒体别名、共享样式文件、真实手势与翻面需要在完整宿主中另行验证。

## 静态 CSS 用量

同一套环境变量下，构建 `cargo build --locked --release -p fl_engine --example css_usage`，再运行 `node tools/css_usage.mjs --srs 0`。参数 0 选择所有可见卡。该模式只把 renderCard 生成的正反面及其 CSS 交给离线统计程序，跳过原始模板与示例字段组，不执行页面脚本或绘制。未能生成两面的卡会留下缺测，不能用脚本联调的通过数替代。见 [CSS 清单](../../../docs/css-gaps.md)。
