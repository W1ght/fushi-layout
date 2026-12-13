// 词典用 DOM 子集与 W3C 事件/样式/虚拟时钟垫片（由 fl_script 在沙箱 QuickJS 上下文中初始化）。
// 零网络能力（不暴露 fetch / XMLHttpRequest / WebSocket / EventSource）。
//
// 本文件求值结果是一个函数，由 Rust 以 (globalThis, native, options) 调用一次：
// - `native` 是 Rust 原生桥，只存在于本闭包内，词典脚本无法取得；
// - 返回值是宿主入口（生命周期事件、点击、定时器），由 Rust 持有引用，不挂到任何全局对象上。
function installDom(global, native, options) {
  'use strict';

  const reflectApply = Reflect.apply;
  const maxErrorChars = Math.max(0, Number(options.maxErrorChars) || 0);
  const nodeCache = new Map();
  const listenerMap = new Map();
  const timerCallbacks = new Map();
  let readyStateValue = 'loading';

  function camelToKebab(prop) {
    if (prop === 'cssFloat' || prop === 'styleFloat') return 'float';
    if (prop.startsWith('--')) return prop;
    return prop.replace(/[A-Z]/g, (m) => '-' + m.toLowerCase());
  }

  function kebabToCamel(prop) {
    if (prop === 'float') return 'cssFloat';
    if (prop.startsWith('--')) return prop;
    return prop.replace(/-([a-z])/g, (_, ch) => ch.toUpperCase());
  }

  class DOMException extends Error {
    constructor(message, name) {
      super(message === undefined ? '' : String(message));
      this.name = name === undefined ? 'Error' : String(name);
    }
  }

  // 原生桥的变更类调用失败时返回 "Name:message" 字符串，这里转成 DOMException。
  function domResult(r) {
    if (typeof r === 'string') {
      const i = r.indexOf(':');
      throw new DOMException(r.slice(i + 1), r.slice(0, i));
    }
    return r;
  }

  // 可能撞上 Rust 侧配额（属性 / 文本字节、属性条数、定时器个数）的原生调用：失败时同样抛
  // DOMException（QuotaExceededError），脚本可以捕获。
  for (const name of ['setAttr', 'setText', 'scheduleTimer']) {
    const raw = native[name];
    native[name] = function (...args) {
      return domResult(reflectApply(raw, native, args));
    };
  }

  // 只接受本垫片创建的节点包装对象，拒绝 `{ _id: 123 }` 之类的伪造对象。
  function idOf(node, what) {
    if (node !== null && typeof node === 'object') {
      const id = node._id;
      if (typeof id === 'number' && nodeCache.get(id) === node) return id;
    }
    throw new TypeError((what || 'parameter') + " is not of type 'Node'.");
  }

  function parseInlineStyleMap(raw) {
    const map = new Map();
    if (!raw) return map;
    for (const part of String(raw).split(';')) {
      const idx = part.indexOf(':');
      if (idx <= 0) continue;
      const key = part.slice(0, idx).trim().toLowerCase();
      let val = part.slice(idx + 1).trim();
      if (val.toLowerCase().endsWith('!important')) {
        val = val.slice(0, -10).trim();
      }
      if (key && val) map.set(key, val);
    }
    return map;
  }

  function serializeInlineStyleMap(map) {
    const parts = [];
    for (const [k, v] of map.entries()) {
      parts.push(k + ': ' + v);
    }
    return parts.join('; ');
  }

  function createStyleProxy(nodeId) {
    const target = {
      get cssText() {
        return native.getAttr(nodeId, 'style') || '';
      },
      set cssText(val) {
        const s = val == null ? '' : String(val).trim();
        if (s) {
          native.setAttr(nodeId, 'style', s);
        } else {
          native.removeAttr(nodeId, 'style');
        }
      },
      getPropertyValue(name) {
        const map = parseInlineStyleMap(native.getAttr(nodeId, 'style') || '');
        return map.get(String(name).trim().toLowerCase()) || '';
      },
      setProperty(name, value) {
        const key = String(name).trim().toLowerCase();
        const map = parseInlineStyleMap(native.getAttr(nodeId, 'style') || '');
        const s = value == null ? '' : String(value).trim();
        if (!s) {
          map.delete(key);
        } else {
          map.set(key, s);
        }
        const serialized = serializeInlineStyleMap(map);
        if (serialized) {
          native.setAttr(nodeId, 'style', serialized);
        } else {
          native.removeAttr(nodeId, 'style');
        }
      },
      removeProperty(name) {
        const key = String(name).trim().toLowerCase();
        const map = parseInlineStyleMap(native.getAttr(nodeId, 'style') || '');
        const prev = map.get(key) || '';
        map.delete(key);
        const serialized = serializeInlineStyleMap(map);
        if (serialized) {
          native.setAttr(nodeId, 'style', serialized);
        } else {
          native.removeAttr(nodeId, 'style');
        }
        return prev;
      },
    };

    return new Proxy(target, {
      get(obj, prop, receiver) {
        if (typeof prop === 'symbol' || prop in obj) {
          return Reflect.get(obj, prop, receiver);
        }
        return obj.getPropertyValue(camelToKebab(String(prop)));
      },
      set(obj, prop, value, receiver) {
        if (typeof prop === 'symbol' || prop in obj) {
          return Reflect.set(obj, prop, value, receiver);
        }
        obj.setProperty(camelToKebab(String(prop)), value);
        return true;
      },
      has(obj, prop) {
        if (typeof prop === 'symbol' || prop in obj) return true;
        return typeof prop === 'string';
      },
    });
  }

  function createComputedStyleProxy(styleObj) {
    const target = {
      getPropertyValue(name) {
        const key = String(name).trim().toLowerCase();
        return Object.hasOwn(styleObj, key) ? styleObj[key] : '';
      },
    };
    return new Proxy(target, {
      get(obj, prop, receiver) {
        if (typeof prop === 'symbol' || prop in obj) {
          return Reflect.get(obj, prop, receiver);
        }
        return obj.getPropertyValue(camelToKebab(String(prop)));
      },
    });
  }

  function createDatasetProxy(nodeId) {
    return new Proxy(
      {},
      {
        get(_, prop) {
          if (typeof prop === 'symbol') return undefined;
          const attr = 'data-' + camelToKebab(String(prop));
          const val = native.getAttr(nodeId, attr);
          return val === null ? undefined : val;
        },
        set(_, prop, value) {
          if (typeof prop === 'symbol') return false;
          const attr = 'data-' + camelToKebab(String(prop));
          native.setAttr(nodeId, attr, String(value));
          return true;
        },
        deleteProperty(_, prop) {
          if (typeof prop === 'symbol') return false;
          const attr = 'data-' + camelToKebab(String(prop));
          native.removeAttr(nodeId, attr);
          return true;
        },
        ownKeys() {
          const pairs = JSON.parse(native.getAttrsJson(nodeId));
          const keys = [];
          for (const [k] of pairs) {
            if (k.startsWith('data-')) keys.push(kebabToCamel(k.slice(5)));
          }
          return keys;
        },
        getOwnPropertyDescriptor(_, prop) {
          const attr = 'data-' + camelToKebab(String(prop));
          const val = native.getAttr(nodeId, attr);
          if (val === null) return undefined;
          return { enumerable: true, configurable: true, value: val };
        },
      }
    );
  }

  class DOMTokenList {
    constructor(nodeId) {
      this._id = nodeId;
    }
    _tokens() {
      const raw = native.getAttr(this._id, 'class') || '';
      return raw.trim() ? raw.trim().split(/\s+/) : [];
    }
    _save(tokens) {
      native.setAttr(this._id, 'class', tokens.join(' '));
    }
    get length() {
      return this._tokens().length;
    }
    item(index) {
      const list = this._tokens();
      return index >= 0 && index < list.length ? list[index] : null;
    }
    contains(token) {
      return this._tokens().includes(String(token));
    }
    add(...tokens) {
      const list = this._tokens();
      for (const t of tokens) {
        const s = String(t).trim();
        if (s && !list.includes(s)) list.push(s);
      }
      this._save(list);
    }
    remove(...tokens) {
      const rm = new Set(tokens.map((t) => String(t).trim()));
      this._save(this._tokens().filter((t) => !rm.has(t)));
    }
    toggle(token, force) {
      const s = String(token).trim();
      const has = this.contains(s);
      if (force === true) {
        this.add(s);
        return true;
      }
      if (force === false) {
        this.remove(s);
        return false;
      }
      if (has) {
        this.remove(s);
        return false;
      }
      this.add(s);
      return true;
    }
    replace(oldTok, newTok) {
      const list = this._tokens();
      const idx = list.indexOf(String(oldTok));
      if (idx < 0) return false;
      list[idx] = String(newTok);
      this._save(list);
      return true;
    }
    toString() {
      return native.getAttr(this._id, 'class') || '';
    }
  }

  class Event {
    constructor(type, init) {
      const opts = init || {};
      this.type = String(type);
      this.bubbles = Boolean(opts.bubbles);
      this.cancelable = Boolean(opts.cancelable);
      this.composed = Boolean(opts.composed);
      this.defaultPrevented = false;
      this.target = null;
      this.currentTarget = null;
      this.eventPhase = 0;
      this.timeStamp = Date.now();
      this._stopped = false;
      this._immediateStopped = false;
    }
    preventDefault() {
      if (this.cancelable) this.defaultPrevented = true;
    }
    stopPropagation() {
      this._stopped = true;
    }
    stopImmediatePropagation() {
      this._stopped = true;
      this._immediateStopped = true;
    }
  }

  class CustomEvent extends Event {
    constructor(type, init) {
      super(type, init);
      this.detail = init && 'detail' in init ? init.detail : null;
    }
  }

  function normalizeCapture(options) {
    if (typeof options === 'boolean') return options;
    if (options && typeof options === 'object') return Boolean(options.capture);
    return false;
  }

  function invokeTargetListeners(target, event, capturePhase) {
    const map = listenerMap.get(target);
    if (!map) return;
    const entries = map.get(event.type);
    if (!entries || entries.length === 0) return;

    event.currentTarget = target;
    for (const entry of entries.slice()) {
      if (event._immediateStopped) break;
      if (entry.capture !== capturePhase) continue;
      if (entry.once) {
        target.removeEventListener(event.type, entry.fn, entry.capture);
      }
      // 监听器抛错只上报、不打断后续监听器与事件传播（与浏览器一致）。
      try {
        if (typeof entry.fn === 'function') {
          reflectApply(entry.fn, target, [event]);
        } else if (entry.fn && typeof entry.fn.handleEvent === 'function') {
          entry.fn.handleEvent(event);
        }
      } catch (err) {
        reportError(err);
      }
    }
  }

  function buildEventPath(target) {
    const path = [];
    let cur = target;
    while (cur) {
      path.push(cur);
      if (cur === global.document) {
        path.push(global);
        break;
      }
      cur = cur.parentNode || null;
    }
    return path;
  }

  function reportError(err) {
    let text;
    try {
      // QuickJS 的 `stack` 只有调用帧、不含 "Name: message"，两者拼起来上报。
      text = String(err);
      const stack = err !== null && typeof err === 'object' ? err.stack : undefined;
      if (typeof stack === 'string' && stack !== '') text += '\n' + stack;
    } catch (_) {
      text = '<无法转成字符串的异常>';
    }
    // Rust 侧错误列表有字节配额；超长文本先在这里截断，不把整份复制过去。
    if (text.length > maxErrorChars) text = text.slice(0, maxErrorChars);
    native.reportError(text);
  }

  // `<a href>` 的默认动作：由 Rust 沿祖先找 `<a>` 并判断协议（大小写不敏感、去首尾空白），
  // 且只在宿主驱动的用户点击期间生效；脚本自行 dispatch 的点击不会产生宿主动作。
  function maybeDispatchAnchorProtocol(target, event) {
    if (event.type !== 'click' || event.defaultPrevented) return;
    if (typeof target._id === 'number') native.activateAnchor(target._id);
  }

  class EventTarget {
    addEventListener(type, fn, options) {
      if (!fn) return;
      const capture = normalizeCapture(options);
      const once = Boolean(options && typeof options === 'object' && options.once);
      let map = listenerMap.get(this);
      if (!map) {
        map = new Map();
        listenerMap.set(this, map);
      }
      let list = map.get(type);
      if (!list) {
        list = [];
        map.set(type, list);
      }
      const exists = list.some((e) => e.fn === fn && e.capture === capture);
      if (!exists) list.push({ fn, capture, once });
    }

    removeEventListener(type, fn, options) {
      const map = listenerMap.get(this);
      if (!map) return;
      const list = map.get(type);
      if (!list) return;
      const capture = normalizeCapture(options);
      map.set(
        type,
        list.filter((e) => e.fn !== fn || e.capture !== capture)
      );
    }

    dispatchEvent(event) {
      event.target = this;
      const path = buildEventPath(this);
      // 1. 捕获阶段（从 window/document 向下至目标父节点）
      event.eventPhase = 1;
      for (let i = path.length - 1; i > 0; i--) {
        if (event._stopped) break;
        invokeTargetListeners(path[i], event, true);
      }
      // 2. 目标阶段
      if (!event._stopped) {
        event.eventPhase = 2;
        invokeTargetListeners(this, event, true);
        if (!event._immediateStopped) {
          invokeTargetListeners(this, event, false);
        }
      }
      // 3. 冒泡阶段
      if (event.bubbles && !event._stopped) {
        event.eventPhase = 3;
        for (let i = 1; i < path.length; i++) {
          if (event._stopped) break;
          invokeTargetListeners(path[i], event, false);
        }
      }
      event.currentTarget = null;
      event.eventPhase = 0;
      maybeDispatchAnchorProtocol(this, event);
      return !event.defaultPrevented;
    }
  }

  function wrapIdList(ids) {
    return ids.map((id) => wrapNode(id));
  }

  function wrapNullable(id) {
    return id < 0 ? null : wrapNode(id);
  }

  class Node extends EventTarget {
    constructor(id, nodeType, nodeName) {
      super();
      Object.defineProperty(this, '_id', {
        value: id,
        writable: false,
        enumerable: false,
        configurable: false,
      });
      this.nodeType = nodeType;
      this.nodeName = nodeName;
      this.namespaceURI = null;
    }
    get ownerDocument() {
      return this.nodeType === 9 ? null : global.document;
    }
    get parentNode() {
      return wrapNullable(native.getParent(this._id));
    }
    get parentElement() {
      const p = this.parentNode;
      return p && p.nodeType === 1 ? p : null;
    }
    get childNodes() {
      return wrapIdList(JSON.parse(native.getChildNodesJson(this._id)));
    }
    get firstChild() {
      const list = this.childNodes;
      return list.length > 0 ? list[0] : null;
    }
    get lastChild() {
      const list = this.childNodes;
      return list.length > 0 ? list[list.length - 1] : null;
    }
    get previousSibling() {
      return wrapNullable(native.getSibling(this._id, -1, false));
    }
    get nextSibling() {
      return wrapNullable(native.getSibling(this._id, 1, false));
    }
    get textContent() {
      return native.getText(this._id);
    }
    set textContent(val) {
      domResult(native.setText(this._id, val == null ? '' : String(val)));
    }
    get nodeValue() {
      if (this.nodeType === 3 || this.nodeType === 8) return native.getText(this._id);
      return null;
    }
    set nodeValue(val) {
      if (this.nodeType === 3 || this.nodeType === 8) {
        domResult(native.setText(this._id, val == null ? '' : String(val)));
      }
    }
    get isConnected() {
      return native.isConnected(this._id);
    }
    appendChild(child) {
      domResult(native.appendChild(this._id, idOf(child, 'node')));
      return child;
    }
    insertBefore(newChild, refChild) {
      const refId = refChild == null ? -1 : idOf(refChild, 'child');
      domResult(native.insertBefore(this._id, idOf(newChild, 'node'), refId));
      return newChild;
    }
    removeChild(child) {
      domResult(native.removeChild(this._id, idOf(child, 'child')));
      return child;
    }
    replaceChild(newChild, oldChild) {
      domResult(native.replaceChild(this._id, idOf(newChild, 'node'), idOf(oldChild, 'child')));
      return oldChild;
    }
    cloneNode(deep) {
      return wrapNode(domResult(native.cloneNode(this._id, Boolean(deep))));
    }
    contains(other) {
      if (other == null) return false;
      return native.contains(this._id, idOf(other, 'other'));
    }
    compareDocumentPosition(other) {
      return native.comparePos(this._id, idOf(other, 'other'));
    }
    hasChildNodes() {
      return this.childNodes.length > 0;
    }
    remove() {
      if (this.parentNode) this.parentNode.removeChild(this);
    }
  }

  Node.ELEMENT_NODE = 1;
  Node.TEXT_NODE = 3;
  Node.COMMENT_NODE = 8;
  Node.DOCUMENT_NODE = 9;
  Node.DOCUMENT_FRAGMENT_NODE = 11;

  class Text extends Node {
    constructor(id) {
      super(id, 3, '#text');
    }
    get data() {
      return native.getText(this._id);
    }
    set data(val) {
      domResult(native.setText(this._id, val == null ? '' : String(val)));
    }
    get length() {
      return this.data.length;
    }
  }

  class Comment extends Node {
    constructor(id) {
      super(id, 8, '#comment');
    }
    get data() {
      return native.getText(this._id);
    }
    set data(val) {
      domResult(native.setText(this._id, val == null ? '' : String(val)));
    }
  }

  class DocumentFragment extends Node {
    constructor(id) {
      super(id, 11, '#document-fragment');
    }
    get children() {
      return wrapIdList(JSON.parse(native.getChildrenJson(this._id)));
    }
    querySelector(sel) {
      return wrapNullable(native.queryOne(this._id, String(sel)));
    }
    querySelectorAll(sel) {
      return wrapIdList(JSON.parse(native.queryAllJson(this._id, String(sel))));
    }
  }

  class Element extends Node {
    constructor(id, tagLower) {
      super(id, 1, tagLower.toUpperCase());
      this.tagName = tagLower.toUpperCase();
      this._style = createStyleProxy(id);
      this._classList = new DOMTokenList(id);
      this._dataset = createDatasetProxy(id);
    }
    get style() {
      return this._style;
    }
    get classList() {
      return this._classList;
    }
    get dataset() {
      return this._dataset;
    }
    get id() {
      return native.getAttr(this._id, 'id') || '';
    }
    set id(val) {
      native.setAttr(this._id, 'id', String(val));
    }
    get className() {
      return native.getAttr(this._id, 'class') || '';
    }
    set className(val) {
      native.setAttr(this._id, 'class', String(val));
    }
    get href() {
      return native.getAttr(this._id, 'href') || '';
    }
    set href(val) {
      native.setAttr(this._id, 'href', String(val));
    }
    get src() {
      return native.getAttr(this._id, 'src') || '';
    }
    set src(val) {
      native.setAttr(this._id, 'src', String(val));
    }
    get type() {
      return native.getAttr(this._id, 'type') || '';
    }
    set type(val) {
      native.setAttr(this._id, 'type', String(val));
    }
    get value() {
      const v = native.getAttr(this._id, 'value');
      return v === null ? '' : v;
    }
    set value(val) {
      native.setAttr(this._id, 'value', String(val));
    }
    get checked() {
      return native.hasAttr(this._id, 'checked');
    }
    set checked(val) {
      if (val) native.setAttr(this._id, 'checked', '');
      else native.removeAttr(this._id, 'checked');
    }
    get disabled() {
      return native.hasAttr(this._id, 'disabled');
    }
    set disabled(val) {
      if (val) native.setAttr(this._id, 'disabled', '');
      else native.removeAttr(this._id, 'disabled');
    }
    get innerHTML() {
      return native.getInnerHtml(this._id);
    }
    set innerHTML(val) {
      domResult(native.setInnerHtml(this._id, val == null ? '' : String(val)));
    }
    get outerHTML() {
      return native.getOuterHtml(this._id);
    }
    get text() {
      return this.textContent;
    }
    set text(val) {
      this.textContent = val;
    }
    get children() {
      return wrapIdList(JSON.parse(native.getChildrenJson(this._id)));
    }
    get firstElementChild() {
      const c = this.children;
      return c.length > 0 ? c[0] : null;
    }
    get lastElementChild() {
      const c = this.children;
      return c.length > 0 ? c[c.length - 1] : null;
    }
    get previousElementSibling() {
      return wrapNullable(native.getSibling(this._id, -1, true));
    }
    get nextElementSibling() {
      return wrapNullable(native.getSibling(this._id, 1, true));
    }
    get attributes() {
      const pairs = JSON.parse(native.getAttrsJson(this._id));
      return pairs.map(([name, value]) => ({ name, value, specified: true }));
    }
    getAttribute(name) {
      return native.getAttr(this._id, String(name));
    }
    setAttribute(name, value) {
      native.setAttr(this._id, String(name), String(value));
    }
    removeAttribute(name) {
      native.removeAttr(this._id, String(name));
    }
    hasAttribute(name) {
      return native.hasAttr(this._id, String(name));
    }
    querySelector(sel) {
      return wrapNullable(native.queryOne(this._id, String(sel)));
    }
    querySelectorAll(sel) {
      return wrapIdList(JSON.parse(native.queryAllJson(this._id, String(sel))));
    }
    getElementsByTagName(tag) {
      return wrapIdList(JSON.parse(native.getByTagJson(this._id, String(tag))));
    }
    getElementsByClassName(cls) {
      return wrapIdList(JSON.parse(native.getByClassJson(this._id, String(cls))));
    }
    matches(sel) {
      return native.matches(this._id, String(sel));
    }
    webkitMatchesSelector(sel) {
      return this.matches(sel);
    }
    closest(sel) {
      let cur = this;
      while (cur && cur.nodeType === 1) {
        if (cur.matches(sel)) return cur;
        cur = cur.parentElement;
      }
      return null;
    }
    click() {
      const ev = new Event('click', { bubbles: true, cancelable: true });
      this.dispatchEvent(ev);
    }
    getBoundingClientRect() {
      return JSON.parse(native.getRectJson(this._id));
    }
    getClientRects() {
      const r = this.getBoundingClientRect();
      return r.width > 0 || r.height > 0 ? [r] : [];
    }
    get offsetWidth() {
      return this.getBoundingClientRect().width;
    }
    get offsetHeight() {
      return this.getBoundingClientRect().height;
    }
    get clientWidth() {
      return this.offsetWidth;
    }
    get clientHeight() {
      return this.offsetHeight;
    }
    get scrollWidth() {
      return this.offsetWidth;
    }
    get scrollHeight() {
      return this.offsetHeight;
    }
    get offsetParent() {
      return this.parentElement;
    }
  }

  class HTMLElement extends Element {}

  class Document extends Node {
    constructor(id) {
      super(id, 9, '#document');
      this.compatMode = 'CSS1Compat';
      this.defaultView = global;
      this.location = global.location;
      this.implementation = {
        createHTMLDocument() {
          return wrapNode(domResult(native.createSubDocument()));
        },
      };
    }
    get readyState() {
      return readyStateValue;
    }
    get documentElement() {
      return wrapNullable(native.getSpecialNode(this._id, 'html'));
    }
    get head() {
      return wrapNullable(native.getSpecialNode(this._id, 'head'));
    }
    get body() {
      return wrapNullable(native.getSpecialNode(this._id, 'body'));
    }
    createElement(tag) {
      return wrapNode(domResult(native.createElem(String(tag))));
    }
    createElementNS(_, tag) {
      return this.createElement(tag);
    }
    createTextNode(text) {
      return wrapNode(domResult(native.createText(String(text))));
    }
    createComment(text) {
      return wrapNode(domResult(native.createComment(String(text))));
    }
    createDocumentFragment() {
      return wrapNode(domResult(native.createFragment()));
    }
    getElementById(id) {
      return wrapNullable(native.getById(this._id, String(id)));
    }
    getElementsByTagName(tag) {
      return wrapIdList(JSON.parse(native.getByTagJson(this._id, String(tag))));
    }
    getElementsByClassName(cls) {
      return wrapIdList(JSON.parse(native.getByClassJson(this._id, String(cls))));
    }
    querySelector(sel) {
      return wrapNullable(native.queryOne(this._id, String(sel)));
    }
    querySelectorAll(sel) {
      return wrapIdList(JSON.parse(native.queryAllJson(this._id, String(sel))));
    }
  }

  function wrapNode(id) {
    const cached = nodeCache.get(id);
    if (cached) return cached;
    const info = JSON.parse(native.getNodeInfoJson(id));
    let inst;
    if (info.nodeType === 9) {
      inst = new Document(id);
    } else if (info.nodeType === 1) {
      inst = new HTMLElement(id, info.tag);
    } else if (info.nodeType === 3) {
      inst = new Text(id);
    } else if (info.nodeType === 8) {
      inst = new Comment(id);
    } else {
      inst = new DocumentFragment(id);
    }
    nodeCache.set(id, inst);
    return inst;
  }

  // 挂载 Window / EventTarget 能力与虚拟时钟定时器（零真实睡眠、确定性结算动画）。
  const windowEvents = new EventTarget();
  global.addEventListener = windowEvents.addEventListener.bind(windowEvents);
  global.removeEventListener = windowEvents.removeEventListener.bind(windowEvents);
  global.dispatchEvent = windowEvents.dispatchEvent.bind(windowEvents);

  global.window = global;
  global.self = global;
  global.top = global;
  global.parent = global;
  global.innerWidth = 360;
  global.innerHeight = 640;
  global.pageXOffset = 0;
  global.pageYOffset = 0;
  global.scrollTo = function () {};
  global.navigator = { userAgent: 'fushi-layout', language: 'en-US', languages: ['en-US'] };
  global.location = {
    _href: 'about:blank',
    get href() {
      return this._href;
    },
    set href(val) {
      // 仅在宿主驱动的用户点击期间生效（Rust 侧判定协议与用户激活），否则静默忽略。
      native.navigate(String(val));
    },
    protocol: 'about:',
    hostname: '',
    pathname: 'blank',
    search: '',
    hash: '',
  };

  global.EventTarget = EventTarget;
  global.Node = Node;
  global.Element = Element;
  global.HTMLElement = HTMLElement;
  global.Document = Document;
  global.DocumentFragment = DocumentFragment;
  global.Text = Text;
  global.Comment = Comment;
  global.DOMTokenList = DOMTokenList;
  global.DOMException = DOMException;
  global.Event = Event;
  global.CustomEvent = CustomEvent;

  global.document = wrapNode(0);

  global.getComputedStyle = function (el) {
    const raw = JSON.parse(native.getComputedStyleJson(idOf(el, 'elt')));
    return createComputedStyleProxy(raw);
  };

  // 确定性 Date：QuickJS 没有宿主时钟 / 时区钩子，这里把全局 Date 包成「虚拟时钟 + 固定 UTC」：
  // 当前时间取 Rust 侧虚拟时钟（native.now），按本地时间解释的构造 / 解析 / 读写 / 格式化
  // 一律改走 UTC，结果与宿主机时区无关（不调用任何读宿主时区的原生实现）。
  const NativeDate = Date;
  const nativeDateProto = NativeDate.prototype;
  const nativeUTC = NativeDate.UTC;
  const nativeGetTime = nativeDateProto.getTime;
  const nativeSetTime = nativeDateProto.setTime;
  const nativeSetUTCFullYear = nativeDateProto.setUTCFullYear;
  const nativeSetUTCHours = nativeDateProto.setUTCHours;
  const reflectConstruct = Reflect.construct;
  const mathFloor = Math.floor;
  const dayNames = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'];
  const monthNames = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];

  // ---- 日期串解析：逐字移植 QuickJS-ng 0.11 的 `js_Date_parse`（ISO 格式与 toString /
  // toUTCString 等其他格式、时区缩写表与字段范围检查都相同），唯一区别是「不带时区」的串按 UTC
  // 解释，而原生实现按宿主本地时间解释（Windows 上还不认 TZ 环境变量）。不再先按本地解析再扣
  // 宿主偏移，因此时区缩写（PST、EST 等）、夏令时边界都与宿主无关。
  const tzAbbreviations = [
    ['GMT', 0], ['UTC', 0], ['UT', 0], ['Z', 0],
    ['EDT', -4 * 60], ['EST', -5 * 60], ['CDT', -5 * 60], ['CST', -6 * 60],
    ['MDT', -6 * 60], ['MST', -7 * 60], ['PDT', -7 * 60], ['PST', -8 * 60],
    ['WET', 0], ['WEST', 60], ['CET', 60], ['CEST', 120], ['EET', 120], ['EEST', 180],
  ];
  const monthAbbr = 'JANFEBMARAPRMAYJUNJULAUGSEPOCTNOVDEC';

  function upperAscii(c) {
    return c >= 97 && c <= 122 ? c - 32 : c;
  }

  function isDigitCode(c) {
    return c >= 48 && c <= 57;
  }

  function inStopList(c, list) {
    if (c === 0) return true;
    for (let i = 0; i < list.length; i++) {
      if (list.charCodeAt(i) === c) return true;
    }
    return false;
  }

  // 以下 `sp` 是 0 结尾的字节码数组，`st.p` 是读位置，对应 C 的 `sp` / `*pp`。
  function dpDigits(sp, st, minDigits, maxDigits) {
    let v = 0;
    let p = st.p;
    const start = p;
    while (isDigitCode(sp[p])) {
      if (v >= 100000000) return null;
      v = v * 10 + sp[p] - 48;
      p++;
      if (p - start === maxDigits) break;
    }
    if (p - start < minDigits) return null;
    st.p = p;
    return v;
  }

  function dpSkipChar(sp, st, c) {
    if (sp[st.p] === c) {
      st.p++;
      return true;
    }
    return false;
  }

  function dpMilliseconds(sp, st, fields) {
    let mul = 100;
    let ms = 0;
    let p = st.p;
    const c = sp[p];
    if (c === 46 || c === 44) {
      p++;
      const start = p;
      while (isDigitCode(sp[p])) {
        ms += (sp[p] - 48) * mul;
        mul = (mul / 10) | 0;
        p++;
        if (p - start === 9) break;
      }
      if (p > start) {
        fields[6] = ms;
        st.p = p;
      }
    }
  }

  function dpTzOffset(sp, st, strict) {
    let p = st.p;
    const sgn = sp[p++];
    let tz = 0;
    if (sgn === 43 || sgn === 45) {
      const digits = { p };
      let hh = dpDigits(sp, digits, 1, 0);
      if (hh === null) return null;
      let n = digits.p - p;
      p = digits.p;
      if (strict && n !== 2 && n !== 4) return null;
      while (n > 4) {
        n -= 2;
        hh = (hh / 100) | 0;
      }
      let mm = 0;
      if (n > 2) {
        mm = hh % 100;
        hh = (hh / 100) | 0;
      } else if (sp[p] === 58) {
        const minutes = { p: p + 1 };
        const m = dpDigits(sp, minutes, 2, 2);
        if (m === null) return null;
        mm = m;
        p = minutes.p;
      }
      if (hh > 23 || mm > 59) return null;
      tz = hh * 60 + mm;
      if (sgn !== 43) tz = -tz;
    } else if (sgn !== 90) {
      return null;
    }
    st.p = p;
    return tz;
  }

  function dpMatch(sp, st, word) {
    let p = st.p;
    for (let i = 0; i < word.length; i++) {
      if (upperAscii(sp[p]) !== upperAscii(word.charCodeAt(i))) return false;
      p++;
    }
    st.p = p;
    return true;
  }

  function dpMonth(sp, st) {
    for (let n = 0; n < 12; n++) {
      let i = 0;
      while (upperAscii(sp[st.p + i]) === monthAbbr.charCodeAt(n * 3 + i)) {
        if (i === 2) {
          st.p += 3;
          return n + 1;
        }
        i++;
      }
    }
    return null;
  }

  function dpTzAbbr(sp, st) {
    for (const [name, offset] of tzAbbreviations) {
      if (dpMatch(sp, st, name)) return offset;
    }
    return null;
  }

  function dpSkipUntil(sp, st, stopList) {
    while (!inStopList(sp[st.p], stopList)) st.p++;
  }

  function dpParseIso(sp) {
    const fields = [0, 0, 1, 0, 0, 0, 0, 0, 0];
    let isLocal = false;
    const st = { p: 0 };
    const sgn = sp[0];
    if (sgn === 45 || sgn === 43) {
      st.p++;
      const y = dpDigits(sp, st, 6, 6);
      if (y === null) return null;
      if (sgn === 45) {
        if (y === 0) return null;
        fields[0] = -y;
      } else {
        fields[0] = y;
      }
    } else {
      const y = dpDigits(sp, st, 4, 4);
      if (y === null) return null;
      fields[0] = y;
    }
    if (dpSkipChar(sp, st, 45)) {
      const mon = dpDigits(sp, st, 2, 2);
      if (mon === null || mon < 1) return null;
      fields[1] = mon - 1;
      if (dpSkipChar(sp, st, 45)) {
        const day = dpDigits(sp, st, 2, 2);
        if (day === null || day < 1) return null;
        fields[2] = day;
      }
    }
    if (dpSkipChar(sp, st, 84)) {
      isLocal = true;
      const hour = dpDigits(sp, st, 2, 2);
      const minute = hour === null || !dpSkipChar(sp, st, 58) ? null : dpDigits(sp, st, 2, 2);
      if (minute === null) {
        fields[3] = 100; // 与原生一致：时间部分不完整时必然判为无效
        return { fields, isLocal };
      }
      fields[3] = hour;
      fields[4] = minute;
      if (dpSkipChar(sp, st, 58)) {
        const second = dpDigits(sp, st, 2, 2);
        if (second === null) return null;
        fields[5] = second;
        dpMilliseconds(sp, st, fields);
      }
    }
    if (sp[st.p]) {
      isLocal = false;
      const tz = dpTzOffset(sp, st, true);
      if (tz === null) return null;
      fields[8] = tz;
    }
    return sp[st.p] === 0 ? { fields, isLocal } : null;
  }

  function dpParseOther(sp) {
    const fields = [2001, 1, 1, 0, 0, 0, 0, 0, 0];
    let isLocal = true;
    let hasYear = false;
    let hasMon = false;
    let hasTime = false;
    const num = [0, 0, 0];
    let numIndex = 0;
    const st = { p: 0 };
    for (;;) {
      while (sp[st.p] === 32) st.p++;
      if (sp[st.p] === 0) break;
      const pStart = st.p;
      const c = sp[st.p];
      if (c === 43 || c === 45) {
        const tz = hasTime ? dpTzOffset(sp, st, false) : null;
        if (tz !== null) {
          fields[8] = tz;
          isLocal = false;
        } else {
          st.p++;
          const v = dpDigits(sp, st, 1, 0);
          if (v !== null) {
            if (c === 45) {
              if (v === 0) return null;
              fields[0] = -v;
            } else {
              fields[0] = v;
            }
            hasYear = true;
          }
        }
      } else {
        const v = dpDigits(sp, st, 1, 0);
        let mon;
        let tz;
        if (v !== null) {
          if (dpSkipChar(sp, st, 58)) {
            fields[3] = v;
            const minute = dpDigits(sp, st, 1, 2);
            if (minute === null) return null;
            fields[4] = minute;
            if (dpSkipChar(sp, st, 58)) {
              const second = dpDigits(sp, st, 1, 2);
              if (second === null) return null;
              fields[5] = second;
              dpMilliseconds(sp, st, fields);
            } else if (sp[st.p] !== 0 && sp[st.p] !== 32) {
              return null;
            }
            hasTime = true;
          } else if (st.p - pStart > 2) {
            fields[0] = v;
            hasYear = true;
          } else if (v < 1 || v > 31) {
            fields[0] = v + (v < 100) * 1900 + (v < 50) * 100;
            hasYear = true;
          } else {
            if (numIndex === 3) return null;
            num[numIndex++] = v;
          }
        } else if ((mon = dpMonth(sp, st)) !== null) {
          fields[1] = mon;
          hasMon = true;
          dpSkipUntil(sp, st, '0123456789 -/(');
        } else if (hasTime && dpMatch(sp, st, 'PM')) {
          if (fields[3] !== 12) fields[3] += 12;
          continue;
        } else if (hasTime && dpMatch(sp, st, 'AM')) {
          if (fields[3] > 12) return null;
          if (fields[3] === 12) fields[3] -= 12;
          continue;
        } else if ((tz = dpTzAbbr(sp, st)) !== null) {
          fields[8] = tz;
          isLocal = false;
          continue;
        } else if (c === 40) {
          let level = 0;
          let ch;
          while ((ch = sp[st.p]) !== 0) {
            st.p++;
            level += ch === 40;
            level -= ch === 41;
            if (!level) break;
          }
          if (level > 0) return null;
        } else if (c === 41) {
          return null;
        } else {
          if (hasYear + hasMon + hasTime + numIndex) return null;
          dpSkipUntil(sp, st, ' -/(');
        }
      }
      let s;
      while ((s = sp[st.p]) === 45 || s === 47 || s === 46 || s === 44) st.p++;
    }
    if (numIndex + hasYear + hasMon > 3) return null;
    switch (numIndex) {
      case 0:
        if (!hasYear) return null;
        break;
      case 1:
        if (hasMon) fields[2] = num[0];
        else fields[1] = num[0];
        break;
      case 2:
        if (hasYear) {
          fields[1] = num[0];
          fields[2] = num[1];
        } else if (hasMon) {
          fields[0] = num[1] + (num[1] < 100) * 1900 + (num[1] < 50) * 100;
          fields[2] = num[0];
        } else {
          fields[1] = num[0];
          fields[2] = num[1];
        }
        break;
      case 3:
        fields[0] = num[2] + (num[2] < 100) * 1900 + (num[2] < 50) * 100;
        fields[1] = num[0];
        fields[2] = num[1];
        break;
      default:
        return null;
    }
    if (fields[1] < 1 || fields[2] < 1) return null;
    fields[1] -= 1;
    return { fields, isLocal };
  }

  // 年月日时分秒毫秒（月份 0 起，日可溢出）→ UTC 时间值；对应 C 的 `set_date_fields(…, 0)`。
  function utcFromFields(f) {
    const year = f[0] + mathFloor(f[1] / 12);
    let month = f[1] % 12;
    if (month < 0) month += 12;
    if (year < -271821 || year > 275760) return NaN;
    const d = reflectConstruct(NativeDate, [0]);
    reflectApply(nativeSetUTCFullYear, d, [year, month, f[2]]);
    return reflectApply(nativeSetUTCHours, d, [f[3], f[4], f[5], f[6]]);
  }

  function parseAsUtc(value) {
    const str = String(value);
    const n = str.length < 127 ? str.length : 127;
    const sp = new Array(n + 1);
    for (let i = 0; i < n; i++) {
      let c = str.charCodeAt(i);
      if (c > 255) c = c === 0x2212 ? 45 : 120;
      sp[i] = c;
    }
    sp[n] = 0;
    const parsed = dpParseIso(sp) || dpParseOther(sp);
    if (parsed === null) return NaN;
    const f = parsed.fields;
    const fieldMax = [0, 11, 31, 24, 59, 59];
    for (let i = 1; i < 6; i++) {
      if (f[i] > fieldMax[i]) return NaN;
    }
    if (f[3] === 24 && (f[4] | f[5] | f[6])) return NaN;
    // 不带时区（isLocal）按 UTC：偏移为 0。
    return utcFromFields(f) - (parsed.isLocal ? 0 : f[8]) * 60000;
  }

  function pad(n, width) {
    return String(n).padStart(width, '0');
  }

  function timeValue(d) {
    return reflectApply(nativeGetTime, d, []);
  }

  function datePart(d) {
    const y = d.getUTCFullYear();
    const year = y < 0 ? '-' + pad(-y, 6) : pad(y, 4);
    return dayNames[d.getUTCDay()] + ' ' + monthNames[d.getUTCMonth()] + ' ' +
      pad(d.getUTCDate(), 2) + ' ' + year;
  }

  function timePart(d) {
    return pad(d.getUTCHours(), 2) + ':' + pad(d.getUTCMinutes(), 2) + ':' +
      pad(d.getUTCSeconds(), 2) + ' GMT+0000 (Coordinated Universal Time)';
  }

  function localeDate(d) {
    return (d.getUTCMonth() + 1) + '/' + d.getUTCDate() + '/' + d.getUTCFullYear();
  }

  function localeTime(d) {
    const h = d.getUTCHours();
    return ((h % 12) || 12) + ':' + pad(d.getUTCMinutes(), 2) + ':' + pad(d.getUTCSeconds(), 2) +
      (h < 12 ? ' AM' : ' PM');
  }

  function formatter(fn) {
    return function () {
      const t = timeValue(this);
      return t !== t ? 'Invalid Date' : fn(this);
    };
  }

  function FlDate(...args) {
    if (new.target === undefined) {
      return datePart(reflectConstruct(NativeDate, [native.now()])) + ' ' +
        timePart(reflectConstruct(NativeDate, [native.now()]));
    }
    let t;
    if (args.length === 0) {
      t = native.now();
    } else if (args.length === 1) {
      const v = args[0];
      if (v instanceof NativeDate) t = timeValue(v);
      else t = typeof v === 'string' ? parseAsUtc(v) : Number(v);
    } else {
      t = reflectApply(nativeUTC, NativeDate, args);
    }
    return reflectConstruct(NativeDate, [t], new.target);
  }

  function defineHidden(obj, name, value) {
    Object.defineProperty(obj, name, { value, writable: true, configurable: true, enumerable: false });
  }

  Object.defineProperty(FlDate, 'length', { value: 7, configurable: true });
  Object.defineProperty(FlDate, 'prototype', { value: nativeDateProto, writable: false });
  defineHidden(nativeDateProto, 'constructor', FlDate);
  defineHidden(FlDate, 'UTC', nativeUTC);
  defineHidden(FlDate, 'parse', function parse(s) {
    return parseAsUtc(s);
  });
  defineHidden(FlDate, 'now', function now() {
    return native.now();
  });
  for (const unit of ['FullYear', 'Month', 'Date', 'Day', 'Hours', 'Minutes', 'Seconds', 'Milliseconds']) {
    defineHidden(nativeDateProto, 'get' + unit, nativeDateProto['getUTC' + unit]);
    if (unit !== 'Day') defineHidden(nativeDateProto, 'set' + unit, nativeDateProto['setUTC' + unit]);
  }
  defineHidden(nativeDateProto, 'getTimezoneOffset', function getTimezoneOffset() {
    const t = timeValue(this);
    return t !== t ? NaN : 0;
  });
  if (typeof nativeDateProto.getYear === 'function') {
    defineHidden(nativeDateProto, 'getYear', function getYear() {
      return this.getUTCFullYear() - 1900;
    });
  }
  // Annex B `setYear`：原生实现按宿主本地时间改年份，这里按 UTC（与其余本地时间方法一致）。
  if (typeof nativeDateProto.setYear === 'function') {
    defineHidden(nativeDateProto, 'setYear', function setYear(year) {
      let t = timeValue(this);
      if (t !== t) t = 0;
      const y = +year;
      if (y !== y) {
        reflectApply(nativeSetTime, this, [NaN]);
        return NaN;
      }
      const yi = y < 0 ? -mathFloor(-y) : mathFloor(y);
      const fullYear = yi >= 0 && yi <= 99 ? 1900 + yi : y;
      const d = reflectConstruct(NativeDate, [t]);
      reflectApply(nativeSetUTCFullYear, d, [fullYear]);
      return reflectApply(nativeSetTime, this, [timeValue(d)]);
    });
  }
  defineHidden(nativeDateProto, 'toString', formatter((d) => datePart(d) + ' ' + timePart(d)));
  defineHidden(nativeDateProto, 'toDateString', formatter(datePart));
  defineHidden(nativeDateProto, 'toTimeString', formatter(timePart));
  defineHidden(nativeDateProto, 'toLocaleString', formatter((d) => localeDate(d) + ', ' + localeTime(d)));
  defineHidden(nativeDateProto, 'toLocaleDateString', formatter(localeDate));
  defineHidden(nativeDateProto, 'toLocaleTimeString', formatter(localeTime));
  global.Date = FlDate;

  // Math.random 使用固定种子的 mulberry32（种子来自 ScriptConfig::random_seed）。
  let randomState = Number(options.randomSeed) >>> 0;
  Math.random = function random() {
    randomState = (randomState + 0x6d2b79f5) >>> 0;
    let t = randomState;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };

  function scheduleCallback(fn, delayMs, repeat, extraArgs) {
    if (typeof fn !== 'function') return 0;
    const delay = Math.max(0, Number(delayMs) || 0);
    const id = native.scheduleTimer(delay, Boolean(repeat));
    timerCallbacks.set(id, { fn, repeat: Boolean(repeat), args: extraArgs });
    return id;
  }

  global.setTimeout = function (fn, delayMs, ...args) {
    return scheduleCallback(fn, delayMs, false, args);
  };
  global.clearTimeout = function (id) {
    timerCallbacks.delete(Number(id));
    native.cancelTimer(Number(id));
  };
  global.setInterval = function (fn, delayMs, ...args) {
    const interval = Math.max(16, Number(delayMs) || 16);
    return scheduleCallback(fn, interval, true, args);
  };
  global.clearInterval = function (id) {
    timerCallbacks.delete(Number(id));
    native.cancelTimer(Number(id));
  };
  global.requestAnimationFrame = function (fn) {
    return scheduleCallback(fn, 16, false, []);
  };
  global.cancelAnimationFrame = function (id) {
    timerCallbacks.delete(Number(id));
    native.cancelTimer(Number(id));
  };

  // ---------- 调用栈不暴露垫片函数 ----------
  // QuickJS-ng 支持 V8 风格的 `Error.prepareStackTrace`：设置后，构造错误时会把每一帧做成 CallSite
  // 对象交给它，`CallSite.getFunction()` 能拿到帧上的函数本身——包括垫片内部函数（fireLoad、
  // invokeTimer、invokeTargetListeners 等），脚本借此就能自行触发宿主入口。这个访问器是设置
  // CallSite 回调的唯一途径（引擎读的是上下文内部字段，不是属性），在任何词典脚本运行前删掉它；
  // 之后给 `Error.prepareStackTrace` 赋值只会建一个普通属性，引擎不再理会。
  // `Error.captureStackTrace` 保留：没有 prepareStackTrace 时它只写入字符串形式的 `stack`。
  delete Error.prepareStackTrace;

  // ---------- C 内建长循环防护 ----------
  // QuickJS 的中断回调只在 JS 轮询点被调用。下面这些 C 内建的循环不经过轮询点，而循环次数由脚本
  // 控制（已逐个核对 QuickJS-ng 0.11 源码）：
  // - 数组方法按 `length` 循环，空洞（不存在的下标）不触发任何调用：indexOf / lastIndexOf /
  //   includes / join / toLocaleString / reverse / copyWithin / fill / shift / unshift / slice /
  //   splice / sort / every / some / forEach / map / filter / reduce / reduceRight / concat（含参数）/
  //   flat / flatMap（含嵌套的子数组）；`{length: 2 ** 53 - 1}` 或 `a.length = 2 ** 32 - 1` 的
  //   稀疏数组能让它们空转到天荒地老；
  // - 无比较器的 sort / toSorted 每次比较都在 C 里做字符串（类型化数组为数值）比较；
  // - 字符串 indexOf / lastIndexOf / includes / split / replace / replaceAll 用朴素子串搜索，
  //   最坏 O(n·m)（几十 MB 的串上等于不返回）。
  // find / findIndex / findLast / findLastIndex 每个下标都调用回调（回调经过轮询点）；at / push /
  // pop / with / toReversed / toSpliced / Array.from 的循环要么 O(1)、要么每步分配内存而先撞上
  // JS 堆上限，不需要处理。
  //
  // 处理方式：
  // - 真数组（native.arrayLength 判定：Array.isArray 且不是 Proxy）且长度不超过 ARRAY_NATIVE_LIMIT
  //   时直接用 C 实现（单次调用的循环次数有界）；
  // - 否则把接收者包进一个「转发 Proxy」再交给同一个 C 实现：每次元素访问都调用一次 JS trap，
  //   C 循环因此逐元素经过中断轮询点，语义不变（只是回调第三个参数是这个 Proxy）；
  // - concat 的参数、flat / flatMap 的嵌套子数组不经过接收者，改用 JS 实现（循环可中断）；
  // - 普通数组无比较器排序：估算的 C 比较代价超过 SORT_NATIVE_COST（或含对象元素）时换成等价的
  //   JS 比较器；
  // - 字符串搜索的最坏代价（剩余长度 × 模式长度）超过 STRING_SEARCH_NATIVE_COST 时改用线性的 KMP；
  // - 其他单次耗时与数据量成正比、但数据量受 JS 堆上限约束的内建（字符串转换、类型化数组、JSON
  //   等）在调用前过一次检查点（native.checkpoint），超时后不必再等 QuickJS 的 1 万个轮询点。
  const NativeObject = Object;
  const NativeArray = Array;
  const NativeProxy = Proxy;
  const NativeInt32Array = Int32Array;
  const NativeString = String;
  const ArrayProto = Array.prototype;
  const nativeArrayJoin = ArrayProto.join;
  const arrayIsArray = Array.isArray;
  const objectDefineProperty = Object.defineProperty;
  const objectGetPrototypeOf = Object.getPrototypeOf;
  const reflectGet = Reflect.get;
  const reflectSet = Reflect.set;
  const reflectHas = Reflect.has;
  const reflectDeleteProperty = Reflect.deleteProperty;
  const reflectDefineProperty = Reflect.defineProperty;
  const reflectGetOwnPropertyDescriptor = Reflect.getOwnPropertyDescriptor;
  const symbolSpecies = Symbol.species;
  const symbolSpreadable = Symbol.isConcatSpreadable;
  const symbolSplit = Symbol.split;
  const symbolReplace = Symbol.replace;
  const symbolMatch = Symbol.match;
  const ARRAY_NATIVE_LIMIT = 1 << 20;
  const SORT_NATIVE_COST = 1 << 27;
  const STRING_SEARCH_NATIVE_COST = 1 << 24;
  const MAX_SAFE_LENGTH = 9007199254740991;

  // 转发 Proxy 的 trap（无原型，脚本改写 Object.prototype 也加不进别的 trap）。
  const forwardingHandler = {
    __proto__: null,
    get(target, key) {
      return reflectGet(target, key, target);
    },
    set(target, key, value) {
      return reflectSet(target, key, value, target);
    },
    has(target, key) {
      return reflectHas(target, key);
    },
    deleteProperty(target, key) {
      return reflectDeleteProperty(target, key);
    },
    defineProperty(target, key, desc) {
      return reflectDefineProperty(target, key, desc);
    },
  };

  function installWrapper(target, name, original, wrapped) {
    objectDefineProperty(wrapped, 'length', {
      __proto__: null,
      value: original.length,
      configurable: true,
    });
    defineHidden(target, name, wrapped);
  }

  function isSmallArray(value) {
    const len = native.arrayLength(value);
    return len >= 0 && len <= ARRAY_NATIVE_LIMIT;
  }

  function toIntegerOrInfinity(value) {
    const n = +value;
    if (n !== n || n === 0) return 0;
    if (n === Infinity || n === -Infinity) return n;
    return n < 0 ? -mathFloor(-n) : mathFloor(n);
  }

  function toLength(value) {
    const n = toIntegerOrInfinity(value);
    if (n <= 0) return 0;
    return n < MAX_SAFE_LENGTH ? n : MAX_SAFE_LENGTH;
  }

  function requireObjectCoercible(value, method) {
    if (value === null || value === undefined) {
      throw new TypeError(method + ' called on null or undefined');
    }
  }

  function createDataPropertyOrThrow(target, key, value) {
    const desc = { __proto__: null, value, writable: true, enumerable: true, configurable: true };
    if (!reflectDefineProperty(target, key, desc)) {
      throw new TypeError('Cannot define property ' + NativeString(key));
    }
  }

  function arraySpeciesCreate(original, length) {
    if (!arrayIsArray(original)) return new NativeArray(length);
    let C = original.constructor;
    if (C !== null && (typeof C === 'object' || typeof C === 'function')) {
      C = C[symbolSpecies];
      if (C === null) C = undefined;
    }
    if (C === undefined) return new NativeArray(length);
    if (typeof C !== 'function') throw new TypeError('species is not a constructor');
    return reflectConstruct(C, [length]);
  }

  // 接收者走 C 实现；不是「长度有界的真数组」时经转发 Proxy，让 C 循环逐元素经过轮询点。
  // `substitute(len, args)` 可改写参数（例如补上 JS 比较器）。
  function guardArrayMethod(name, substitute) {
    const original = ArrayProto[name];
    if (typeof original !== 'function') return;
    const wrapped = {
      [name](...args) {
        if (this === null || this === undefined) return reflectApply(original, this, args);
        const len = native.arrayLength(this);
        const callArgs = substitute ? substitute(len, args, this) : args;
        if (len >= 0 && len <= ARRAY_NATIVE_LIMIT) return reflectApply(original, this, callArgs);
        const target = NativeObject(this);
        const view = new NativeProxy(target, forwardingHandler);
        const result = reflectApply(original, view, callArgs);
        return result === view ? target : result;
      },
    }[name];
    installWrapper(ArrayProto, name, original, wrapped);
  }

  // 无比较器时 C 侧每次比较都把元素转成字符串；长数组换成等价的 JS 比较器（每次比较经过轮询点）。
  // undefined 与空洞由排序算法本身排到最后，不会传给比较器（规范 SortCompare）。
  function defaultSortCompare(x, y) {
    const a = `${x}`;
    const b = `${y}`;
    return a < b ? -1 : a > b ? 1 : 0;
  }

  // 无比较器时估算 C 排序的总代价（比较次数 × 最长元素串长）：元素都是原始值且代价不超过
  // SORT_NATIVE_COST 才交给 C 实现，否则（含对象元素、或长串很多）换成 JS 比较器。
  function withSortComparator(len, args, receiver) {
    if (args.length > 0 && args[0] !== undefined) return args;
    if (len < 0) return [defaultSortCompare];
    let maxChars = 1;
    for (let i = 0; i < len; i++) {
      const v = receiver[i];
      const t = typeof v;
      if (t === 'string') {
        if (v.length > maxChars) maxChars = v.length;
      } else if (t === 'number' || t === 'boolean') {
        if (maxChars < 24) maxChars = 24;
      } else if (v !== undefined && v !== null) {
        return [defaultSortCompare];
      }
    }
    let log = 1;
    while ((1 << log) < len && log < 31) log++;
    return len * log * maxChars <= SORT_NATIVE_COST ? args : [defaultSortCompare];
  }

  for (const name of [
    'indexOf', 'lastIndexOf', 'includes', 'join', 'toLocaleString', 'reverse', 'copyWithin',
    'fill', 'shift', 'unshift', 'slice', 'splice', 'every', 'some', 'forEach', 'map', 'filter',
    'reduce', 'reduceRight',
  ]) {
    guardArrayMethod(name);
  }
  guardArrayMethod('sort', withSortComparator);
  guardArrayMethod('toSorted', withSortComparator);

  function isConcatSpreadable(value) {
    if (value === null || (typeof value !== 'object' && typeof value !== 'function')) return false;
    const spreadable = value[symbolSpreadable];
    if (spreadable !== undefined) return Boolean(spreadable);
    return arrayIsArray(value);
  }

  {
    const original = ArrayProto.concat;
    const wrapped = {
      concat(...items) {
        requireObjectCoercible(this, 'Array.prototype.concat');
        let small = isSmallArray(this);
        for (let i = 0; small && i < items.length; i++) {
          const item = items[i];
          if (item !== null && (typeof item === 'object' || typeof item === 'function')) {
            small = isSmallArray(item);
          }
        }
        if (small) return reflectApply(original, this, items);
        // 规范 Array.prototype.concat 的 JS 实现（循环经过轮询点）。
        const O = NativeObject(this);
        const A = arraySpeciesCreate(O, 0);
        let n = 0;
        for (let i = -1; i < items.length; i++) {
          const E = i < 0 ? O : items[i];
          if (isConcatSpreadable(E)) {
            const len = toLength(E.length);
            if (n + len > MAX_SAFE_LENGTH) throw new TypeError('Array too long');
            for (let k = 0; k < len; k++, n++) {
              if (reflectHas(E, k)) createDataPropertyOrThrow(A, n, E[k]);
            }
          } else {
            if (n >= MAX_SAFE_LENGTH) throw new TypeError('Array too long');
            createDataPropertyOrThrow(A, n, E);
            n++;
          }
        }
        if (!reflectSet(A, 'length', n)) throw new TypeError('Cannot set length');
        return A;
      },
    }.concat;
    installWrapper(ArrayProto, 'concat', original, wrapped);
  }

  // flat / flatMap：嵌套子数组不经过接收者，改用规范 FlattenIntoArray 的 JS 实现。
  function flattenIntoArray(target, source, sourceLen, start, depth, mapper, thisArg) {
    let targetIndex = start;
    for (let i = 0; i < sourceLen; i++) {
      if (!reflectHas(source, i)) continue;
      let element = source[i];
      if (mapper !== undefined) element = reflectApply(mapper, thisArg, [element, i, source]);
      if (depth > 0 && arrayIsArray(element)) {
        targetIndex = flattenIntoArray(
          target, element, toLength(element.length), targetIndex, depth - 1, undefined, undefined
        );
      } else {
        if (targetIndex >= MAX_SAFE_LENGTH) throw new TypeError('Array too long');
        createDataPropertyOrThrow(target, targetIndex, element);
        targetIndex++;
      }
    }
    return targetIndex;
  }

  if (typeof ArrayProto.flat === 'function') {
    const original = ArrayProto.flat;
    const wrapped = {
      flat(depth) {
        requireObjectCoercible(this, 'Array.prototype.flat');
        const O = NativeObject(this);
        const sourceLen = toLength(O.length);
        let depthNum = 1;
        if (depth !== undefined) {
          depthNum = toIntegerOrInfinity(depth);
          if (depthNum < 0) depthNum = 0;
        }
        const A = arraySpeciesCreate(O, 0);
        flattenIntoArray(A, O, sourceLen, 0, depthNum, undefined, undefined);
        return A;
      },
    }.flat;
    installWrapper(ArrayProto, 'flat', original, wrapped);
  }

  if (typeof ArrayProto.flatMap === 'function') {
    const original = ArrayProto.flatMap;
    const wrapped = {
      flatMap(mapper, thisArg) {
        requireObjectCoercible(this, 'Array.prototype.flatMap');
        const O = NativeObject(this);
        const sourceLen = toLength(O.length);
        if (typeof mapper !== 'function') throw new TypeError('flatMap mapper is not a function');
        const A = arraySpeciesCreate(O, 0);
        flattenIntoArray(A, O, sourceLen, 0, 1, mapper, thisArg);
        return A;
      },
    }.flatMap;
    installWrapper(ArrayProto, 'flatMap', original, wrapped);
  }

  // 类型化数组：长度受 JS 堆上限约束（sort / toSorted 等在下面统一过检查点：单次调用的 C 循环
  // 不超过 O(n log n)，n 受堆上限约束）；join 每个元素都要转字符串，长数组改成 JS 循环。
  const TypedArrayProto = objectGetPrototypeOf(Uint8Array.prototype);
  const typedArrayLength = reflectGetOwnPropertyDescriptor(TypedArrayProto, 'length').get;

  {
    const original = TypedArrayProto.join;
    const wrapped = {
      join(separator) {
        native.checkpoint();
        const len = reflectApply(typedArrayLength, this, []);
        if (len <= ARRAY_NATIVE_LIMIT) return reflectApply(original, this, [separator]);
        const sep = separator === undefined ? ',' : `${separator}`;
        const parts = new NativeArray(len);
        for (let i = 0; i < len; i++) {
          const v = this[i];
          parts[i] = v === undefined || v === null ? '' : `${v}`;
        }
        return reflectApply(nativeArrayJoin, parts, [sep]);
      },
    }.join;
    installWrapper(TypedArrayProto, 'join', original, wrapped);
  }

  // ---- 字符串搜索 ----
  const stringProto = String.prototype;
  const regExpSourceGetter = reflectGetOwnPropertyDescriptor(RegExp.prototype, 'source').get;
  const RegExpProto = RegExp.prototype;

  function kmpTable(pat, reversed) {
    const m = pat.length;
    const at = reversed ? (i) => pat.charCodeAt(m - 1 - i) : (i) => pat.charCodeAt(i);
    const table = new NativeInt32Array(m);
    let k = 0;
    for (let i = 1; i < m; i++) {
      const c = at(i);
      while (k > 0 && at(k) !== c) k = table[k - 1];
      if (at(k) === c) k++;
      table[i] = k;
    }
    return table;
  }

  // 从 `from` 起第一个匹配位置（KMP，线性，循环经过轮询点）。
  function kmpIndexOf(s, pat, from, table) {
    const n = s.length;
    const m = pat.length;
    let k = 0;
    for (let i = from; i < n; i++) {
      const c = s.charCodeAt(i);
      while (k > 0 && pat.charCodeAt(k) !== c) k = table[k - 1];
      if (pat.charCodeAt(k) === c) k++;
      if (k === m) return i - m + 1;
    }
    return -1;
  }

  // 起点不大于 `start` 的最后一个匹配位置（对反转的模式做 KMP，从后往前扫）。
  function kmpLastIndexOf(s, pat, start) {
    const n = s.length;
    const m = pat.length;
    const table = kmpTable(pat, true);
    let k = 0;
    for (let i = start + m - 1 < n - 1 ? start + m - 1 : n - 1; i >= 0; i--) {
      const c = s.charCodeAt(i);
      while (k > 0 && pat.charCodeAt(m - 1 - k) !== c) k = table[k - 1];
      if (pat.charCodeAt(m - 1 - k) === c) k++;
      if (k === m) return i;
    }
    return -1;
  }

  function searchIsCheap(remaining, patLength) {
    return patLength <= 1 || remaining * patLength <= STRING_SEARCH_NATIVE_COST;
  }

  const nativeStringIndexOf = stringProto.indexOf;
  const nativeStringLastIndexOf = stringProto.lastIndexOf;
  const nativeStringIncludes = stringProto.includes;
  const nativeStringSplit = stringProto.split;
  const nativeStringReplace = stringProto.replace;
  const nativeStringReplaceAll = stringProto.replaceAll;
  const nativeStringSlice = stringProto.slice;

  // 与原生 `String.prototype.indexOf(search, position)` 相同的结果（参数已转好）。
  function safeIndexOf(s, pat, start) {
    if (searchIsCheap(s.length - start, pat.length)) {
      return reflectApply(nativeStringIndexOf, s, [pat, start]);
    }
    return kmpIndexOf(s, pat, start, kmpTable(pat, false));
  }

  function isRegExpValue(value) {
    if (value === null || (typeof value !== 'object' && typeof value !== 'function')) return false;
    const matcher = value[symbolMatch];
    if (matcher !== undefined) return Boolean(matcher);
    if (value === RegExpProto) return false;
    try {
      reflectApply(regExpSourceGetter, value, []);
      return true;
    } catch (_) {
      return false;
    }
  }

  function clampPosition(position, len) {
    const pos = toIntegerOrInfinity(position);
    return pos < 0 ? 0 : pos > len ? len : pos;
  }

  {
    const wrapped = {
      indexOf(searchString, position) {
        requireObjectCoercible(this, 'String.prototype.indexOf');
        const S = `${this}`;
        const search = `${searchString}`;
        const start = clampPosition(position, S.length);
        return safeIndexOf(S, search, start);
      },
    }.indexOf;
    installWrapper(stringProto, 'indexOf', nativeStringIndexOf, wrapped);
  }

  {
    const wrapped = {
      includes(searchString, position) {
        requireObjectCoercible(this, 'String.prototype.includes');
        const S = `${this}`;
        if (isRegExpValue(searchString)) {
          throw new TypeError('First argument to String.prototype.includes must not be a regular expression');
        }
        const search = `${searchString}`;
        const start = clampPosition(position, S.length);
        if (searchIsCheap(S.length - start, search.length)) {
          return reflectApply(nativeStringIncludes, S, [search, start]);
        }
        return kmpIndexOf(S, search, start, kmpTable(search, false)) !== -1;
      },
    }.includes;
    installWrapper(stringProto, 'includes', nativeStringIncludes, wrapped);
  }

  {
    const wrapped = {
      lastIndexOf(searchString, position) {
        requireObjectCoercible(this, 'String.prototype.lastIndexOf');
        const S = `${this}`;
        const search = `${searchString}`;
        const numPos = +position;
        const len = S.length;
        const pos = numPos !== numPos ? Infinity : toIntegerOrInfinity(numPos);
        const start = pos < 0 ? 0 : pos > len ? len : pos;
        if (searchIsCheap(start + 1, search.length)) {
          return reflectApply(nativeStringLastIndexOf, S, [search, start]);
        }
        if (search.length > len) return -1;
        return kmpLastIndexOf(S, search, start < len - search.length ? start : len - search.length);
      },
    }.lastIndexOf;
    installWrapper(stringProto, 'lastIndexOf', nativeStringLastIndexOf, wrapped);
  }

  // 规范 GetSubstitution（字符串模式没有捕获组：`$1`、`$<name>` 原样保留）。
  function getSubstitution(matched, str, position, replacement) {
    let result = '';
    const m = matched.length;
    const tailPos = position + m;
    for (let i = 0; i < replacement.length; i++) {
      const c = replacement.charCodeAt(i);
      if (c !== 36 || i + 1 >= replacement.length) {
        result += replacement[i];
        continue;
      }
      const next = replacement.charCodeAt(i + 1);
      if (next === 36) {
        result += '$';
        i++;
      } else if (next === 38) {
        result += matched;
        i++;
      } else if (next === 96) {
        result += reflectApply(nativeStringSlice, str, [0, position]);
        i++;
      } else if (next === 39) {
        if (tailPos < str.length) result += reflectApply(nativeStringSlice, str, [tailPos]);
        i++;
      } else {
        result += '$';
      }
    }
    return result;
  }

  // 找出所有不重叠的匹配位置（replaceAll / split 的规范循环：下一次从 上次位置 + max(1, m) 开始）。
  function allMatches(s, pat, limit) {
    const out = [];
    const m = pat.length;
    const advance = m > 0 ? m : 1;
    const table = m > 0 && !searchIsCheap(s.length, m) ? kmpTable(pat, false) : null;
    let pos = 0;
    while (out.length < limit) {
      let found;
      if (m === 0) found = pos <= s.length ? pos : -1;
      else if (table === null) found = reflectApply(nativeStringIndexOf, s, [pat, pos]);
      else found = kmpIndexOf(s, pat, pos, table);
      if (found < 0) break;
      out[out.length] = found;
      pos = found + advance;
    }
    return out;
  }

  {
    const wrapped = {
      replace(searchValue, replaceValue) {
        requireObjectCoercible(this, 'String.prototype.replace');
        if (searchValue !== null && searchValue !== undefined) {
          const replacer = searchValue[symbolReplace];
          if (replacer !== undefined && replacer !== null) {
            return reflectApply(replacer, searchValue, [this, replaceValue]);
          }
        }
        const string = `${this}`;
        const searchString = `${searchValue}`;
        const functional = typeof replaceValue === 'function';
        const replacement = functional ? replaceValue : `${replaceValue}`;
        if (searchIsCheap(string.length, searchString.length)) {
          return reflectApply(nativeStringReplace, string, [searchString, replacement]);
        }
        const position = kmpIndexOf(string, searchString, 0, kmpTable(searchString, false));
        if (position < 0) return string;
        const preceding = reflectApply(nativeStringSlice, string, [0, position]);
        const following = reflectApply(nativeStringSlice, string, [position + searchString.length]);
        const text = functional
          ? `${reflectApply(replacement, undefined, [searchString, position, string])}`
          : getSubstitution(searchString, string, position, replacement);
        return preceding + text + following;
      },
    }.replace;
    installWrapper(stringProto, 'replace', nativeStringReplace, wrapped);
  }

  if (typeof nativeStringReplaceAll === 'function') {
    const wrapped = {
      replaceAll(searchValue, replaceValue) {
        requireObjectCoercible(this, 'String.prototype.replaceAll');
        if (searchValue !== null && searchValue !== undefined) {
          if (isRegExpValue(searchValue)) {
            const flags = searchValue.flags;
            requireObjectCoercible(flags, 'String.prototype.replaceAll');
            if (!reflectApply(nativeStringIncludes, `${flags}`, ['g'])) {
              throw new TypeError('replaceAll must be called with a global RegExp');
            }
          }
          const replacer = searchValue[symbolReplace];
          if (replacer !== undefined && replacer !== null) {
            return reflectApply(replacer, searchValue, [this, replaceValue]);
          }
        }
        const string = `${this}`;
        const searchString = `${searchValue}`;
        const functional = typeof replaceValue === 'function';
        const replacement = functional ? replaceValue : `${replaceValue}`;
        if (searchIsCheap(string.length, searchString.length)) {
          return reflectApply(nativeStringReplaceAll, string, [searchString, replacement]);
        }
        const positions = allMatches(string, searchString, Infinity);
        let endOfLastMatch = 0;
        const parts = [];
        for (let i = 0; i < positions.length; i++) {
          const p = positions[i];
          parts[parts.length] = reflectApply(nativeStringSlice, string, [endOfLastMatch, p]);
          parts[parts.length] = functional
            ? `${reflectApply(replacement, undefined, [searchString, p, string])}`
            : getSubstitution(searchString, string, p, replacement);
          endOfLastMatch = p + searchString.length;
        }
        if (endOfLastMatch < string.length) {
          parts[parts.length] = reflectApply(nativeStringSlice, string, [endOfLastMatch]);
        }
        return reflectApply(nativeArrayJoin, parts, ['']);
      },
    }.replaceAll;
    installWrapper(stringProto, 'replaceAll', nativeStringReplaceAll, wrapped);
  }

  {
    const wrapped = {
      split(separator, limit) {
        requireObjectCoercible(this, 'String.prototype.split');
        if (separator !== null && separator !== undefined) {
          const splitter = separator[symbolSplit];
          if (splitter !== undefined && splitter !== null) {
            return reflectApply(splitter, separator, [this, limit]);
          }
        }
        const S = `${this}`;
        const lim = limit === undefined ? 4294967295 : (+limit) >>> 0;
        const R = `${separator}`;
        if (separator === undefined || searchIsCheap(S.length, R.length)) {
          return reflectApply(nativeStringSplit, S, [separator === undefined ? undefined : R, lim]);
        }
        const out = [];
        if (lim === 0) return out;
        if (S.length === 0) {
          out[0] = S;
          return out;
        }
        const positions = allMatches(S, R, lim);
        let p = 0;
        for (let i = 0; i < positions.length && out.length < lim; i++) {
          const e = positions[i];
          out[out.length] = reflectApply(nativeStringSlice, S, [p, e]);
          p = e + R.length;
        }
        if (out.length < lim) out[out.length] = reflectApply(nativeStringSlice, S, [p]);
        return out;
      },
    }.split;
    installWrapper(stringProto, 'split', nativeStringSplit, wrapped);
  }

  // 单次耗时与数据量成正比（数据量受 JS 堆上限约束）的内建：调用前过检查点。
  function checkpointed(target, name) {
    const original = target[name];
    if (typeof original !== 'function') return;
    const wrapped = {
      [name](...args) {
        native.checkpoint();
        return reflectApply(original, this, args);
      },
    }[name];
    installWrapper(target, name, original, wrapped);
  }

  for (const name of [
    'startsWith', 'endsWith', 'slice', 'substring', 'substr', 'concat', 'repeat', 'padStart',
    'padEnd', 'trim', 'trimStart', 'trimEnd', 'toLowerCase', 'toUpperCase', 'toLocaleLowerCase',
    'toLocaleUpperCase', 'normalize', 'localeCompare', 'isWellFormed', 'toWellFormed', 'match',
    'matchAll', 'search',
  ]) {
    checkpointed(stringProto, name);
  }
  for (const name of [
    'sort', 'toSorted', 'indexOf', 'lastIndexOf', 'includes', 'fill', 'set', 'slice', 'copyWithin', 'reverse',
    'toReversed', 'with', 'every', 'some', 'forEach', 'map', 'filter', 'reduce', 'reduceRight',
    'find', 'findIndex', 'findLast', 'findLastIndex', 'toLocaleString',
  ]) {
    checkpointed(TypedArrayProto, name);
  }
  checkpointed(JSON, 'parse');
  checkpointed(JSON, 'stringify');
  checkpointed(Array, 'from');
  for (const name of ['keys', 'values', 'entries', 'assign', 'getOwnPropertyNames', 'fromEntries']) {
    checkpointed(NativeObject, name);
  }
  if (typeof ArrayBuffer.prototype.slice === 'function') checkpointed(ArrayBuffer.prototype, 'slice');

  // 宿主入口：作为返回值交给 Rust 持有，不挂到全局。函数体只用初始化时捕获的原始实现，
  // 词典脚本改写 EventTarget.prototype 等只会影响它自己的监听器，不影响宿主点击的匹配结果
  // （选择器匹配在 Rust 侧完成）。
  const originalDispatch = EventTarget.prototype.dispatchEvent;
  const documentNode = global.document;
  return {
    fireDomContentLoaded() {
      readyStateValue = 'interactive';
      reflectApply(originalDispatch, documentNode, [
        new Event('DOMContentLoaded', { bubbles: true }),
      ]);
    },
    fireLoad() {
      readyStateValue = 'complete';
      reflectApply(originalDispatch, windowEvents, [new Event('load', { bubbles: false })]);
    },
    dispatchClick(id) {
      const target = wrapNode(id);
      const ev = new Event('click', { bubbles: true, cancelable: true });
      reflectApply(originalDispatch, target, [ev]);
    },
    invokeTimer(id, nowMs) {
      const entry = timerCallbacks.get(id);
      if (!entry) return;
      if (!entry.repeat) timerCallbacks.delete(id);
      const args = entry.args.length > 0 ? entry.args : [nowMs];
      try {
        reflectApply(entry.fn, global, args);
      } catch (err) {
        reportError(err);
      }
    },
    reportError,
  };
}
