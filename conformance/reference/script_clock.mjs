// 参考端脚本时间模型（虚拟时钟）：让浏览器里的页面脚本与引擎侧 fl_script 在同一个「稳定点」取样。
//
// 与引擎侧（crates/fl_script/src/runtime.rs 的 settle_timers 与 dom_shim.js）相同的语义：
// - load 前不触发任何定时器；Date.now() / new Date() 取虚拟时钟，起点 VIRTUAL_EPOCH_MS；
// - load 后、每个交互步骤后各结算一次：按（到期时刻, id）顺序逐个触发到期的定时器，虚拟时钟跳到到期时刻，
//   直到队列里没有到期时刻不晚于「本次结算起点 + settle_max_ms」的定时器，或已触发 settle_max_steps 次；
// - requestAnimationFrame 就是 16 ms 后到期的一次性定时器，回调参数是触发时的 performance.now()；
//   setInterval 周期不小于 16 ms；requestIdleCallback 是 0 ms 定时器（timeRemaining() 恒 50，didTimeout 恒 false）；
//   rAF / rIC 的回调不是函数时抛 TypeError；待触发定时器超过 max_timers 个时抛 QuotaExceededError；
// - scroll 事件：脚本改变滚动位置后排进「下一帧」（最早触发的 rAF 之前，或 16 ms 帧任务），原生异步派发的 scroll 截下不给页面；
// - performance.now() / event.timeStamp 取「文档创建以来」的虚拟毫秒数，performance.timeOrigin 为虚拟起点；
// - Math.random 是固定种子（ScriptConfig::random_seed）的 mulberry32；
// - 动态外链脚本在推进虚拟时钟前执行完，不计入 settle_max_steps；单次结算执行超过 settle_max_scripts 个即判失败。
//
// 引擎侧没有、而浏览器有的真实时间来源，参考端取浏览器的「静止状态」，不改写页面：
// - CSS 动画 / 过渡与 Web Animations：每次结算后对所有有限动画调用 finish()，取 Chromium 播完后的状态
//   （含 fill-mode）。无限动画、暂停在中途的动画没有确定的静止状态，判该用例失败。动画是否出现过由捕获阶段的
//   animationstart / transitionrun 监听与 Element.prototype.animate 包装记录，不看取样那一刻是否还在跑；
// - 图片加载、字体加载、fetch / XMLHttpRequest、ResizeObserver、MessageChannel 等：结算后等它们全部落定、
//   再等两个真实帧；这期间页面只要有任何变化（DOM 变动、新动画、截止前新到期的定时器、新的外链脚本），
//   就再结算一轮，直到一轮里什么都没变；REST_MAX_ROUNDS 轮仍未静止即判失败；
// - 子框架（iframe）照常加载、渲染并执行脚本，load 后插入的子框架也等它加载完；与主框架共用同一个虚拟时钟（同一条定时器队列、同一个
//   Math.random 序列）。取不到主框架时钟的跨源 / 不透明源子框架（data: URL、沙箱）用一个永不推进的独立时钟：
//   脚本照常同步执行，时间停在起点，定时器不触发。引擎同样为 srcdoc / 空白 / 同源本地文件子框架建立嵌套浏览上下文，
//   按同一语义执行脚本、共用虚拟时钟（crates/fl_engine/src/scripted.rs）。
//
// 参考端不能直接用 CDP 虚拟时间（Emulation.setVirtualTimePolicy）对齐上述语义（2026-12 在 Chromium 160 chrome-headless-shell 上实测）：
// - pause 会冻结加载任务：导航前暂停则 load 永不到来；导航前给 budget，页面空闲时预算瞬间耗尽，同样卡住 load；
// - 暂停期间 document.fonts.ready 不兑现、Page.captureScreenshot 超时，快照流程无法进行；
// - requestAnimationFrame 与 CSS 动画时间线按真实帧推进，不受虚拟时间约束，取样时刻仍随机。
// 所以在页面里（新文档创建时、任何页面脚本之前）安装与引擎同语义的虚拟时钟，由提取器显式推进。
// 与引擎侧行为的一致性由语料 conformance/corpus/dict/mdx/script-clock-*.html（格子 dict-mdx/script-clock）经「引擎对参考端」对照守住。
// 动态外链脚本：解析期间与 DOMContentLoaded 里插入的在 DOMContentLoaded 之后、load 之前执行（浏览器自身行为）；
// 已执行数达到上限后新建的脚本改成不执行的类型，脚本链由此确定地截停并判失败。

/** 虚拟时钟起点（Date.now() 的初值），与 fl_script runtime.rs 的 VIRTUAL_EPOCH_MS 一致。 */
export const VIRTUAL_EPOCH_MS = 1_700_000_000_000;
/** 单次结算最多推进的虚拟毫秒数，与 ScriptConfig::settle_max_ms 默认值一致。 */
export const SETTLE_MAX_MS = 2000;
/** 单次结算最多触发的回调次数，与 ScriptConfig::settle_max_steps 默认值一致。 */
export const SETTLE_MAX_STEPS = 256;
/** 单次结算最多执行的动态外链脚本数，与 ScriptConfig::settle_max_scripts 默认值一致。 */
export const SETTLE_MAX_SCRIPTS = 256;
/** 待触发定时器数上限，与 ScriptConfig::max_timers 默认值一致。 */
export const MAX_TIMERS = 10_000;
/** requestAnimationFrame 的虚拟延迟与 setInterval 的最小周期（毫秒），与 dom_shim.js 一致。 */
export const FRAME_MS = 16;
/** Math.random（mulberry32）的种子，与 ScriptConfig::random_seed 默认值一致。 */
export const RANDOM_SEED = 0x5eedf1a5;
/** requestIdleCallback 截止对象 timeRemaining() 的取值（规范上限），与 dom_shim.js 一致。 */
export const IDLE_REMAINING_MS = 50;
/** 一次结算里「触发定时器 → 落定真实时间来源」最多重复的轮数。 */
export const REST_MAX_ROUNDS = 8;

/** 页面里控制句柄的 Symbol.for 键（不可枚举，不出现在 Object.keys / for-in 里）。 */
const HANDLE_KEY = 'fushi-layout.script-clock';
const HANDLE = `globalThis[Symbol.for(${JSON.stringify(HANDLE_KEY)})]`;

/**
 * 在页面里运行（每个文档创建时、页面脚本之前；主框架与子框架都会执行）：安装虚拟时钟。
 * 包装函数用 Proxy 套原生函数，`toString()` 仍是 `[native code]`，name / length 不变。
 * @param {{ key: string, epoch: number, frameMs: number, seed: number, idleMs: number, maxTimers: number, maxScripts: number }} cfg
 * @returns {void}
 */
function installScriptClock(cfg) {
  const key = Symbol.for(cfg.key);
  const reflectApply = Reflect.apply;
  const reflectConstruct = Reflect.construct;

  /** 时钟核心：主框架创建，同源子框架共用。 */
  const createCore = (w) => {
    const perf = w.performance;
    const nativeNow = Object.getPrototypeOf(perf).now;
    const origin = perf.timeOrigin;
    return {
      /** 文档创建以来经过的虚拟毫秒数。 */
      elapsed: 0,
      /** 跨框架可比的真实时刻（毫秒）。 */
      realAbs: () => origin + reflectApply(nativeNow, perf, []),
      /**
       * 虚拟时钟每次前进时记下的 [真实时刻, 新虚拟时刻]。浏览器在事件创建时按真实时钟记 timeStamp，
       * 换算时取该真实时刻所在区间的虚拟时刻（即事件创建那一刻的虚拟时钟）。
       * @type {Array<[number, number]>}
       */
      history: [],
      nextId: 1,
      /** @type {Map<number, { due: number, interval: number, repeat: boolean, run: () => void, alive: () => boolean }>} */
      timers: new Map(),
      deadline: 0,
      fired: 0,
      scriptsRun: 0,
      /** 外链脚本数已达上限后又有脚本创建：该用例判失败（一旦置位不再清除）。 */
      scriptCapped: false,
      randomState: cfg.seed >>> 0,
      /** 已安装时钟的文档（主框架与同源子框架）。 */
      docs: [],
      /** 出现过的动画（Web Animations 对象）。 */
      animations: new Set(),
      animationsSeen: 0,
      mutations: 0,
      inflight: 0,
      /** 等外链脚本落定的回调。 */
      scriptWaiters: [],
      /** 已排进队列的 postMessage 消息数（同一排队位置上的到达先后）。 */
      arrivals: 0,
      /** 各同源窗口安装时钟时取下的原生 postMessage（发位置标记与冲刷标记用）。 */
      posts: new Map(),
      /** 已确认能收到标记（安装时发给自己的问候标记已到达）的窗口；冲刷只等这些窗口。 */
      receiving: new Set(),
      /** 正在进行的冲刷收到某窗口的冲刷标记时调用。 */
      flushAck: null,
      flushToken: 0,
    };
  };

  /** postMessage 位置标记与冲刷标记的数据键。 */
  const marker = `${cfg.key}:post-message`;
  /** 给每个同源窗口发一个位置标记：此刻注册了 id 为 seq 的定时器（见 installWindow 的 postMessage 一节）。 */
  const broadcastSeq = (core, seq) => {
    for (const [win, post] of core.posts) {
      if (win.closed) continue;
      try {
        reflectApply(post, win, [{ [marker]: 'seq', seq }, '*']);
      } catch {
        // 窗口正在销毁：它的消息不会再被投递。
      }
    }
  };
  /** 先比到期时刻，再比排队位置（定时器 id / 消息前面最近的位置标记），再比到达序（定时器为 0）。 */
  const earlier = (a, b) => a.due !== b.due ? a.due < b.due : a.seq !== b.seq ? a.seq < b.seq : a.order < b.order;

  /** 前进虚拟时钟：先等真实时钟（含浏览器的精度粗化）走过一格，保证前后创建的事件分在两个区间。 */
  const advance = (core, to) => {
    const before = core.realAbs();
    let at = core.realAbs();
    while (at <= before) at = core.realAbs();
    core.history.push([at, to]);
    core.elapsed = to;
  };
  const virtualAt = (core, real) => {
    let v = 0;
    for (const [at, to] of core.history) {
      if (at > real) break;
      v = to;
    }
    return v;
  };

  /**
   * 给一个窗口（主框架或同源子框架）装上时钟包装；每个窗口只装一次，文档级的挂钩按文档另装。
   * @param {any} w
   * @param {any} core
   */
  const installWindow = (w, core) => {
    if (Object.hasOwn(w, key)) {
      attachDocument(w, w[key].core);
      return;
    }
    const isTop = core.docs.length === 0 && Object.is(w.top, w.self);
    // 子框架的 performance.now() 从它自己的文档创建时刻算起。
    const createdAt = core.elapsed;
    const perf = w.performance;
    const perfProto = Object.getPrototypeOf(perf);
    const nativeOrigin = perf.timeOrigin;
    const nativeRaf = w.requestAnimationFrame;
    const nativeRic = w.requestIdleCallback;
    const report = typeof w.reportError === 'function' ? w.reportError.bind(w) : (e) => w.console.error(e);
    const perfNow = () => core.elapsed - createdAt;
    const wrap = (native, impl) => new Proxy(native, { apply: (_target, _self, args) => impl(...args) });
    const toMs = (v, fallback) => {
      const n = Number(v);
      return Number.isNaN(n) ? fallback : n;
    };
    /** 与引擎一致：一次性定时器延迟取 max(0, delay) 四舍五入；周期定时器的周期至少 frameMs。 */
    const schedule = (run, delay, repeat) => {
      if (core.timers.size >= cfg.maxTimers) {
        throw new w.DOMException(`待触发定时器数超出上限 ${cfg.maxTimers}`, 'QuotaExceededError');
      }
      const d = Number.isFinite(delay) ? Math.round(Math.max(0, delay)) : 0;
      const id = core.nextId++;
      const doc = w.document;
      // 子框架被移除或导航走之后，它的定时器不再触发（与浏览器一致）。
      const alive = () => !w.closed && w.document === doc;
      core.timers.set(id, { due: core.elapsed + d, seq: id, order: 0, interval: Math.max(d, cfg.frameMs), repeat, run, alive });
      broadcastSeq(core, id);
      return id;
    };
    /** 定时器入队；回调不是函数（字符串代码等）时与引擎一样不排队、返回 0（参考端不动态求值字符串）。 */
    const timer = (fn, delay, repeat, args) =>
      typeof fn === 'function' ? schedule(() => reflectApply(fn, w, args), delay, repeat) : 0;
    const cancel = (id) => {
      core.timers.delete(Number(id));
    };
    const requireFunction = (fn, method) => {
      if (typeof fn !== 'function') {
        throw new w.TypeError(`Failed to execute '${method}' on 'Window': parameter 1 is not of type 'Function'.`);
      }
    };

    w.setTimeout = wrap(w.setTimeout, (fn, delay, ...args) => timer(fn, toMs(delay, 0), false, args));
    w.setInterval = wrap(w.setInterval, (fn, delay, ...args) =>
      timer(fn, Math.max(cfg.frameMs, toMs(delay, 0) || cfg.frameMs), true, args),
    );
    w.clearTimeout = wrap(w.clearTimeout, cancel);
    w.clearInterval = wrap(w.clearInterval, cancel);
    // scroll 事件（HTML「更新渲染」的 run the scroll steps）纳入虚拟时钟，与引擎（web_shim.js 的
    // queueScrollEvent / runScrollSteps）同语义：脚本经 scrollTop / scrollLeft / scrollTo / scroll / scrollBy
    // 让滚动位置真正改变时，把目标（元素，或视口滚动时的 Document）记进待派发列表（同一目标只记一次）；
    // 「下一帧」是最早触发的 requestAnimationFrame 回调（触发前先派发），没有待触发的 rAF 时由 16 ms 后的
    // 一次帧任务派发。元素上的 scroll 不冒泡，Document 上的冒泡到 window。浏览器按真实帧异步派发的原生
    // scroll 事件在 window 的捕获阶段截下（本监听器先于页面脚本安装），页面只看到虚拟时钟里派发的事件。
    const pendingScroll = [];
    let scrollFrame = 0;
    const runScrollSteps = () => {
      if (scrollFrame !== 0) {
        cancel(scrollFrame);
        scrollFrame = 0;
      }
      const targets = pendingScroll.splice(0);
      for (const target of targets) {
        target.dispatchEvent(new w.Event('scroll', { bubbles: target === w.document }));
      }
    };
    const queueScroll = (target) => {
      if (pendingScroll.includes(target)) return;
      pendingScroll.push(target);
      if (scrollFrame === 0) {
        scrollFrame = schedule(
          () => {
            scrollFrame = 0;
            runScrollSteps();
          },
          cfg.frameMs,
          false,
        );
      }
    };
    w.addEventListener(
      'scroll',
      (e) => {
        if (e.isTrusted) e.stopImmediatePropagation();
      },
      true,
    );
    const elementProto = w.Element.prototype;
    const getter = (name) => Object.getOwnPropertyDescriptor(elementProto, name).get;
    const nativeScrollLeft = getter('scrollLeft');
    const nativeScrollTop = getter('scrollTop');
    const scrollingElement = Object.getOwnPropertyDescriptor(w.Document.prototype, 'scrollingElement').get;
    /** 滚动位置的观察对象：文档的滚动元素即视口（目标为 Document），其余是元素自身。 */
    const scrollTarget = (el) => (el === reflectApply(scrollingElement, w.document, []) ? w.document : el);
    const positionOf = (target) =>
      target === w.document
        ? [w.scrollX, w.scrollY]
        : [reflectApply(nativeScrollLeft, target, []), reflectApply(nativeScrollTop, target, [])];
    /** 执行一次原生滚动调用；位置真正改变时记下目标。 */
    const tracked = (target, call) => {
      const before = positionOf(target);
      const result = call();
      const after = positionOf(target);
      if (before[0] !== after[0] || before[1] !== after[1]) queueScroll(target);
      return result;
    };
    for (const name of ['scrollLeft', 'scrollTop']) {
      const desc = Object.getOwnPropertyDescriptor(elementProto, name);
      Object.defineProperty(elementProto, name, {
        ...desc,
        set: new Proxy(desc.set, {
          apply: (target, self, args) =>
            self instanceof w.Element ? tracked(scrollTarget(self), () => reflectApply(target, self, args)) : reflectApply(target, self, args),
        }),
      });
    }
    for (const name of ['scrollTo', 'scroll', 'scrollBy']) {
      elementProto[name] = new Proxy(elementProto[name], {
        apply: (target, self, args) =>
          self instanceof w.Element ? tracked(scrollTarget(self), () => reflectApply(target, self, args)) : reflectApply(target, self, args),
      });
      w[name] = new Proxy(w[name], {
        apply: (target, self, args) => tracked(w.document, () => reflectApply(target, self, args)),
      });
    }
    w.requestAnimationFrame = wrap(nativeRaf, (fn) => {
      requireFunction(fn, 'requestAnimationFrame');
      // 与引擎一致：帧回调触发前先跑本帧的滚动步骤。
      return schedule(
        () => {
          const now = perfNow();
          runScrollSteps();
          reflectApply(fn, w, [now]);
        },
        cfg.frameMs,
        false,
      );
    });
    w.cancelAnimationFrame = wrap(w.cancelAnimationFrame, cancel);
    // 空闲回调：0 ms 定时器；没有原生实现（WebKit）时补上同名函数。
    const idle = (fn) => {
      requireFunction(fn, 'requestIdleCallback');
      return timer(fn, 0, false, [{ didTimeout: false, timeRemaining: () => cfg.idleMs }]);
    };
    w.requestIdleCallback = nativeRic
      ? wrap(nativeRic, idle)
      : function requestIdleCallback(fn) {
          return idle(fn);
        };
    w.cancelIdleCallback = w.cancelIdleCallback
      ? wrap(w.cancelIdleCallback, cancel)
      : function cancelIdleCallback(id) {
          cancel(id);
        };

    // Math.random：与引擎同一 PRNG（mulberry32）与种子；同源框架共用一个序列。
    w.Math.random = wrap(w.Math.random, () => {
      core.randomState = (core.randomState + 0x6d2b79f5) >>> 0;
      let t = core.randomState;
      t = Math.imul(t ^ (t >>> 15), t | 1);
      t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
      return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
    });

    const RealDate = w.Date;
    const now = () => cfg.epoch + core.elapsed;
    const VirtualDate = new Proxy(RealDate, {
      apply: () => new RealDate(now()).toString(),
      construct: (target, args, newTarget) => reflectConstruct(target, args.length === 0 ? [now()] : args, newTarget),
    });
    RealDate.now = wrap(RealDate.now, now);
    RealDate.prototype.constructor = VirtualDate;
    w.Date = VirtualDate;
    perfProto.now = wrap(perfProto.now, perfNow);
    const origin = Object.getOwnPropertyDescriptor(perfProto, 'timeOrigin');
    if (origin?.get) {
      Object.defineProperty(perfProto, 'timeOrigin', {
        ...origin,
        get: new Proxy(origin.get, { apply: () => cfg.epoch + createdAt }),
      });
    }
    const stamp = Object.getOwnPropertyDescriptor(w.Event.prototype, 'timeStamp');
    if (stamp?.get) {
      Object.defineProperty(w.Event.prototype, 'timeStamp', {
        ...stamp,
        get: new Proxy(stamp.get, {
          apply: (target, self) => Math.max(0, virtualAt(core, nativeOrigin + reflectApply(target, self, [])) - createdAt),
        }),
      });
    }

    // 动画：出现过就记下（不看取样那一刻是否还在跑）。CSS 动画 / 过渡经事件发现，Web Animations 经 animate()。
    const noteAnimations = (e) => {
      core.animationsSeen++;
      const doc = e.target?.ownerDocument ?? w.document;
      for (const a of doc.getAnimations()) core.animations.add(a);
    };
    w.addEventListener('animationstart', noteAnimations, true);
    w.addEventListener('transitionrun', noteAnimations, true);
    const elProto = w.Element.prototype;
    elProto.animate = new Proxy(elProto.animate, {
      apply: (target, self, args) => {
        const a = reflectApply(target, self, args);
        core.animationsSeen++;
        core.animations.add(a);
        return a;
      },
    });

    // 网络请求（本地 fetch / XMLHttpRequest）：落定前不判定静止。
    const done = () => {
      core.inflight--;
    };
    const track = (p) => {
      core.inflight++;
      p.then(done, done);
      return p;
    };
    if (typeof w.fetch === 'function') w.fetch = new Proxy(w.fetch, { apply: (t, s, a) => track(reflectApply(t, s, a)) });
    for (const m of ['arrayBuffer', 'blob', 'formData', 'json', 'text']) {
      const proto = w.Response?.prototype;
      if (typeof proto?.[m] === 'function') {
        proto[m] = new Proxy(proto[m], { apply: (t, s, a) => track(reflectApply(t, s, a)) });
      }
    }
    const xhrProto = w.XMLHttpRequest?.prototype;
    if (xhrProto) {
      xhrProto.send = new Proxy(xhrProto.send, {
        apply: (t, s, a) => {
          core.inflight++;
          s.addEventListener('loadend', done, { once: true });
          try {
            return reflectApply(t, s, a);
          } catch (e) {
            done();
            throw e;
          }
        },
      });
    }

    // postMessage（HTML §9.3.3）：消息是目标窗口事件循环里的任务，纳入虚拟时钟——与引擎一样按（到期时刻, 排队序号）
    // 与定时器交错，到期时刻是发送那一刻的虚拟时间，load 前不投递。
    // - postMessage 保持原生、不包装：浏览器按调用那一刻的 incumbent realm（HTML「incumbent settings object」）
    //   定 event.source——V8 取栈顶 JS 帧的 realm，JSC（WebKit callerGlobalObject）取原生 postMessage 下面紧挨的
    //   那一帧。调用方与原生函数之间夹任何属于目标窗口的帧（包装函数、Proxy 陷阱、JSC 里 JS 实现的
    //   Reflect.apply）来源都会变成目标窗口自己；实例访问器虽然不留帧，但只能在属性读取时（实参求值之前）
    //   做事，先取出后调用、只读不调都会错位。所以参考端完全不碰发送一侧，只在目标窗口的消息队列里还原顺序。
    // - 排队位置：同一事件循环的 posted message 任务按入队顺序送达（HTML：同一任务源进同一任务队列）。
    //   每注册一个定时器（setTimeout / setInterval / requestAnimationFrame / 内部帧任务），就同步给每个同源窗口
    //   发一个位置标记（携带该定时器的 id）；目标窗口记下最近到达的标记。页面发来的消息排在它前面最近的那个
    //   标记之后、下一个标记之前：键为（到达那一刻的虚拟时间, 最近标记的 id, 到达序）。定时器的键为
    //   （到期时刻, id, 0）。这与引擎「发送时取全局排队序号、定时器 id 只由定时器消耗」给出同一个全序：
    //   消息在实参里注册的定时器之后、调用之后注册的定时器之前；读取 / typeof / 先取出后调用都不影响顺序，
    //   也不消耗页面看到的定时器 id。发往不同目标、中间没有注册定时器的两条消息按到达先后（同一事件循环
    //   跨框架同样先进先出）。到期时刻取到达那一刻的虚拟时间：驱动每次选下一个任务前都先冲刷（见下），
    //   同一任务里发出的消息在时钟前进之前全部到达，到达时刻的虚拟时间就是发送时刻的。
    // - 冲刷：给每个同源窗口发一个冲刷标记，等它们各自到达（先进先出：在此之前发出的消息都已排进队列）。
    //   只等已确认能收到标记的窗口（见下面的问候标记）。
    //   目标窗口已不再活跃（iframe 被移除、导航走）时标记永远到不了，冲刷不等它（逐帧复查）；发给这种窗口的
    //   消息浏览器同样不投递、不抛异常，引擎亦然（`fully_active`）。
    // - 接收方：捕获阶段第一个监听器截下浏览器投递的 message（数据已按结构化克隆复制），停止传播；标记只用来
    //   记位置 / 应答冲刷，其余排进定时器队列，到期时向 window 重新派发一个同样字段的 MessageEvent。
    //   跨源发送方（不透明源子框架）的消息同样按位置标记排队。
    let lastSeq = core.nextId - 1;
    let redispatching = false;
    core.posts.set(w, w.postMessage);
    const markerOf = (data) => {
      try {
        return data !== null && typeof data === 'object' && Object.hasOwn(data, marker) ? data : null;
      } catch {
        return null;
      }
    };
    w.addEventListener(
      'message',
      (e) => {
        if (redispatching || e.target !== w) return;
        e.stopImmediatePropagation();
        const mark = markerOf(e.data);
        if (mark) {
          if (mark[marker] === 'seq') lastSeq = Math.max(lastSeq, mark.seq);
          else if (mark[marker] === 'flush') core.flushAck?.(w, mark.token);
          else if (mark[marker] === 'hello') core.receiving.add(w);
          return;
        }
        const doc = w.document;
        const init = { data: e.data, origin: e.origin, lastEventId: e.lastEventId, source: e.source, ports: [...e.ports] };
        core.arrivals++;
        core.timers.set(`message:${core.arrivals}`, {
          due: core.elapsed,
          seq: lastSeq,
          order: core.arrivals,
          interval: 0,
          repeat: false,
          alive: () => !w.closed && w.document === doc,
          run: () => {
            redispatching = true;
            try {
              w.dispatchEvent(new w.MessageEvent('message', init));
            } finally {
              redispatching = false;
            }
          },
        });
      },
      true,
    );
    // 问候标记：到达后冲刷才等这个窗口。禁用脚本的文档（不带 allow-scripts 的同源沙箱，由父框架经
    // contentDocument 补装时钟）不执行任何监听器，标记永远收不到，冲刷不能等它；页面发给它的消息同样
    // 不会被处理。还没到达时发给它的消息排在问候标记之后（同一事件循环先进先出），不会被冲刷漏掉。
    try {
      reflectApply(w.postMessage, w, [{ [marker]: 'hello' }, '*']);
    } catch {
      // 窗口正在销毁。
    }

    // 主框架里取 contentWindow / contentDocument 时，给还没装时钟的同源子框架（初始 about:blank）补装。
    const frameProto = w.HTMLIFrameElement.prototype;
    for (const prop of ['contentWindow', 'contentDocument']) {
      const desc = Object.getOwnPropertyDescriptor(frameProto, prop);
      if (desc?.get) {
        Object.defineProperty(frameProto, prop, {
          ...desc,
          get: new Proxy(desc.get, {
            apply: (target, self, args) => {
              const v = reflectApply(target, self, args);
              const win = prop === 'contentWindow' ? v : v?.defaultView;
              if (win) adopt(win, core);
              return v;
            },
          }),
        });
      }
    }

    const handle = { core };
    if (isTop) Object.assign(handle, driverHandle(w, core, nativeRaf));
    Object.defineProperty(w, key, { value: Object.freeze(handle) });
    attachDocument(w, core);
  };

  /** 给同源子框架补装时钟（跨源访问抛错即跳过：它由自己的注入脚本装独立时钟）。 */
  const adopt = (win, core) => {
    try {
      if (!Object.hasOwn(win, key)) installWindow(win, core);
      else attachDocument(win, core);
    } catch {
      // 跨源子框架。
    }
  };

  /** 文档级挂钩：动态外链脚本、图片、DOM 变动。导航后复用窗口（初始 about:blank → 同源文档）时对新文档再装一次。 */
  const attachDocument = (w, core) => {
    const doc = w.document;
    if (core.docs.some((d) => d.doc === doc)) return;
    const JS_TYPE = /^(?:module|(?:text|application)\/(?:x-)?(?:java|ecma)script)?$/i;
    const created = new WeakSet();
    const finished = new WeakSet();
    /** 脚本创建的图片（含未连入文档的 new Image()）。 */
    const images = new Set();
    const noteCreated = (el) => {
      if (el instanceof w.HTMLScriptElement) {
        // 已执行的外链脚本达到上限后，新建的脚本在连入文档前改成不执行的类型：互相插入的脚本链
        // 由此确定地截停（不靠墙钟兜底）。WebKit 的 load 事件会等这类脚本链，不截停就永远到不了 load。
        // 用例此时已判失败，截停后的页面状态不会被取样。
        if (core.scriptsRun >= cfg.maxScripts) {
          core.scriptCapped = true;
          el.type = 'text/x-fushi-layout-capped';
        }
        created.add(el);
      }
      if (el instanceof w.HTMLImageElement) images.add(el);
      return el;
    };
    const docProto = w.Document.prototype;
    if (!Object.hasOwn(docProto, Symbol.for(`${cfg.key}.create`))) {
      Object.defineProperty(docProto, Symbol.for(`${cfg.key}.create`), { value: true });
      for (const name of ['createElement', 'createElementNS']) {
        docProto[name] = new Proxy(docProto[name], {
          apply: (target, self, args) => {
            const el = reflectApply(target, self, args);
            for (const d of core.docs) if (d.doc === self) d.noteCreated(el);
            return el;
          },
        });
      }
      w.Image = new Proxy(w.Image, {
        construct: (target, args, newTarget) => {
          const el = reflectConstruct(target, args, newTarget);
          for (const d of core.docs) if (d.doc === w.document) d.noteCreated(el);
          return el;
        },
      });
    }
    const pendingScripts = () =>
      Array.from(doc.scripts).filter(
        (s) => created.has(s) && s.src && !s.noModule && JS_TYPE.test(s.type.trim()) && !finished.has(s),
      ).length;
    const pendingImages = () =>
      [...doc.images, ...images].filter((img) => (img.currentSrc || img.src) && !img.complete && img.loading !== 'lazy')
        .length;
    const onScriptDone = (e) => {
      const s = e.target;
      if (!(s instanceof w.HTMLScriptElement) || !created.has(s) || finished.has(s)) return;
      finished.add(s);
      core.scriptsRun++;
      const waiters = core.scriptWaiters;
      core.scriptWaiters = [];
      for (const resolve of waiters) resolve();
    };
    doc.addEventListener('load', onScriptDone, true);
    doc.addEventListener('error', onScriptDone, true);
    new w.MutationObserver((records) => {
      core.mutations += records.length;
    }).observe(doc, { subtree: true, childList: true, attributes: true, characterData: true });
    core.docs.push({ win: w, doc, noteCreated, pendingScripts, pendingImages });
  };

  /** 只在主框架：提取器驱动结算的句柄。 */
  const driverHandle = (w, core, nativeRaf) => {
    const live = () => core.docs.filter((d) => !d.win.closed && d.win.document === d.doc);
    const pendingScripts = () => live().reduce((n, d) => n + d.pendingScripts(), 0);
    /** 等 n 个真实帧（原生 requestAnimationFrame；页面的 rAF 已换成虚拟定时器）。 */
    const frames = (n) =>
      new Promise((resolve) => {
        const step = (left) => (left > 0 ? reflectApply(nativeRaf, w, [() => step(left - 1)]) : resolve(true));
        step(n);
      });
    /**
     * 冲刷 postMessage：给每个同源窗口发一个冲刷标记，等它们都到达（先进先出：之前发出的消息都已排进队列）。
     * 不再活跃的窗口（iframe 已移除、已导航走）收不到标记，逐帧复查后不再等它。
     * @returns {Promise<void>}
     */
    const flush = () =>
      new Promise((resolve) => {
        const token = ++core.flushToken;
        /** @type {Map<any, any>} 窗口 → 发冲刷标记时的文档 */
        const waiting = new Map();
        const done = () => {
          for (const [win, doc] of waiting) {
            let gone = true;
            try {
              gone = win.closed || win.document !== doc;
            } catch {
              gone = true;
            }
            if (gone) waiting.delete(win);
          }
          if (waiting.size > 0) return false;
          if (core.flushToken === token) core.flushAck = null;
          resolve();
          return true;
        };
        core.flushAck = (win, t) => {
          if (t !== token) return;
          waiting.delete(win);
          done();
        };
        for (const [win, post] of core.posts) {
          try {
            if (win.closed || !core.receiving.has(win)) continue;
            const doc = win.document;
            reflectApply(post, win, [{ [marker]: 'flush', token }, '*']);
            waiting.set(win, doc);
          } catch {
            // 窗口正在销毁：不等它。
          }
        }
        if (done()) return;
        const poll = () => {
          if (core.flushToken === token && !done()) reflectApply(nativeRaf, w, [poll]);
        };
        reflectApply(nativeRaf, w, [poll]);
      });
    /** 取（到期时刻, 排队位置, 到达序）最早且不晚于截止时刻的任务（定时器或消息），触发它。没有则返回 false。 */
    const fireNext = () => {
      let bestId = 0;
      let best = null;
      for (const [id, t] of core.timers) {
        if (!t.alive()) {
          core.timers.delete(id);
          continue;
        }
        if (t.due <= core.deadline && (best === null || earlier(t, best))) {
          bestId = id;
          best = t;
        }
      }
      if (best === null) return false;
      if (best.due > core.elapsed) advance(core, best.due);
      if (best.repeat) best.due = core.elapsed + best.interval;
      else core.timers.delete(bestId);
      try {
        best.run();
      } catch (e) {
        w.reportError?.(e);
      }
      return true;
    };
    /** 有限动画播完（finish），返回没有确定静止状态的动画。 */
    const finishAnimations = () => {
      const all = new Set(core.animations);
      for (const d of live()) for (const a of d.doc.getAnimations()) all.add(a);
      const bad = [];
      for (const a of all) {
        const state = a.playState;
        if (state === 'idle' || state === 'finished') continue;
        const label = `${a.constructor.name} ${a.animationName ?? a.transitionProperty ?? a.id ?? ''}`.trim();
        const end = a.effect ? a.effect.getComputedTiming().endTime : 0;
        if (end === Infinity) bad.push(`无限动画 ${label}`);
        else if (state === 'paused') {
          // 从一开始就暂停（currentTime 为 0）的停在起点，是确定的；暂停在中途的取决于真实时间。
          if (a.currentTime !== 0 && a.currentTime !== null) bad.push(`暂停在中途的动画 ${label}`);
        } else if (a.playbackRate === 0) bad.push(`播放速率为 0 的动画 ${label}`);
        else a.finish();
      }
      return bad;
    };
    /** 还没落定的真实时间来源（请求、图片、外链脚本、字体、load 后插入还没加载完的同源子框架）。 */
    const unsettled = () =>
      core.inflight > 0 ||
      pendingScripts() > 0 ||
      live().some((d) => d.pendingImages() > 0 || d.doc.fonts.status === 'loading' || d.doc.readyState !== 'complete');
    return {
      /** 开始一次结算：截止时刻 = 当前虚拟时刻 + maxMs。 */
      begin(maxMs) {
        core.deadline = core.elapsed + maxMs;
        core.fired = 0;
        core.scriptsRun = 0;
        return core.elapsed;
      },
      frames,
      /**
       * 先等动态外链脚本执行完，再触发一个到期定时器。
       * 返回 'fired'（触发了一个）、'idle'（截止前没有到期的了）、'cap'（已达次数上限）
       * 或 'script-cap'（本次结算执行的外链脚本超过上限）。
       */
      async next(maxSteps) {
        while (pendingScripts() > 0 && core.scriptsRun <= cfg.maxScripts) {
          await new Promise((resolve) => core.scriptWaiters.push(resolve));
        }
        // 上一个任务（及其间的真实时间回调）发出的消息先全部排进队列，再选下一个任务。
        await flush();
        if (core.scriptCapped || core.scriptsRun > cfg.maxScripts) return 'script-cap';
        if (core.fired >= maxSteps) return 'cap';
        if (!fireNext()) return 'idle';
        core.fired++;
        return 'fired';
      },
      /**
       * 定时器结算完之后：播完有限动画，等真实时间来源落定与两个真实帧，报告这期间页面是否还有变化。
       * @param {boolean} capped 本次结算已达触发上限（截止前仍到期的定时器不算变化）
       */
      async rest(capped) {
        const mutations = core.mutations;
        const seen = core.animationsSeen;
        const bad = finishAnimations();
        if (bad.length > 0) return { bad, changed: false };
        for (;;) {
          await Promise.all(live().map((d) => d.doc.fonts.ready));
          if (unsettled()) {
            await frames(1);
            continue;
          }
          await frames(2);
          await flush();
          if (!unsettled()) break;
        }
        const due = !capped && [...core.timers.values()].some((t) => t.alive() && t.due <= core.deadline);
        const changed = core.mutations !== mutations || core.animationsSeen !== seen || due || pendingScripts() > 0;
        return { bad: [], changed };
      },
    };
  };

  const g = globalThis;
  if (Object.hasOwn(g, key)) {
    attachDocument(g, g[key].core);
    return;
  }
  let core = null;
  if (!Object.is(g.top, g.self)) {
    try {
      core = g.top[key]?.core ?? null;
    } catch {
      core = null;
    }
    // 取不到主框架时钟（跨源 / 不透明源子框架）：独立的、永不推进的时钟。不注册提取器句柄。
    if (core === null) {
      core = createCore(g);
      core.docs.push({ frozen: true });
    }
  }
  installWindow(g, core ?? createCore(g));
}

/**
 * 构造在新文档创建时执行的注入脚本（须先于矩阵注入与任何页面脚本注册；主框架与子框架都要执行）。
 * @returns {string}
 */
export function buildScriptClockInjectScript() {
  const cfg = {
    key: HANDLE_KEY,
    epoch: VIRTUAL_EPOCH_MS,
    frameMs: FRAME_MS,
    seed: RANDOM_SEED,
    idleMs: IDLE_REMAINING_MS,
    maxTimers: MAX_TIMERS,
    maxScripts: SETTLE_MAX_SCRIPTS,
  };
  return `(${installScriptClock.toString()})(${JSON.stringify(cfg)});`;
}

/**
 * 在页面里执行：等字体就绪，再等两个真实帧（经时钟句柄调原生 requestAnimationFrame）。
 * 供不能在隔离世界里求值的驱动（WebKit 提取器）替代 steps.mjs 的 SETTLE_JS。
 */
export const CLOCK_SETTLE_JS = `document.fonts.ready.then(() => ${HANDLE}.frames(2))`;

/**
 * 在页面里执行：列出仍在播放的动画。结算已把有限动画播完，这里只是取样前的复核：
 * 结算之后又冒出来的动画同样判失败。
 */
export const ANIMATIONS_JS = `document.getAnimations().filter((a) => a.playState !== 'finished' && a.playState !== 'idle' && !(a.playState === 'paused' && a.currentTime === 0)).map((a) => (a.constructor.name + ' ' + (a.animationName ?? a.transitionProperty ?? a.id ?? '')).trim())`;

/**
 * 一次结算的结果：'idle' 表示截止前的定时器都已触发（稳定）；'cap' 表示触发次数达到上限，与引擎一样就地取样。
 * @typedef {'idle' | 'cap'} SettleOutcome
 */

/**
 * 触发定时器直到截止前没有到期的（idle）或达到次数上限（cap）。
 * 每触发一个定时器都是一次独立的求值，求值之间浏览器照常跑微任务与其它任务（事件、脚本加载），
 * 与引擎「每个回调后跑完挂起的作业」一致。
 * @param {(expression: string) => Promise<unknown>} evaluate
 * @returns {Promise<SettleOutcome>}
 */
async function fireDueTimers(evaluate) {
  // 每次 next 至多触发一个回调；外加最后一次返回 idle / cap 的调用。触发次数在一次结算的各轮间累计。
  for (let i = 0; i <= SETTLE_MAX_STEPS; i++) {
    const r = await evaluate(`${HANDLE}.next(${SETTLE_MAX_STEPS})`);
    if (r === 'idle' || r === 'cap') return r;
    if (r === 'script-cap') throw new Error(`一次结算执行的动态外链脚本超过上限 ${SETTLE_MAX_SCRIPTS}`);
    if (r !== 'fired') throw new Error(`虚拟时钟返回了意外结果：${JSON.stringify(r)}`);
  }
  throw new Error('虚拟时钟结算没有在次数上限内结束');
}

/**
 * 按引擎语义结算一次：load 后、每个交互步骤后各调用一次。先触发到期定时器，再播完有限动画、等真实时间来源
 * 落定；这期间页面有变化就再来一轮，直到一轮里什么都没变（静止状态）。
 * @param {(expression: string) => Promise<unknown>} evaluate 在页面主世界求值（等 Promise），异常即抛错
 * @returns {Promise<SettleOutcome>}
 */
export async function settleScriptClock(evaluate) {
  const began = await evaluate(`${HANDLE}?.begin?.(${SETTLE_MAX_MS}) ?? null`);
  if (typeof began !== 'number') throw new Error('页面里没有参考端虚拟时钟（注入脚本未生效）');
  for (let round = 0; round < REST_MAX_ROUNDS; round++) {
    const outcome = await fireDueTimers(evaluate);
    const rest = /** @type {{ bad: string[], changed: boolean }} */ (
      await evaluate(`${HANDLE}.rest(${outcome === 'cap'})`)
    );
    if (rest.bad.length > 0) {
      throw new Error(`页面有没有确定静止状态的动画（引擎不实现动画，不在随机时刻取样）：[${rest.bad.join(', ')}]`);
    }
    if (!rest.changed) return outcome;
  }
  throw new Error(`结算后页面在 ${REST_MAX_ROUNDS} 轮内仍未静止（动画结束事件、图片 / 请求回调等持续改动页面）`);
}
