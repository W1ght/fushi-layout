# rquickjs-sys 内置副本的补丁说明

本目录是 crates.io 上 `rquickjs-sys 0.11.0` 的内置副本，经仓库根 `Cargo.toml` 的 `[patch.crates-io]` 替换上游包。

- 来源：`rquickjs-sys-0.11.0.crate`（sha256 `27344601ef27460e82d6a4e1ecb9e7e99f518122095f3c51296da8e9be2b9d83`，即原 `Cargo.lock` 记录的 checksum），对应上游仓库 <https://github.com/DelSkayn/rquickjs> commit `c99675e50201d74554d0f667094f800e1287001b` 的 `sys/` 目录；内置的 QuickJS-ng 为 0.11.0。
- 与发布包的差异：删去 QuickJS-ng 的网站文档 `quickjs/docs/`（不参与构建）；删去 cargo 解包标记 `.cargo-ok`；补上 rquickjs 仓库的 `LICENSE`（MIT，Mees Delzenne，发布包里没有）；Windows 目标的预生成绑定入库时换行按仓库 `.gitattributes` 归一为 LF（内容不变）；以及下面列出的源码补丁。
- 许可证：rquickjs-sys 为 MIT（`LICENSE`）；QuickJS-ng 为 MIT（`quickjs/LICENSE`，版权归 Fabrice Bellard、Charlie Gordon、Ben Noordhuis、Saúl Ibarra Corretgé 等，各源文件头部的版权声明原样保留）。
- 构建：与上游相同，用 `cc` 编译 C 源码、使用 `src/bindings/` 下的预生成绑定，不需要 bindgen / libclang。补丁不改 `quickjs.h`、不改任何结构体布局，预生成绑定继续有效。
- 补丁里的 C 注释用英文，并以 `fushi-layout patch (PATCHES.md Pn)` 开头，便于 `grep` 定位和整理成上游（quickjs-ng）补丁。

升级 rquickjs 时：换成新版发布包，按下表逐条重做（或确认上游已有等价修复），再跑 `cargo test -p fl_script`（`bigint_*` 三个回归测试覆盖 P1～P3，`interrupted_promise_job_does_not_corrupt_context` / `throwing_promise_jobs_are_reported_and_session_survives` 覆盖 P4，`linear_native_operations_are_interrupted_in_engine` 覆盖 P5）。**升级到 rquickjs-core ≥ 0.14 时必须删除 P4**（见下）。

## P0 `build.rs`：源文件变化时重新构建

上游 `build.rs` 输出了一批 `cargo:rerun-if-env-changed`；一旦有任何 `rerun-if-*` 指令，cargo 就不再「包内任意文件变化即重跑构建脚本」，于是改了 `quickjs/*.c` 也不会重新编译（已有构建缓存的机器上补丁会悄悄不生效）。补丁在复制源文件的循环里为每个参与构建的 `quickjs/` 源文件和头文件、`quickjs.bind.h`、`build.rs` 输出 `cargo:rerun-if-changed`。不涉及任何平台分支。

## P1 `quickjs/quickjs.c`：BigInt 运算按代价扣中断计数

**问题**：QuickJS 的 `js_poll_interrupts()` 只在函数调用、循环回跳处把 `ctx->interrupt_counter` 减 1，减到 0（`JS_INTERRUPT_COUNTER_INIT` = 10000）才调用中断回调。BigInt 运算全是教科书算法：乘、除 / 取模、十进制（以及任何非 2 的幂进制）`toString` 与十进制字符串转 BigInt 都是 O(n²)，幂是若干次乘法。原上限 1M 位下，单次乘法约 0.1～0.2 s、`toString` 约 0.6 s，`for(;;) y = x*x` 这种每轮只做一次大运算的循环要 1 万轮（数十分钟）才询问一次中断：宿主墙钟到期后只能丢弃工作线程，线程在后台继续占满一个 CPU 核。

**修改**（均在 `quickjs.c`）：

1. 在 `js_poll_interrupts()` 之后新增：
   - `JS_BIGINT_OPS_PER_TICK`（64）：64 次 limb（32 位字）运算折算为一个轮询点。按本机实测，一个 limb 运算约 0.7～4.5 ns（乘加约 0.7 ns，`toString` 里的硬件除法约 4.5 ns），一个轮询点对应的普通 JS 工作大致同量级。
   - `js_bigint_charge_slow()`：把运算次数折算成轮询点从 `ctx->interrupt_counter` 扣掉；扣到 ≤ 0 时调用 `__js_poll_interrupts()`（与普通轮询点完全相同：计数器复位为 1 万、调用中断回调，回调返回真则抛出既有的不可捕获 `InternalError: interrupted`）。
   - `js_bigint_charge()`：一次性计费（不足 64 次的忽略）。
   - `JSBigIntMeter` / `js_bigint_meter()`：长循环内累计，每满 `JS_BIGINT_CHARGE_CHUNK`（4096）次 limb 运算结算一次。
2. 计费点：
   - `js_bigint_new()`：按结果长度计 O(len)。加减、位运算、移位、取反、取负、`asUintN` 等线性运算都要分配结果，因此都被覆盖。
   - `js_mp_mul_basecase()`：增加 `ctx` 参数并返回 `int`；外层按行分块，每块约 4096 次 limb 运算计费一次（内层循环保持原样，实测与原版同速；最初逐行调用 `js_bigint_meter` 的写法在 MSVC 下慢约 30%）。调用方 `js_bigint_mul()` 被中断时释放结果并返回 `NULL`。
   - `js_mp_divnorm()`：增加 `ctx` 参数并返回 `int`；每求一个商位计 `nb` 次。调用方 `js_bigint_divrem()` 被中断时释放 `q`、`r`、`tabb` 并返回 `NULL`。
   - `js_bigint_from_string()` 十进制分支：每吸收 9 位数字计当前长度次；被中断时释放结果并返回 `NULL`。
   - `js_bigint_to_string1()` 非 2 的幂进制分支：每次 `js_mp_div1` 计当前长度次；被中断时释放临时 BigInt 与缓冲区并返回 `JS_EXCEPTION`。
   - `js_bigint_pow()`：由内部的乘法计费；同时修正原有的内存泄漏——中间乘法失败时没有释放 `r`（以前只在内存耗尽时出现，加入中断后会经常走到）。
3. 结果：任意两次调用中断回调之间的 BigInt 工作量不超过约 `10000 × 64` = 64 万次 limb 运算再加一个计费块（≤ 4096 + 一行 / 一次 div1，单行不超过 `JS_BIGINT_MAX_SIZE` = 2048 个 limb），与操作数大小无关。本机 release 实测：墙钟到期后 ≤ 2 ms 内由引擎内中断返回（理论上界按最慢的除法路径约 3 ms）。
4. 与执行步预算的关系：计数器扣满 1 万点仍然恰好调用一次中断回调，所以宿主「一次回调 = 1 万执行步」的口径不变，BigInt 计算同样消耗执行步预算（1 执行步 ≈ 64 次 limb 运算）。

被中断的路径都返回 QuickJS 现有的错误值（`NULL` / `JS_EXCEPTION`），调用方原本就要处理这些返回（内存耗尽、`RangeError`），没有新增错误类型。

## P2 `quickjs/quickjs.c`：BigInt 上限 1M 位 → 64K 位

`JS_BIGINT_MAX_SIZE` 由 `(1024 * 1024) / JS_LIMB_BITS` 改为 `(64 * 1024) / JS_LIMB_BITS`（2048 个 limb）。超出时沿用 QuickJS 现有的 `RangeError`（`BigInt is too large to allocate` / `BigInt is too large`），可被脚本捕获。

本机（Windows x64，MSVC /O2，release）实测该上限下单次运算耗时（每项 50 次取平均）：

| 运算 | 操作数 | 单次耗时 |
|---|---|---:|
| 十进制 `toString()` | 65000 位 | 9.7 ms（最慢） |
| `toString(7)` | 65000 位 | 9.3 ms |
| 十进制字符串转 BigInt | 19400 位数字 | 1.6 ms |
| 乘法 | 32767 位 × 32767 位 | 0.73 ms |
| 除法 / 取模 | 65000 位 ÷ 32500 位 | 0.75 ms |
| `3n ** 41000n` | 结果约 65000 位 | 1.2 ms |
| 加法 / 移位 | 65000 位 | < 0.01 ms |

说明：

- 上限检查发生在 `js_bigint_new()`，内部临时缓冲也受它约束，所以各运算的实际可用范围略有差异：除法的被除数最多约 2046 个 limb（临时缓冲为 `na + 2`）；十进制字符串转 BigInt 先按 `位数 × 27 / 8` 高估位数，最多约 19400 位数字（真实值虽不超过 64K 位，更长的串也会报 `RangeError`）；`js_bigint_extend()` 用 `realloc` 扩一个 limb，不经过检查，结果最多比上限多 1 个 limb。这些都是上游已有的行为，只是上限变小后更容易碰到。
- 乘法的积也受上限约束：两个 33K 位以上的数相乘会抛 `RangeError`。

## P3 `quickjs/quickjs.c`：比较运算里字符串转 BigInt 的异常不再被吞掉

`js_relational_slow()`（`<` `<=` `>` `>=`）和 `js_eq_slow()`（`==` `!=`）比较 BigInt 与字符串时调用 `JS_StringToBigInt()`。上游把它的任何非 BigInt 返回值都当作「不是合法的 BigInt 字符串」并返回 `false`，包括 `JS_EXCEPTION`：异常被留在上下文里（悬空），运算却返回成功。加入 P1 后这会让 `for (;;) s < 1n`（`s` 是长数字串）无法中断：每次中断都被吞掉，循环继续，下一次中断又被吞掉。补丁在 4 处调用后先检查 `JS_IsException()`，释放另一个操作数并走函数原有的 `exception` 出口。

行为变化：超长数字串与 BigInt 比较（如 `'9'.repeat(20000) < 1n`）由「返回 `false` 并留下悬空异常」改为抛出 `RangeError`。

## P4 `quickjs/quickjs.c`：`JS_ExecutePendingJob` 出错时返回自有的上下文引用（补偿 rquickjs-core 0.11）

**问题**：`JS_ExecutePendingJob(rt, &pctx)` 在任何返回值下都把执行任务的上下文写进 `*pctx`，**不加引用**（借出）。rquickjs-core 0.11.0 的 `Runtime::execute_pending_job()`（`src/runtime/base.rs:181-191`）在任务出错时用 `Context::from_raw` 把它包成拥有引用的 `Context` 放进 `JobException`，`JobException` 被 drop 时 `JS_FreeContext`，于是每个失败的任务都多释放一次上下文引用。fl_script 的 `run_jobs` 每次都会 drop 这个 `JobException`：一次任务被中断（Promise 回调里死循环）或几次 `queueMicrotask` 回调抛错之后，上下文引用计数被减到 0 以下，进程以 `Assertion failed: p->ref_count > 0`（`quickjs.c` 的 `JS_FreeContext`）中止，或者在发布构建里释放后继续使用。这是 rquickjs-core 0.11 的所有权缺陷，0.14.0 已在 Rust 侧修复（`base.rs:219-224` 先 `JS_DupContext` 再 `from_raw`）。本仓锁定 0.11（MSRV）且禁用 `unsafe`，只能在 C 侧补偿。

**修改**：只在出错返回（`ret < 0`）时 `*pctx = JS_DupContext(ctx)`，成功与队列为空的路径不变。已核对 rquickjs-core 0.11.0 对 `JS_ExecutePendingJob` 的全部调用：`RawRuntime::execute_pending_job()`（`src/runtime/raw.rs:209-221`）只在出错时把指针交给上面的 `from_raw`，成功时不使用；`Ctx::execute_pending_job()`（`src/context/ctx.rs:395-399`）完全不读 `*pctx`——它在出错时会因此泄漏一个上下文引用，fl_script 不调用它；`futures` 特性下的异步运行时（`src/runtime/async.rs`、`src/context/async/future.rs`）同样走 `from_raw`，fl_script 未启用该特性。

**升级注意**：升级到 rquickjs-core ≥ 0.14 后必须删除本补丁，否则每个失败任务泄漏一个上下文引用（运行时释放时可能触发上下文链表非空的断言）。

## P5 `quickjs/quickjs.c`：与输入长度成正比的原生操作按代价扣中断计数

**问题**（与 P1 同类）：下列原生操作的耗时与输入长度成正比，却各只算一个轮询点（或一个都不算），每轮只做一次的循环要 1 万轮才询问一次中断。对抗复审在本机 release 下的实测（单次耗时 / 最坏中断间隔 = 单次 × 1 万）：`+s`、`parseFloat(s)`（3000 万位）约 130～200 ms / 20～33 分钟；`s < 1n`、`BigInt(s)`（3000 万位，`RangeError` 之前的 `JS_ToCStringLen` 与解析）约 70～108 ms / 12～18 分钟；`new RegExp('a'.repeat(1e6))` 20～28 ms / 3～5 分钟；`a + 'x'`（1500 万）3.5～9 ms / 35～92 s；`new Uint8Array(16 MiB)` 复制 4～10 ms / 40～100 s；`o[s + 'z']`（2000 万字符的新属性键）约 22～30 ms / 4～5 分钟；`a === b` / `a < b`（1500 万）1.6～2.6 ms / 16～26 s；`eval` / `Function` 编译 400 万字节源码约 0.7 s / 近 2 小时；`Reflect.ownKeys`（100 万个键）约 75 ms / 12 分钟；BigInt 2 的幂进制 `toString` 0.16 ms / 1.6 s。

**机制**：大多数这类函数不能失败，或者调用方不期望在那里收到中断（例如 `js_string_compare` 返回 `int`、`js_strict_eq2` 返回 `bool`，被排序、`Map` 查找等大量路径调用；`JS_ToCStringLen2` 是公共 API，rquickjs 在 Rust 侧遇到 `NULL` 只报 `Error::Unknown`）。所以 P5 以**延后计费**为主：`js_charge_deferred(ctx, bytes)` 只把代价从 `ctx->interrupt_counter` 扣掉（下限钳在 `-2^30`，不会回绕），不调用中断回调、不引入新的失败点；计数器已 ≤ 0 时，下一个普通轮询点（函数调用、循环回跳、P5 新增的词法单元）立即调用中断回调。于是两次询问之间的间隔不超过「一次这样的操作」加约 1 万个轮询点的普通工作。单位是「memcpy 级工作的字节数」，`JS_CHARGE_BYTES_PER_TICK`（64）字节折算 1 个轮询点；更慢的逐字符工作乘权重（`JS_CHARGE_W_*`）。只有本身可失败、且循环里没有轮询点的地方用**即时计费** `js_charge_eager()`（与 P1 的 `js_bigint_charge_slow()` 相同：扣到 ≤ 0 就调用 `__js_poll_interrupts()`，被中断时走函数原有的失败出口）。

**计费点**：

| 位置 | 计费 | 方式 |
|---|---|---|
| `JS_ToCStringLen2()` | 字符串字节数（扫描非 ASCII / UTF-8 转换） | 延后 |
| `JS_ConcatString1()`、`JS_ConcatString()` 原地追加分支 | 复制的字节数（模板字符串、`+` 拼接、`String#concat` 都走这里） | 延后 |
| `js_relational_slow()` 的字符串分支、`js_strict_eq2()` 的字符串分支（`==` 也经它） | 较短一方的字节数（两个指针相同、或 `===` 长度不同时不计） | 延后 |
| 数组默认排序比较 `js_array_cmp_generic` 的字符串比较 | 较短一方的长度 | 延后 |
| `JS_NewAtomStr()` | 不是现成 atom 的字符串：长度 × 8（哈希与比较）；已是 atom 的字符串不计，避免重复访问同一个长键时虚耗执行步 | 延后 |
| `js_atof()`（`+s`、`Number()`、`parseFloat` / `parseInt`、字符串转 BigInt、词法分析里的数字字面量） | 消耗的字符数 × 32 | 延后 |
| `js_compile_regexp()` | 正则源码字节数 × 256（`lre_compile` 没有轮询钩子，编译完成后计费） | 延后 |
| `js_bigint_to_string1()` 的 2 的幂进制分支 | 输出位数 × 4 | 延后 |
| `JS_GetOwnPropertyNamesInternal()`（`Object.keys`、`Reflect.ownKeys`、`for…in` 等） | 属性数 × 64 | 延后 |
| `js_typed_array_constructor_ta()` 同类型 `memcpy` | 字节数 | 延后 |
| `js_typed_array_constructor_ta()` 异类型逐元素复制、`js_typed_array_constructor_obj()` 类数组逐元素复制 | 每 4096 个元素计 4096 × 64 | 即时（失败走原有 `goto fail`） |
| `next_token()` | 每个词法单元调用一次 `js_poll_interrupts()`，即词法单元成为普通轮询点；`eval` / `Function` / `<script>` 编译巨大源码时也会定期询问。解析器原本就把 `next_token()` 返回 -1 当作异常传播 | 轮询点 |

字符串转 BigInt 在 `JS_ToCStringLen` / `strlen` 之前的部分由前两项覆盖（`JS_ToCStringLen2` 计转换，`js_atof` 计数字串复制），超长数字串比较（`'9'.repeat(30000) < 1n`）的 `RangeError` 路径同样被计费。

**取舍**：

- 延后计费不缩短单次操作本身：一次操作内部没有询问点，中断延迟的下限就是这一次操作的耗时。默认 64 MiB JS 堆下最慢的单次操作是约 3000 万位数字串的 `+s` / `parseFloat`（约 130～170 ms）；需要更长的字符串时同时受堆上限约束。
- 没有在 `js_string_memcmp()` / `js_string_eq()` / `js_string_compare()` 本身计费（它们没有 `ctx`，调用点很多），只在上面列出的、有 `ctx` 的调用方计费；`Array#indexOf`、`Map` 查找等内部循环里的字符串比较不计费，那些 C 循环由 fl_script 垫片在调用前检查（`dom_shim.js`「C 内建长循环防护」）。
- `JSON.parse`（`json_next_token`）没有改成轮询点；它由垫片在调用前检查，单次耗时受堆上限约束。
- 计费也消耗 fl_script 的执行步预算：1 执行步约等于 64 字节的复制 / 比较工作。默认 2 亿步约合 12.8 GB 的字符串工作，正常脚本远远用不到。
- 开销：计费点只是一次长度比较（短于 64 字节的输入直接跳过）；词法单元轮询是一次计数器自减。release 微基准（短字符串拼接 / 比较 / 属性键 / `parseFloat` / `+x` / 小段 `eval` / `new RegExp` / `indexOf`，三轮交错取中位数）前后差在 ±5.5% 以内、正负都有，属于测量噪声。

本机 release 实测（`for (;;) { try { 操作 } catch (e) {} }`，墙钟 1.5 s，每项 3 次取最大值）：全部由引擎内中断返回（修复前除模板字符串与已有 atom 的 `o[s]` 外全部由宿主丢弃线程兜底），墙钟到期后的超时量最大为 `+s`（3000 万位）167 ms、`s < 1n` 74 ms、`BigInt(s)` 87 ms、`new Uint8Array(…)` 60 ms、`parseFloat` 49 ms、`Reflect.ownKeys` 48 ms、`new RegExp` 21 ms、`eval` 18 ms、`o[s + 'z']` 11 ms，其余 ≤ 6 ms；工作线程在应答后约 1～55 ms 内退出。

**词法单元轮询点的失败出口**：`next_token` 在 `free_token(s, &s->token)` 之后询问中断；被中断时必须像函数原有的 `fail:` 出口一样把 `s->token.val` 置为 `TOK_ERROR` 再返回，否则上层（`__JS_EvalInternal` 的 `fail:`、`js_parse_seek_token`）会把已释放的字符串 / 正则 / 模板 / 标识符词法单元再释放一次。回归用例在 `linear_native_operations_are_interrupted_in_engine` 里（eval 含这些词法单元的源码直到超时）。

## 未处理（上游已有，与本补丁无关）

- `BigInt.asUintN(bits, x)` 对负数 `x` 返回错误结果（例如 `BigInt.asUintN(64, -1n)` 得 `-1n`，应为 `18446744073709551615n`）：短 BigInt 的快速路径和长 BigInt 的 `bits >= len * 32` 分支都直接返回原值。补丁前后行为一致。
