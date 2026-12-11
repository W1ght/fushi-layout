// 词典用 DOM 子集与 W3C 事件/样式/虚拟时钟垫片（由 fl_script 在沙箱 QuickJS 上下文中初始化）。
// 零网络能力（不暴露 fetch / XMLHttpRequest / WebSocket / EventSource）。
//
// 本文件求值结果是一个函数，由 Rust 以 (globalThis, native, options) 调用一次：
// - `native` 是 Rust 原生桥，只存在于本闭包内，词典脚本无法取得；
// - 返回值是宿主入口（生命周期事件、点击、定时器），由 Rust 持有引用，不挂到任何全局对象上。
(function (global, native, options) {
  'use strict';

  const reflectApply = Reflect.apply;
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
  // 一律改走 UTC，结果与宿主机时区无关。
  const NativeDate = Date;
  const nativeDateProto = NativeDate.prototype;
  const nativeUTC = NativeDate.UTC;
  const nativeParse = NativeDate.parse;
  const nativeGetTime = nativeDateProto.getTime;
  const nativeGetTzOffset = nativeDateProto.getTimezoneOffset;
  const reflectConstruct = Reflect.construct;
  const zoneSuffix = /(?:Z|[+-]\d\d:?\d\d|GMT|UTC)\s*(?:\([^)]*\))?\s*$/i;
  const isoDateOnly = /^\s*[+-]?\d{4,6}(?:-\d\d(?:-\d\d)?)?\s*$/;
  const dayNames = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'];
  const monthNames = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];

  function parseAsUtc(value) {
    const str = String(value);
    const t = reflectApply(nativeParse, NativeDate, [str]);
    if (t !== t || zoneSuffix.test(str) || isoDateOnly.test(str)) return t;
    // 原生按宿主本地时间解析了不带时区的串：扣掉宿主时区偏移，改为按 UTC 解释。
    const off = reflectApply(nativeGetTzOffset, reflectConstruct(NativeDate, [t]), []);
    return t - off * 60000;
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
});
